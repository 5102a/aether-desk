//! Lightweight native ANSI / VT100 color terminal emulator for the AetherDesk Tunnel Workspace.
//!
//! Parses raw PTY byte streams (UTF-8, SGR 16/256/TrueColor attributes, cursor positioning,
//! line/screen erasures, scrollback history, OSC title suppression) and renders directly into
//! an `egui::text::LayoutJob` with zero external terminal crate overhead.

use std::collections::VecDeque;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId};

const DEFAULT_FG: Color32 = Color32::from_rgb(226, 232, 240);
const DEFAULT_BG: Color32 = Color32::TRANSPARENT;
const MAX_SCROLLBACK: usize = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellStyle {
    pub fg: Color32,
    pub bg: Color32,
    pub bold: bool,
    pub dim: bool,
    pub inverse: bool,
}

impl Default for CellStyle {
    fn default() -> Self {
        Self {
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
            dim: false,
            inverse: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermCell {
    pub ch: char,
    pub style: CellStyle,
}

impl Default for TermCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseState {
    Ground,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

/// Interactive VT100 screen buffer with ANSI 16/256/RGB colors and scrollback history.
pub struct Vt100Screen {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<TermCell>>,
    scrollback: VecDeque<Vec<TermCell>>,
    cursor_row: usize,
    cursor_col: usize,
    saved_cursor: (usize, usize),
    style: CellStyle,
    state: ParseState,
    csi_buf: String,
    utf8_buf: Vec<u8>,
    dirty: bool,
    generation: u64,
    cached_job: Option<(u32, bool, Arc<LayoutJob>)>,
    cached_galley: Option<(u64, u32, bool, u32, Arc<egui::Galley>)>,
}

impl Vt100Screen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(20, 240);
        let rows = rows.clamp(6, 120);
        Self {
            cols,
            rows,
            grid: vec![vec![TermCell::default(); cols]; rows],
            scrollback: VecDeque::with_capacity(256),
            cursor_row: 0,
            cursor_col: 0,
            saved_cursor: (0, 0),
            style: CellStyle::default(),
            state: ParseState::Ground,
            csi_buf: String::with_capacity(32),
            utf8_buf: Vec::with_capacity(8),
            dirty: true,
            generation: 1,
            cached_job: None,
            cached_galley: None,
        }
    }

    #[inline]
    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn size(&self) -> (u16, u16) {
        (self.cols as u16, self.rows as u16)
    }

    pub fn clear(&mut self) {
        self.grid = vec![vec![TermCell::default(); self.cols]; self.rows];
        self.scrollback.clear();
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.style = CellStyle::default();
        self.state = ParseState::Ground;
        self.csi_buf.clear();
        self.utf8_buf.clear();
        self.mark_dirty();
    }

    #[allow(dead_code)]
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let new_cols = cols.clamp(20, 240);
        let new_rows = rows.clamp(6, 120);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }
        for row in &mut self.grid {
            row.resize(new_cols, TermCell::default());
        }
        while self.grid.len() < new_rows {
            self.grid.push(vec![TermCell::default(); new_cols]);
        }
        while self.grid.len() > new_rows {
            let removed = self.grid.remove(0);
            self.push_scrollback(removed);
        }
        self.cols = new_cols;
        self.rows = new_rows;
        self.cursor_row = self.cursor_row.min(self.rows - 1);
        self.cursor_col = self.cursor_col.min(self.cols - 1);
        self.mark_dirty();
    }

