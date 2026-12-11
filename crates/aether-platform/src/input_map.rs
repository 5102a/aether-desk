//! Cross-platform physical key mapping (USB HID Usage Page 0x07), Windows->macOS modifier
//! translation, DPI-independent cursor normalization, and anti-stuck-key state tracking.

use std::collections::BTreeSet;

use aether_protocol::input::{KeyState, ModifierMapMode, NormalizedPoint, ReliableInputEvent};

// Standard USB HID Usage Page 0x07 key codes.
pub const HID_KEY_A: u16 = 0x04;
pub const HID_KEY_C: u16 = 0x06;
pub const HID_KEY_V: u16 = 0x19;
pub const HID_KEY_Z: u16 = 0x1D;
pub const HID_KEY_ENTER: u16 = 0x28;
pub const HID_KEY_ESCAPE: u16 = 0x29;
pub const HID_KEY_BACKSPACE: u16 = 0x2A;
pub const HID_KEY_TAB: u16 = 0x2B;
pub const HID_KEY_SPACE: u16 = 0x2C;
pub const HID_KEY_LEFT_CTRL: u16 = 0xE0;
pub const HID_KEY_LEFT_SHIFT: u16 = 0xE1;
pub const HID_KEY_LEFT_ALT: u16 = 0xE2;
pub const HID_KEY_LEFT_GUI: u16 = 0xE3;
pub const HID_KEY_RIGHT_CTRL: u16 = 0xE4;
pub const HID_KEY_RIGHT_SHIFT: u16 = 0xE5;
pub const HID_KEY_RIGHT_ALT: u16 = 0xE6;
pub const HID_KEY_RIGHT_GUI: u16 = 0xE7;