    /// Feed raw PTY bytes (including split multi-byte UTF-8 and ANSI escapes).
    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.mark_dirty();
        let mut buf = std::mem::take(&mut self.utf8_buf);
        buf.extend_from_slice(bytes);
        let mut consumed = 0usize;
        while consumed < buf.len() {
            match std::str::from_utf8(&buf[consumed..]) {
                Ok(valid) => {
                    for ch in valid.chars() {
                        self.feed_char(ch);
                    }
                    consumed = buf.len();
                }
                Err(err) => {
                    let valid_len = err.valid_up_to();
                    if valid_len > 0 {
                        if let Ok(valid) = std::str::from_utf8(&buf[consumed..consumed + valid_len])
                        {
                            for ch in valid.chars() {
                                self.feed_char(ch);
                            }
                        }
                        consumed += valid_len;
                    }
                    if let Some(invalid_len) = err.error_len() {
                        self.feed_char('\u{FFFD}');
                        consumed += invalid_len;
                    } else {
                        // Incomplete trailing UTF-8 sequence: wait for next chunk.
                        break;
                    }
                }
            }
        }
        if consumed < buf.len() {
            self.utf8_buf.extend_from_slice(&buf[consumed..]);
        }
    }

    fn feed_char(&mut self, ch: char) {
        match self.state {
            ParseState::Ground => match ch {
                '\x1b' => self.state = ParseState::Esc,
                '\r' => self.cursor_col = 0,
                '\n' => self.line_feed(),
                '\x08' => self.cursor_col = self.cursor_col.saturating_sub(1),
                '\t' => {
                    let next_stop = ((self.cursor_col / 8) + 1) * 8;
                    self.cursor_col = next_stop.min(self.cols - 1);
                }
                '\x07' => {} // Bell
                c if c.is_control() => {}
                c => self.put_char(c),
            },
            ParseState::Esc => match ch {
                '[' => {
                    self.csi_buf.clear();
                    self.state = ParseState::Csi;
                }
                ']' => self.state = ParseState::Osc,
                '7' => {
                    self.saved_cursor = (self.cursor_row, self.cursor_col);
                    self.state = ParseState::Ground;
                }
                '8' => {
                    self.cursor_row = self.saved_cursor.0.min(self.rows - 1);
                    self.cursor_col = self.saved_cursor.1.min(self.cols - 1);
                    self.state = ParseState::Ground;
                }
                'c' => {
                    self.clear();
                    self.state = ParseState::Ground;
                }
                '(' | ')' | '*' | '+' => {
                    // Charset selection consumes 1 following byte; keep simple.
                    self.state = ParseState::Ground;
                }
                _ => self.state = ParseState::Ground,
            },
            ParseState::Csi => {
                if ('@'..='~').contains(&ch) {
                    let params = std::mem::take(&mut self.csi_buf);
                    self.execute_csi(&params, ch);
                    self.state = ParseState::Ground;
                } else if self.csi_buf.len() < 64 {
                    self.csi_buf.push(ch);
                }
            }
            ParseState::Osc => match ch {
                '\x07' => self.state = ParseState::Ground,
                '\x1b' => self.state = ParseState::OscEsc,
                _ => {}
            },
            ParseState::OscEsc => {
                self.state = ParseState::Ground;
            }
        }
    }

    fn put_char(&mut self, ch: char) {
        if self.cursor_col >= self.cols {
            self.cursor_col = 0;
            self.line_feed();
        }
        self.grid[self.cursor_row][self.cursor_col] = TermCell {
            ch,
            style: self.style,
        };
        self.cursor_col += 1;
    }

    fn line_feed(&mut self) {
        if self.cursor_row + 1 >= self.rows {
            let top = self.grid.remove(0);
            self.push_scrollback(top);
            self.grid.push(vec![TermCell::default(); self.cols]);
        } else {
            self.cursor_row += 1;
        }
    }

    fn push_scrollback(&mut self, row: Vec<TermCell>) {
        if self.scrollback.len() >= MAX_SCROLLBACK {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(row);
    }

    fn execute_csi(&mut self, raw_params: &str, final_ch: char) {
        let private = raw_params.starts_with('?');
        let cleaned = raw_params.trim_start_matches(['?', '>', '!']);
        let nums: Vec<usize> = if cleaned.is_empty() {
            Vec::new()
        } else {
            cleaned
                .split(';')
                .map(|s| s.parse::<usize>().unwrap_or(0))
                .collect()
        };
        let p0 = nums.first().copied().unwrap_or(0);
        let p0_or1 = p0.max(1);
        let p1_or1 = nums.get(1).copied().unwrap_or(1).max(1);

        if private {
            // Private DEC modes (?1049h/?1049l alternate screen, cursor visibility, bracketed paste).
            if matches!(p0, 1049 | 47 | 1047) && (final_ch == 'h' || final_ch == 'l') {
                for row in &mut self.grid {
                    row.fill(TermCell::default());
                }
                self.cursor_row = 0;
                self.cursor_col = 0;
            }
            return;
        }

        match final_ch {
            'm' => self.apply_sgr(&nums),
            'H' | 'f' => {
                self.cursor_row = (p0_or1 - 1).min(self.rows - 1);
                self.cursor_col = (p1_or1 - 1).min(self.cols - 1);
            }
            'A' => self.cursor_row = self.cursor_row.saturating_sub(p0_or1),
            'B' => self.cursor_row = (self.cursor_row + p0_or1).min(self.rows - 1),
            'C' => self.cursor_col = (self.cursor_col + p0_or1).min(self.cols - 1),
            'D' => self.cursor_col = self.cursor_col.saturating_sub(p0_or1),
            'G' => self.cursor_col = (p0_or1 - 1).min(self.cols - 1),
            'd' => self.cursor_row = (p0_or1 - 1).min(self.rows - 1),
            'J' => match p0 {
                2 | 3 => {
                    for row in &mut self.grid {
                        row.fill(TermCell::default());
                    }
                    if p0 == 3 {
                        self.scrollback.clear();
                    }
                }
                1 => {
                    for r in 0..self.cursor_row {
                        self.grid[r].fill(TermCell::default());
                    }
                    let end = (self.cursor_col + 1).min(self.cols);
                    self.grid[self.cursor_row][..end].fill(TermCell::default());
                }
                _ => {
                    let start = self.cursor_col.min(self.cols);
                    self.grid[self.cursor_row][start..].fill(TermCell::default());
                    for r in (self.cursor_row + 1)..self.rows {
                        self.grid[r].fill(TermCell::default());
                    }
                }
            },
            'K' => match p0 {
                2 => self.grid[self.cursor_row].fill(TermCell::default()),
                1 => {
                    let end = (self.cursor_col + 1).min(self.cols);
                    self.grid[self.cursor_row][..end].fill(TermCell::default());
                }
                _ => {
                    let start = self.cursor_col.min(self.cols);
                    self.grid[self.cursor_row][start..].fill(TermCell::default());
                }
            },
            's' => self.saved_cursor = (self.cursor_row, self.cursor_col),
            'u' => {
                self.cursor_row = self.saved_cursor.0.min(self.rows - 1);
                self.cursor_col = self.saved_cursor.1.min(self.cols - 1);
            }
            _ => {}
        }
    }

    fn apply_sgr(&mut self, nums: &[usize]) {
        if nums.is_empty() {
            self.style = CellStyle::default();
            return;
        }
        let mut i = 0;
        while i < nums.len() {
            match nums[i] {
                0 => self.style = CellStyle::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                7 => self.style.inverse = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                27 => self.style.inverse = false,
                30..=37 => self.style.fg = ansi_basic_color(nums[i] - 30, false),
                39 => self.style.fg = DEFAULT_FG,
                40..=47 => self.style.bg = ansi_basic_color(nums[i] - 40, false),
                49 => self.style.bg = DEFAULT_BG,
                90..=97 => self.style.fg = ansi_basic_color(nums[i] - 90, true),
                100..=107 => self.style.bg = ansi_basic_color(nums[i] - 100, true),
                38 | 48 => {
                    let is_fg = nums[i] == 38;
                    if i + 2 < nums.len() && nums[i + 1] == 5 {
                        let c = ansi_256_color(nums[i + 2] as u8);
                        if is_fg {
                            self.style.fg = c;
                        } else {
                            self.style.bg = c;
                        }
                        i += 2;
                    } else if i + 4 < nums.len() && nums[i + 1] == 2 {
                        let c = Color32::from_rgb(
                            nums[i + 2].min(255) as u8,
                            nums[i + 3].min(255) as u8,
                            nums[i + 4].min(255) as u8,
                        );
                        if is_fg {
                            self.style.fg = c;
                        } else {
                            self.style.bg = c;
                        }
                        i += 4;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Return a cached `Arc<LayoutJob>` in O(1) when terminal content has not changed since the
    /// last UI frame, rebuilding only when new PTY bytes arrived or parameters changed.
    pub fn cached_layout_job(&mut self, font_size: f32, show_cursor: bool) -> Arc<LayoutJob> {
        let size_bits = font_size.to_bits();
        if !self.dirty {
            if let Some((cached_bits, cached_cur, ref job)) = self.cached_job {
                if cached_bits == size_bits && cached_cur == show_cursor {
                    return Arc::clone(job);
                }
            }
        }
        let job = Arc::new(self.build_layout_job(font_size, show_cursor));
        self.dirty = false;
        self.cached_job = Some((size_bits, show_cursor, Arc::clone(&job)));
        job
    }

    /// Render the VT100 screen into `ui` using a generation-cached `Arc<egui::Galley>` so both
    /// `LayoutJob` construction AND glyph shaping run only when terminal output actually changes.
    pub fn show_in_ui(&mut self, ui: &mut egui::Ui, font_size: f32, show_cursor: bool) {
        let size_bits = font_size.to_bits();
        let wrap_w = ui.available_width().max(120.0);
        let wrap_bits = wrap_w.to_bits();
        if let Some((gen, s_bits, cur, w_bits, ref galley)) = self.cached_galley {
            if gen == self.generation
                && s_bits == size_bits
                && cur == show_cursor
                && w_bits == wrap_bits
            {
                ui.label(Arc::clone(galley));
                return;
            }
        }
        let job_arc = self.cached_layout_job(font_size, show_cursor);
        let mut job = (*job_arc).clone();
        job.wrap.max_width = wrap_w;
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        self.cached_galley = Some((
            self.generation,
            size_bits,
            show_cursor,
            wrap_bits,
            Arc::clone(&galley),
        ));
        ui.label(galley);
    }

    /// Build a colored `egui::text::LayoutJob` combining scrollback + active screen with cursor.
    pub fn build_layout_job(&self, font_size: f32, show_cursor: bool) -> LayoutJob {
        let mut job = LayoutJob::default();
        let font_id = FontId::monospace(font_size);
        let mut run_text = String::with_capacity(self.cols);

        let mut append_row = |job: &mut LayoutJob, row: &[TermCell], cursor_at: Option<usize>| {
            // Trim trailing default-styled spaces to keep LayoutJob lean & fast.
            let mut last_non_blank = 0usize;
            for (idx, cell) in row.iter().enumerate() {
                if cell.ch != ' ' || cell.style.bg != DEFAULT_BG || cursor_at == Some(idx) {
                    last_non_blank = idx + 1;
                }
            }
            let limit = if let Some(c) = cursor_at {
                last_non_blank.max((c + 1).min(row.len()))
            } else {
                last_non_blank
            };
            run_text.clear();
            let mut run_fmt: Option<(Color32, Color32)> = None;

            for (idx, cell) in row.iter().take(limit).enumerate() {
                let is_cur = cursor_at == Some(idx);
                let (mut fg, bg) = if cell.style.inverse || is_cur {
                    (
                        if cell.style.bg == DEFAULT_BG {
                            Color32::from_rgb(12, 17, 28)
                        } else {
                            cell.style.bg
                        },
                        if is_cur {
                            Color32::from_rgb(56, 189, 248)
                        } else {
                            cell.style.fg
                        },
                    )
                } else {
                    (cell.style.fg, cell.style.bg)
                };
                if cell.style.dim && !is_cur {
                    fg = fg.gamma_multiply(0.65);
                }
                if cell.style.bold && !is_cur {
                    fg = Color32::from_rgb(
                        fg.r().saturating_add(24),
                        fg.g().saturating_add(24),
                        fg.b().saturating_add(24),
                    );
                }
                if run_fmt == Some((fg, bg)) {
                    run_text.push(cell.ch);
                } else {
                    if !run_text.is_empty() {
                        let (rfg, rbg) = run_fmt.unwrap();
                        job.append(
                            &run_text,
                            0.0,
                            TextFormat {
                                font_id: font_id.clone(),
                                color: rfg,
                                background: rbg,
                                ..Default::default()
                            },
                        );
                        run_text.clear();
                    }
                    run_fmt = Some((fg, bg));
                    run_text.push(cell.ch);
                }
            }
            if !run_text.is_empty() {
                let (rfg, rbg) = run_fmt.unwrap();
                job.append(
                    &run_text,
                    0.0,
                    TextFormat {
                        font_id: font_id.clone(),
                        color: rfg,
                        background: rbg,
                        ..Default::default()
                    },
                );
            }
            job.append(
                "\n",
                0.0,
                TextFormat {
                    font_id: font_id.clone(),
                    color: DEFAULT_FG,
                    ..Default::default()
                },
            );
        };

        for row in &self.scrollback {
            append_row(&mut job, row, None);
        }
        // Only render grid up to max(last non-empty row, cursor_row) so fresh terminal stays clean.
        let mut active_rows = self.cursor_row + 1;
        for (idx, row) in self.grid.iter().enumerate() {
            if row.iter().any(|c| c.ch != ' ' || c.style.bg != DEFAULT_BG) {
                active_rows = active_rows.max(idx + 1);
            }
        }
        for (r_idx, row) in self.grid.iter().take(active_rows).enumerate() {
            let cur = if show_cursor && r_idx == self.cursor_row {
                Some(self.cursor_col.min(self.cols - 1))
            } else {
                None
            };
            append_row(&mut job, row, cur);
        }
        job
    }

    #[cfg(test)]
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for row in self.scrollback.iter().chain(self.grid.iter()) {
            let line: String = row.iter().map(|c| c.ch).collect();
            let trimmed = line.trim_end();
            if !trimmed.is_empty() {
                out.push_str(trimmed);
                out.push('\n');
            }
        }
        out
    }
}

/// Encode an `egui::Key` + modifiers into raw VT100/xterm PTY input bytes.
pub fn encode_egui_key_for_pty(key: egui::Key, mods: egui::Modifiers) -> Option<Vec<u8>> {
    if mods.ctrl && !mods.alt {
        let ctrl_byte = match key {
            egui::Key::A => Some(0x01),
            egui::Key::B => Some(0x02),
            egui::Key::C => Some(0x03),
            egui::Key::D => Some(0x04),
            egui::Key::E => Some(0x05),
            egui::Key::F => Some(0x06),
            egui::Key::K => Some(0x0B),
            egui::Key::L => Some(0x0C),
            egui::Key::N => Some(0x0E),
            egui::Key::P => Some(0x10),
            egui::Key::R => Some(0x12),
            egui::Key::U => Some(0x15),
            egui::Key::W => Some(0x17),
            egui::Key::Z => Some(0x1A),
            _ => None,
        };
        if let Some(b) = ctrl_byte {
            return Some(vec![b]);
        }
    }
    match key {
        egui::Key::Enter => Some(vec![b'\r']),
        egui::Key::Backspace => Some(vec![0x7F]),
        egui::Key::Tab => Some(if mods.shift {
            b"\x1b[Z".to_vec()
        } else {
            vec![b'\t']
        }),
        egui::Key::Escape => Some(vec![0x1B]),
        egui::Key::ArrowUp => Some(b"\x1b[A".to_vec()),
        egui::Key::ArrowDown => Some(b"\x1b[B".to_vec()),
        egui::Key::ArrowRight => Some(b"\x1b[C".to_vec()),
        egui::Key::ArrowLeft => Some(b"\x1b[D".to_vec()),
        egui::Key::Home => Some(b"\x1b[H".to_vec()),
        egui::Key::End => Some(b"\x1b[F".to_vec()),
        egui::Key::PageUp => Some(b"\x1b[5~".to_vec()),
        egui::Key::PageDown => Some(b"\x1b[6~".to_vec()),
        egui::Key::Delete => Some(b"\x1b[3~".to_vec()),
        _ => None,
    }
}

fn ansi_basic_color(idx: usize, bright: bool) -> Color32 {
    match (idx, bright) {
        (0, false) => Color32::from_rgb(30, 41, 59),
        (1, false) => Color32::from_rgb(239, 68, 68),
        (2, false) => Color32::from_rgb(34, 197, 94),
        (3, false) => Color32::from_rgb(234, 179, 8),
        (4, false) => Color32::from_rgb(59, 130, 246),
        (5, false) => Color32::from_rgb(192, 132, 252),
        (6, false) => Color32::from_rgb(34, 211, 238),
        (7, false) => Color32::from_rgb(226, 232, 240),
        (0, true) => Color32::from_rgb(100, 116, 139),
        (1, true) => Color32::from_rgb(248, 113, 113),
        (2, true) => Color32::from_rgb(74, 222, 128),
        (3, true) => Color32::from_rgb(250, 204, 21),
        (4, true) => Color32::from_rgb(96, 165, 250),
        (5, true) => Color32::from_rgb(216, 180, 254),
        (6, true) => Color32::from_rgb(103, 232, 249),
        _ => Color32::from_rgb(248, 250, 252),
    }
}

fn ansi_256_color(code: u8) -> Color32 {
    match code {
        0..=7 => ansi_basic_color(code as usize, false),
        8..=15 => ansi_basic_color((code - 8) as usize, true),
        16..=231 => {
            let n = code - 16;
            let r = (n / 36) * 51;
            let g = ((n % 36) / 6) * 51;
            let b = (n % 6) * 51;
            Color32::from_rgb(r, g, b)
        }
        232..=255 => {
            let v = 8 + (code - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ansi_colors_cursor_moves_and_line_erase() {
        let mut term = Vt100Screen::new(80, 24);
        term.feed_bytes(b"\x1b[32mhello\x1b[0m \x1b[38;2;255;128;0mworld\x1b[0m\r\n");
        term.feed_bytes(b"overwrite-me\r\x1b[2Kclean-line");
        let txt = term.plain_text();
        assert!(txt.contains("hello world"));
        assert!(txt.contains("clean-line"));
        assert!(!txt.contains("overwrite-me"));
        assert_eq!(term.grid[0][0].style.fg, ansi_basic_color(2, false));
        assert_eq!(term.grid[0][6].style.fg, Color32::from_rgb(255, 128, 0));
    }

    #[test]
    #[ignore = "manual release perf benchmark"]
    fn bench_vt100_800line_ui_frames() {
        use std::time::Instant;
        let mut term = Vt100Screen::new(120, 36);
        for i in 0..840 {
            let line = format!(
                "\x1b[32m2026-12-09T02:30:{:02}Z\x1b[0m [\x1b[36mINFO\x1b[0m] frame={i} \x1b[33mrtt=8.3ms\x1b[0m path=DirectP2p bytes=16384 ok\r\n",
                i % 60
            );
            term.feed_bytes(line.as_bytes());
        }
        // Simulate 120 UI frames (2 seconds at 60 FPS) with 4 live output updates
        let t0 = Instant::now();
        let mut total_sections = 0usize;
        for f in 0..120 {
            if f % 30 == 0 {
                term.feed_bytes(b"\x1b[32m[tick]\x1b[0m new line\r\n");
            }
            let job = term.cached_layout_job(12.5, true);
            total_sections += job.sections.len();
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "BENCH_VT100_120FRAMES: total_ms={elapsed_ms:.3} per_frame_us={:.1} sections={total_sections}",
            elapsed_ms * 1000.0 / 120.0
        );
    }
}