/// Convert physical viewport coordinates `(x, y)` in a `(width, height)` canvas into
/// clamped `[0.0, 1.0]` normalized coordinates immune to Retina / Windows DPI scaling.
pub fn normalize_cursor_point(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    display_id: u32,
) -> NormalizedPoint {
    let nx = if width > 1.0 {
        (x / (width - 1.0)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let ny = if height > 1.0 {
        (y / (height - 1.0)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    NormalizedPoint {
        display_id,
        x: nx,
        y: ny,
    }
}

/// Convert physical viewport coordinates `(x, y)` inside a `(view_w, view_h)` window rendering
/// a `(video_w, video_h)` remote frame with aspect-preserving letterboxing into exact `[0.0, 1.0]`
/// remote display coordinates.
///
/// Algebraically matches `aether-renderer`'s `compute_aspect_fit` + `shader.wgsl` transform so
/// clicks and pointer moves align pixel-for-pixel with zero drift even when window and remote
/// display aspect ratios differ (e.g. 16:9 Windows viewport viewing a 15.47:10 MacBook Pro).
pub fn normalize_cursor_point_in_letterbox(
    x: f64,
    y: f64,
    view_w: f64,
    view_h: f64,
    video_w: f64,
    video_h: f64,
    display_id: u32,
) -> NormalizedPoint {
    if video_w <= 0.0 || video_h <= 0.0 || view_w <= 1.0 || view_h <= 1.0 {
        return normalize_cursor_point(x, y, view_w, view_h, display_id);
    }
    let video_ar = video_w / video_h;
    let view_ar = view_w / view_h;
    let (uv_scale_x, uv_scale_y) = if view_ar > video_ar {
        (view_ar / video_ar, 1.0)
    } else {
        (1.0, video_ar / view_ar)
    };
    let win_u = x / (view_w - 1.0);
    let win_v = y / (view_h - 1.0);
    let nx = ((win_u - 0.5) * uv_scale_x + 0.5).clamp(0.0, 1.0) as f32;
    let ny = ((win_v - 0.5) * uv_scale_y + 0.5).clamp(0.0, 1.0) as f32;
    NormalizedPoint {
        display_id,
        x: nx,
        y: ny,
    }
}

/// Returns `true` when physical viewport coordinate `(x, y)` lies inside the active
/// aspect-preserved remote video rectangle (and not on the black letterbox/pillarbox bars).
pub fn is_cursor_inside_video_rect(
    x: f64,
    y: f64,
    view_w: f64,
    view_h: f64,
    video_w: f64,
    video_h: f64,
) -> bool {
    if view_w <= 1.0 || view_h <= 1.0 {
        return false;
    }
    if video_w <= 0.0 || video_h <= 0.0 {
        return (0.0..=view_w).contains(&x) && (0.0..=view_h).contains(&y);
    }
    let video_ar = video_w / video_h;
    let view_ar = view_w / view_h;
    let (uv_scale_x, uv_scale_y) = if view_ar > video_ar {
        (view_ar / video_ar, 1.0)
    } else {
        (1.0, video_ar / view_ar)
    };
    let win_u = x / (view_w - 1.0);
    let win_v = y / (view_h - 1.0);
    let u = (win_u - 0.5) * uv_scale_x + 0.5;
    let v = (win_v - 0.5) * uv_scale_y + 0.5;
    (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)
}

/// Proportionally scale a Host straight-RGBA8 cursor bitmap so its rendered visual size on the
/// Viewer matches its exact size relative to the remote desktop inside the letterboxed viewport.
///
/// - `host_display_w` / `host_display_h`: Host display physical pixel dimensions (the pixel space
///   of `src_w x src_h`); pass `0` to fall back to `video_w x video_h`.
/// - `cursor_unit_divisor`: `1.0` on platforms whose custom cursor API uses physical pixels
///   (Windows `CreateIconIndirect`), or `window.scale_factor()` on platforms whose custom cursor
///   API uses logical points (macOS `NSImage::initWithSize` in `winit`).
#[allow(clippy::too_many_arguments)]
pub fn scale_cursor_rgba_proportional(
    rgba: &[u8],
    src_w: u16,
    src_h: u16,
    hot_x: u16,
    hot_y: u16,
    view_w: u32,
    view_h: u32,
    video_w: u32,
    video_h: u32,
    host_display_w: u32,
    host_display_h: u32,
    cursor_unit_divisor: f64,
) -> Option<(Vec<u8>, u16, u16, u16, u16)> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    if sw == 0 || sh == 0 || rgba.len() != sw * sh * 4 {
        return None;
    }

    let vw = view_w.max(1) as f64;
    let vh = view_h.max(1) as f64;
    let vid_w = video_w.max(1) as f64;
    let vid_h = video_h.max(1) as f64;
    let disp_w = if host_display_w > 0 && host_display_h > 0 {
        host_display_w as f64
    } else {
        vid_w
    };

    let video_ar = vid_w / vid_h;
    let view_ar = vw / vh;
    let rendered_w = if view_ar > video_ar {
        vh * video_ar
    } else {
        vw
    };

    let raw_scale = (rendered_w / disp_w) / cursor_unit_divisor.max(1.0);
    let max_src = (src_w.max(src_h) as f64).max(1.0);
    // Keep cursor readable in tiny windows (>= 12 units) and within OS hardware cursor limits (<= 128).
    let target_max = (max_src * raw_scale).clamp(12.0, 128.0);
    let eff_scale = target_max / max_src;

    let dst_w = ((src_w as f64 * eff_scale).round() as u16).clamp(1, 128);
    let dst_h = ((src_h as f64 * eff_scale).round() as u16).clamp(1, 128);
    let dst_hot_x = ((hot_x as f64 * eff_scale).round() as u16).min(dst_w - 1);
    let dst_hot_y = ((hot_y as f64 * eff_scale).round() as u16).min(dst_h - 1);

    if dst_w == src_w && dst_h == src_h {
        return Some((rgba.to_vec(), dst_w, dst_h, dst_hot_x, dst_hot_y));
    }

    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];
    let scale_x = (sw as f64) / (dw as f64);
    let scale_y = (sh as f64) / (dh as f64);

    // Premultiplied-alpha bilinear resampling avoids dark fringe halos along transparent cursor edges.
    for dy in 0..dh {
        let sy = ((dy as f64 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f64;
        for dx in 0..dw {
            let sx = ((dx as f64 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f64;

            let weights = [
                (x0, y0, (1.0 - fx) * (1.0 - fy)),
                (x1, y0, fx * (1.0 - fy)),
                (x0, y1, (1.0 - fx) * fy),
                (x1, y1, fx * fy),
            ];
            let mut pr = 0.0f64;
            let mut pg = 0.0f64;
            let mut pb = 0.0f64;
            let mut pa = 0.0f64;
            for (px, py, w) in weights {
                let off = (py * sw + px) * 4;
                let a = rgba[off + 3] as f64;
                let af = a / 255.0;
                pr += (rgba[off] as f64) * af * w;
                pg += (rgba[off + 1] as f64) * af * w;
                pb += (rgba[off + 2] as f64) * af * w;
                pa += a * w;
            }
            let out_off = (dy * dw + dx) * 4;
            if pa > 0.5 {
                let inv_a = 255.0 / pa;
                out[out_off] = (pr * inv_a).round().clamp(0.0, 255.0) as u8;
                out[out_off + 1] = (pg * inv_a).round().clamp(0.0, 255.0) as u8;
                out[out_off + 2] = (pb * inv_a).round().clamp(0.0, 255.0) as u8;
                out[out_off + 3] = pa.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    Some((out, dst_w, dst_h, dst_hot_x, dst_hot_y))
}

/// Apply Windows <-> macOS modifier mapping strategy on USB HID Usage Page 0x07 codes.
///
/// In `OfficeProductivity` mode:
/// - `Left Ctrl` -> `Left Command (GUI)` (so `Ctrl+C/V/X/Z/S/F/A/W/T` work naturally on macOS)
/// - `Left Win (GUI)` -> `Left Control` (retains macOS Control shortcuts)
/// - `Right Ctrl` stays `Right Control` (convenient for terminal `Ctrl+C` / `Ctrl+D`)
/// - `Alt` stays `Option (Alt)`
pub const fn translate_modifier_hid(hid_usage: u16, mode: ModifierMapMode) -> u16 {
    match mode {
        ModifierMapMode::Native => hid_usage,
        ModifierMapMode::OfficeProductivity => match hid_usage {
            HID_KEY_LEFT_CTRL => HID_KEY_LEFT_GUI,
            HID_KEY_LEFT_GUI => HID_KEY_LEFT_CTRL,
            other => other,
        },
    }
}

/// Apply scroll direction inversion (`Windows mouse wheel` <-> `macOS natural scrolling`).
pub fn adjust_scroll_delta(delta_x: f32, delta_y: f32, invert_scroll: bool) -> (f32, f32) {
    if invert_scroll {
        (-delta_x, -delta_y)
    } else {
        (delta_x, delta_y)
    }
}

/// Tracks currently depressed physical HID keys so focus loss or disconnect emits clean `KeyUp`
/// transitions and `ReleaseAllKeys` with zero stuck keys.
#[derive(Debug, Default)]
pub struct HeldKeyTracker {
    held: BTreeSet<u16>,
}

impl HeldKeyTracker {
    pub fn record(&mut self, hid_usage: u16, state: KeyState) {
        match state {
            KeyState::Pressed => {
                self.held.insert(hid_usage);
            }
            KeyState::Released => {
                self.held.remove(&hid_usage);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn held_keys(&self) -> Vec<u16> {
        self.held.iter().copied().collect()
    }

    /// Clear tracked keys and emit explicit `Key(Released)` events followed by `ReleaseAllKeys`.
    pub fn drain_release_events(&mut self) -> Vec<ReliableInputEvent> {
        if self.held.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<ReliableInputEvent> = self
            .held
            .iter()
            .copied()
            .map(|hid_usage| ReliableInputEvent::Key {
                hid_usage,
                state: KeyState::Released,
            })
            .collect();
        self.held.clear();
        out.push(ReliableInputEvent::ReleaseAllKeys);
        out
    }
}

/// Convert a Windows PS/2 Set-1 scancode (`WM_INPUT` Raw Input / `KBDLLHOOKSTRUCT.scanCode`)
/// + extended-key flag (`E0`) into USB HID Usage Page 0x07 (`u16`).
pub const fn windows_scancode_to_hid(scancode: u16, extended: bool) -> Option<u16> {
    if extended {
        return match scancode {
            0x1C => Some(0x58), // Numpad Enter
            0x1D => Some(HID_KEY_RIGHT_CTRL),
            0x35 => Some(0x54), // Numpad /
            0x38 => Some(HID_KEY_RIGHT_ALT),
            0x47 => Some(0x4A), // Home
            0x48 => Some(0x52), // Up
            0x49 => Some(0x4B), // PageUp
            0x4B => Some(0x50), // Left
            0x4D => Some(0x4F), // Right
            0x4F => Some(0x4D), // End
            0x50 => Some(0x51), // Down
            0x51 => Some(0x4E), // PageDown
            0x52 => Some(0x49), // Insert
            0x53 => Some(0x4C), // Delete
            0x5B => Some(HID_KEY_LEFT_GUI),
            0x5C => Some(HID_KEY_RIGHT_GUI),
            0x5D => Some(0x65), // Application / Menu
            _ => None,
        };
    }

    match scancode {
        0x01 => Some(HID_KEY_ESCAPE),
        0x02 => Some(0x1E), // 1
        0x03 => Some(0x1F), // 2
        0x04 => Some(0x20), // 3
        0x05 => Some(0x21), // 4
        0x06 => Some(0x22), // 5
        0x07 => Some(0x23), // 6
        0x08 => Some(0x24), // 7
        0x09 => Some(0x25), // 8
        0x0A => Some(0x26), // 9
        0x0B => Some(0x27), // 0
        0x0C => Some(0x2D), // -
        0x0D => Some(0x2E), // =
        0x0E => Some(HID_KEY_BACKSPACE),
        0x0F => Some(HID_KEY_TAB),
        0x10 => Some(0x14), // Q
        0x11 => Some(0x1A), // W
        0x12 => Some(0x08), // E
        0x13 => Some(0x15), // R
        0x14 => Some(0x17), // T
        0x15 => Some(0x1C), // Y
        0x16 => Some(0x18), // U
        0x17 => Some(0x0C), // I
        0x18 => Some(0x12), // O
        0x19 => Some(0x13), // P
        0x1A => Some(0x2F), // [
        0x1B => Some(0x30), // ]
        0x1C => Some(HID_KEY_ENTER),
        0x1D => Some(HID_KEY_LEFT_CTRL),
        0x1E => Some(HID_KEY_A),
        0x1F => Some(0x16), // S
        0x20 => Some(0x07), // D
        0x21 => Some(0x09), // F
        0x22 => Some(0x0A), // G
        0x23 => Some(0x0B), // H
        0x24 => Some(0x0D), // J
        0x25 => Some(0x0E), // K
        0x26 => Some(0x0F), // L
        0x27 => Some(0x33), // ;
        0x28 => Some(0x34), // '
        0x29 => Some(0x35), // `
        0x2A => Some(HID_KEY_LEFT_SHIFT),
        0x2B => Some(0x31), // \
        0x2C => Some(HID_KEY_Z),
        0x2D => Some(0x1B), // X
        0x2E => Some(HID_KEY_C),
        0x2F => Some(HID_KEY_V),
        0x30 => Some(0x05), // B
        0x31 => Some(0x11), // N
        0x32 => Some(0x10), // M
        0x33 => Some(0x36), // ,
        0x34 => Some(0x37), // .
        0x35 => Some(0x38), // /
        0x36 => Some(HID_KEY_RIGHT_SHIFT),
        0x37 => Some(0x55), // Numpad *
        0x38 => Some(HID_KEY_LEFT_ALT),
        0x39 => Some(HID_KEY_SPACE),
        0x3A => Some(0x39), // CapsLock
        0x3B => Some(0x3A), // F1
        0x3C => Some(0x3B), // F2
        0x3D => Some(0x3C), // F3
        0x3E => Some(0x3D), // F4
        0x3F => Some(0x3E), // F5
        0x40 => Some(0x3F), // F6
        0x41 => Some(0x40), // F7
        0x42 => Some(0x41), // F8
        0x43 => Some(0x42), // F9
        0x44 => Some(0x43), // F10
        0x57 => Some(0x44), // F11
        0x58 => Some(0x45), // F12
        _ => None,
    }
}

/// Convert USB HID Usage Page 0x07 (`u16`) into a Windows PS/2 Set-1 scancode + extended (`E0`) flag
/// suitable for `SendInput` (`KEYBDINPUT` with `KEYEVENTF_SCANCODE` and optional `KEYEVENTF_EXTENDEDKEY`).
pub const fn hid_to_windows_scancode(hid_usage: u16) -> Option<(u16, bool)> {
    match hid_usage {
        0x04 => Some((0x1E, false)), // A
        0x05 => Some((0x30, false)), // B
        0x06 => Some((0x2E, false)), // C
        0x07 => Some((0x20, false)), // D
        0x08 => Some((0x12, false)), // E
        0x09 => Some((0x21, false)), // F
        0x0A => Some((0x22, false)), // G
        0x0B => Some((0x23, false)), // H
        0x0C => Some((0x17, false)), // I
        0x0D => Some((0x24, false)), // J
        0x0E => Some((0x25, false)), // K
        0x0F => Some((0x26, false)), // L
        0x10 => Some((0x32, false)), // M
        0x11 => Some((0x31, false)), // N
        0x12 => Some((0x18, false)), // O
        0x13 => Some((0x19, false)), // P
        0x14 => Some((0x10, false)), // Q
        0x15 => Some((0x13, false)), // R
        0x16 => Some((0x1F, false)), // S
        0x17 => Some((0x14, false)), // T
        0x18 => Some((0x16, false)), // U
        0x19 => Some((0x2F, false)), // V
        0x1A => Some((0x11, false)), // W
        0x1B => Some((0x2D, false)), // X
        0x1C => Some((0x15, false)), // Y
        0x1D => Some((0x2C, false)), // Z
        0x1E => Some((0x02, false)), // 1
        0x1F => Some((0x03, false)), // 2
        0x20 => Some((0x04, false)), // 3
        0x21 => Some((0x05, false)), // 4
        0x22 => Some((0x06, false)), // 5
        0x23 => Some((0x07, false)), // 6
        0x24 => Some((0x08, false)), // 7
        0x25 => Some((0x09, false)), // 8
        0x26 => Some((0x0A, false)), // 9
        0x27 => Some((0x0B, false)), // 0
        0x28 => Some((0x1C, false)), // Enter
        0x29 => Some((0x01, false)), // Escape
        0x2A => Some((0x0E, false)), // Backspace
        0x2B => Some((0x0F, false)), // Tab
        0x2C => Some((0x39, false)), // Space
        0x2D => Some((0x0C, false)), // -
        0x2E => Some((0x0D, false)), // =
        0x2F => Some((0x1A, false)), // [
        0x30 => Some((0x1B, false)), // ]
        0x31 => Some((0x2B, false)), // \
        0x33 => Some((0x27, false)), // ;
        0x34 => Some((0x28, false)), // '
        0x35 => Some((0x29, false)), // `
        0x36 => Some((0x33, false)), // ,
        0x37 => Some((0x34, false)), // .
        0x38 => Some((0x35, false)), // /
        0x39 => Some((0x3A, false)), // CapsLock
        0x3A => Some((0x3B, false)), // F1
        0x3B => Some((0x3C, false)), // F2
        0x3C => Some((0x3D, false)), // F3
        0x3D => Some((0x3E, false)), // F4
        0x3E => Some((0x3F, false)), // F5
        0x3F => Some((0x40, false)), // F6
        0x40 => Some((0x41, false)), // F7
        0x41 => Some((0x42, false)), // F8
        0x42 => Some((0x43, false)), // F9
        0x43 => Some((0x44, false)), // F10
        0x44 => Some((0x57, false)), // F11
        0x45 => Some((0x58, false)), // F12
        0x49 => Some((0x52, true)),  // Insert
        0x4A => Some((0x47, true)),  // Home
        0x4B => Some((0x49, true)),  // PageUp
        0x4C => Some((0x53, true)),  // Delete
        0x4D => Some((0x4F, true)),  // End
        0x4E => Some((0x51, true)),  // PageDown
        0x4F => Some((0x4D, true)),  // Right Arrow
        0x50 => Some((0x4B, true)),  // Left Arrow
        0x51 => Some((0x50, true)),  // Down Arrow
        0x52 => Some((0x48, true)),  // Up Arrow
        0x54 => Some((0x35, true)),  // Numpad /
        0x55 => Some((0x37, false)), // Numpad *
        0x58 => Some((0x1C, true)),  // Numpad Enter
        0x65 => Some((0x5D, true)),  // Application / Menu
        0xE0 => Some((0x1D, false)), // Left Ctrl
        0xE1 => Some((0x2A, false)), // Left Shift
        0xE2 => Some((0x38, false)), // Left Alt
        0xE3 => Some((0x5B, true)),  // Left Win (GUI)
        0xE4 => Some((0x1D, true)),  // Right Ctrl
        0xE5 => Some((0x36, false)), // Right Shift
        0xE6 => Some((0x38, true)),  // Right Alt
        0xE7 => Some((0x5C, true)),  // Right Win (GUI)
        _ => None,
    }
}

/// Convert USB HID Usage Page 0x07 (`u16`) into macOS virtual `CGKeyCode` (ANSI layout).
pub const fn hid_to_macos_cgkeycode(hid_usage: u16) -> Option<u16> {
    match hid_usage {
        0x04 => Some(0x00), // A
        0x05 => Some(0x0B), // B
        0x06 => Some(0x08), // C
        0x07 => Some(0x02), // D
        0x08 => Some(0x0E), // E
        0x09 => Some(0x03), // F
        0x0A => Some(0x05), // G
        0x0B => Some(0x04), // H
        0x0C => Some(0x22), // I
        0x0D => Some(0x26), // J
        0x0E => Some(0x28), // K
        0x0F => Some(0x25), // L
        0x10 => Some(0x2E), // M
        0x11 => Some(0x2D), // N
        0x12 => Some(0x1F), // O
        0x13 => Some(0x23), // P
        0x14 => Some(0x0C), // Q
        0x15 => Some(0x0F), // R
        0x16 => Some(0x01), // S
        0x17 => Some(0x11), // T
        0x18 => Some(0x20), // U
        0x19 => Some(0x09), // V
        0x1A => Some(0x0D), // W
        0x1B => Some(0x07), // X
        0x1C => Some(0x10), // Y
        0x1D => Some(0x06), // Z
        0x1E => Some(0x12), // 1
        0x1F => Some(0x13), // 2
        0x20 => Some(0x14), // 3
        0x21 => Some(0x15), // 4
        0x22 => Some(0x17), // 5
        0x23 => Some(0x16), // 6
        0x24 => Some(0x1A), // 7
        0x25 => Some(0x1C), // 8
        0x26 => Some(0x19), // 9
        0x27 => Some(0x1D), // 0
        0x28 => Some(0x24), // Return
        0x29 => Some(0x35), // Escape
        0x2A => Some(0x33), // Delete (Backspace)
        0x2B => Some(0x30), // Tab
        0x2C => Some(0x31), // Space
        0x2D => Some(0x1B), // -
        0x2E => Some(0x18), // =
        0x2F => Some(0x21), // [
        0x30 => Some(0x1E), // ]
        0x31 => Some(0x2A), // \
        0x33 => Some(0x29), // ;
        0x34 => Some(0x27), // '
        0x35 => Some(0x32), // `
        0x36 => Some(0x2B), // ,
        0x37 => Some(0x2F), // .
        0x38 => Some(0x2C), // /
        0x39 => Some(0x39), // CapsLock
        0x3A => Some(0x7A), // F1
        0x3B => Some(0x78), // F2
        0x3C => Some(0x63), // F3
        0x3D => Some(0x76), // F4
        0x3E => Some(0x60), // F5
        0x3F => Some(0x61), // F6
        0x40 => Some(0x62), // F7
        0x41 => Some(0x64), // F8
        0x42 => Some(0x65), // F9
        0x43 => Some(0x6D), // F10
        0x44 => Some(0x67), // F11
        0x45 => Some(0x6F), // F12
        0x49 => Some(0x72), // Help / Insert
        0x4A => Some(0x73), // Home
        0x4B => Some(0x74), // PageUp
        0x4C => Some(0x75), // Forward Delete
        0x4D => Some(0x77), // End
        0x4E => Some(0x79), // PageDown
        0x4F => Some(0x7C), // Right Arrow
        0x50 => Some(0x7B), // Left Arrow
        0x51 => Some(0x7D), // Down Arrow
        0x52 => Some(0x7E), // Up Arrow
        0x58 => Some(0x4C), // Keypad Enter
        0xE0 => Some(0x3B), // Left Control
        0xE1 => Some(0x38), // Left Shift
        0xE2 => Some(0x3A), // Left Option
        0xE3 => Some(0x37), // Left Command
        0xE4 => Some(0x3E), // Right Control
        0xE5 => Some(0x3C), // Right Shift
        0xE6 => Some(0x3D), // Right Option
        0xE7 => Some(0x36), // Right Command
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_productivity_swaps_left_ctrl_and_cmd_while_preserving_right_ctrl() {
        assert_eq!(
            translate_modifier_hid(HID_KEY_LEFT_CTRL, ModifierMapMode::OfficeProductivity),
            HID_KEY_LEFT_GUI
        );
        assert_eq!(
            translate_modifier_hid(HID_KEY_LEFT_GUI, ModifierMapMode::OfficeProductivity),
            HID_KEY_LEFT_CTRL
        );
        assert_eq!(
            translate_modifier_hid(HID_KEY_RIGHT_CTRL, ModifierMapMode::OfficeProductivity),
            HID_KEY_RIGHT_CTRL
        );
        assert_eq!(
            translate_modifier_hid(HID_KEY_LEFT_CTRL, ModifierMapMode::Native),
            HID_KEY_LEFT_CTRL
        );
    }

    #[test]
    fn windows_scancode_to_hid_and_macos_cgkeycode_roundtrip() {
        // Windows Left Ctrl (0x1D) -> HID 0xE0 -> OfficeProductivity -> HID Left Cmd (0xE3) -> macOS CGKeyCode 0x37
        let hid = windows_scancode_to_hid(0x1D, false).unwrap();
        assert_eq!(hid, HID_KEY_LEFT_CTRL);
        let mapped = translate_modifier_hid(hid, ModifierMapMode::OfficeProductivity);
        assert_eq!(hid_to_macos_cgkeycode(mapped), Some(0x37));

        // Windows 'C' (0x2E) -> HID 0x06 -> macOS CGKeyCode 0x08
        let hid_c = windows_scancode_to_hid(0x2E, false).unwrap();
        assert_eq!(hid_c, HID_KEY_C);
        assert_eq!(hid_to_macos_cgkeycode(hid_c), Some(0x08));

        // Extended Right Arrow (0x4D, E0) -> HID 0x4F -> macOS CGKeyCode 0x7C
        let hid_right = windows_scancode_to_hid(0x4D, true).unwrap();
        assert_eq!(hid_to_macos_cgkeycode(hid_right), Some(0x7C));
    }

    #[test]
    fn hid_to_windows_scancode_roundtrips_all_common_and_extended_keys() {
        for (sc, ext, expected_hid) in [
            (0x1E, false, HID_KEY_A),
            (0x2E, false, HID_KEY_C),
            (0x1D, false, HID_KEY_LEFT_CTRL),
            (0x1D, true, HID_KEY_RIGHT_CTRL),
            (0x5B, true, HID_KEY_LEFT_GUI),
            (0x4D, true, 0x4F), // Right Arrow
            (0x1C, false, HID_KEY_ENTER),
            (0x1C, true, 0x58), // Numpad Enter
        ] {
            assert_eq!(windows_scancode_to_hid(sc, ext), Some(expected_hid));
            assert_eq!(hid_to_windows_scancode(expected_hid), Some((sc, ext)));
        }
    }

    #[test]
    fn held_key_tracker_drains_all_releases_and_appends_guard() {
        let mut tracker = HeldKeyTracker::default();
        tracker.record(HID_KEY_LEFT_GUI, KeyState::Pressed);
        tracker.record(HID_KEY_C, KeyState::Pressed);
        let drained = tracker.drain_release_events();
        assert!(tracker.is_empty());
        assert_eq!(drained.len(), 3);
        assert_eq!(drained.last(), Some(&ReliableInputEvent::ReleaseAllKeys));
    }

    #[test]
    fn letterbox_cursor_normalization_maps_video_edges_without_drift() {
        // 16:9 Windows viewport (3840x2160) displaying a 16" MacBook Pro (3456x2234).
        // Video height fills 2160px -> scaled width = 2160 * (3456 / 2234) = 3341.52px;
        // left pillarbox edge is at (3840 - 3341.52) / 2 = 249.24px.
        let view_w = 3840.0;
        let view_h = 2160.0;
        let vid_w = 3456.0;
        let vid_h = 2234.0;
        let left_edge = (view_w - view_h * (vid_w / vid_h)) * 0.5;
        let right_edge = view_w - left_edge;

        let p_left =
            normalize_cursor_point_in_letterbox(left_edge, 1080.0, view_w, view_h, vid_w, vid_h, 0);
        let p_mid =
            normalize_cursor_point_in_letterbox(1919.5, 1079.5, view_w, view_h, vid_w, vid_h, 0);
        let p_right = normalize_cursor_point_in_letterbox(
            right_edge - 1.0,
            1080.0,
            view_w,
            view_h,
            vid_w,
            vid_h,
            0,
        );

        assert!(
            p_left.x <= 0.002,
            "left video edge must map to ~0.0, got {}",
            p_left.x
        );
        assert!((p_mid.x - 0.5).abs() < 0.002 && (p_mid.y - 0.5).abs() < 0.002);
        assert!(
            p_right.x >= 0.998,
            "right video edge must map to ~1.0, got {}",
            p_right.x
        );

        // Tall viewport (1000x1000) displaying 16:9 (1920x1080): top/bottom letterbox bars.
        let top_edge = (1000.0 - 1000.0 * (1080.0 / 1920.0)) * 0.5;
        let p_top =
            normalize_cursor_point_in_letterbox(500.0, top_edge, 1000.0, 1000.0, 1920.0, 1080.0, 0);
        assert!(
            p_top.y <= 0.002,
            "top video edge must map to ~0.0, got {}",
            p_top.y
        );

        assert!(!is_cursor_inside_video_rect(
            10.0, 1080.0, view_w, view_h, vid_w, vid_h
        ));
        assert!(is_cursor_inside_video_rect(
            1920.0, 1080.0, view_w, view_h, vid_w, vid_h
        ));
        assert!(!is_cursor_inside_video_rect(
            3830.0, 1080.0, view_w, view_h, vid_w, vid_h
        ));
    }

    #[test]
    fn scale_cursor_rgba_proportional_matches_remote_viewport_and_hotspot() {
        // 48x48 Retina Mac cursor on 3456x2234 display rendered in a half-size 1728x1117 Windows
        // viewport (cursor_unit_divisor = 1.0) -> should scale to exact 24x24 with hotspot (4, 2).
        let mut src = vec![0u8; 48 * 48 * 4];
        for px in src.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[255, 255, 255, 255]);
        }
        let (out, dw, dh, hx, hy) = scale_cursor_rgba_proportional(
            &src, 48, 48, 8, 4, 1728, 1117, 3456, 2234, 3456, 2234, 1.0,
        )
        .expect("scaled cursor");
        assert_eq!((dw, dh), (24, 24));
        assert_eq!((hx, hy), (4, 2));
        assert_eq!(out.len(), 24 * 24 * 4);
        assert_eq!(&out[0..4], &[255, 255, 255, 255]);

        // Same 48x48 cursor on 3840x2160 Host viewed on a 2x Retina macOS window (3456x2234 physical,
        // cursor_unit_divisor = 2.0): rendered_w = 3456, scale = (3456/3840)/2 = 0.45 -> ~22x22 pt.
        let (_, mdw, mdh, _, _) = scale_cursor_rgba_proportional(
            &src, 48, 48, 8, 4, 3456, 2234, 3840, 2160, 3840, 2160, 2.0,
        )
        .expect("macos scaled cursor");
        assert_eq!((mdw, mdh), (22, 22));
    }
}
