//! P2 Visual Network Diagnostics, Live Telemetry Curves, and 1-Click Sanitized Bundle Export.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use aether_core::protocol::control::PathMode;
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use serde::Serialize;

use crate::backend::ViewerLiveTelemetry;
use crate::fonts::AetherPalette;
use crate::storage::AppConfig;

const MAX_SAMPLES: usize = 180;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct TelemetrySample {
    pub rtt_ms: f32,
    pub fps: f32,
    pub bitrate_kbps: f32,
    pub packet_loss_pct: f32,
    pub fec_recoveries: u32,
    pub still_frames: u32,
    pub is_direct: bool,
}

#[derive(Default)]
pub struct TelemetryHistory {
    pub samples: VecDeque<TelemetrySample>,
    pub path_switches: u32,
    last_direct: Option<bool>,
    // Precomputed zero-allocation chart slices & stats (updated once/sec on `push()`, O(1) on UI frame).
    rtt_series: Vec<f32>,
    fps_series: Vec<f32>,
    cached_avg_rtt: f32,
    cached_jitter_ms: f32,
    cached_avg_fps: f32,
}

impl TelemetryHistory {
    pub fn push(&mut self, t: &ViewerLiveTelemetry) {
        let is_direct = t.path_mode == PathMode::DirectP2p;
        if let Some(prev) = self.last_direct {
            if prev != is_direct {
                self.path_switches += 1;
            }
        }
        self.last_direct = Some(is_direct);
        if self.samples.len() >= MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(TelemetrySample {
            rtt_ms: t.rtt_ms,
            fps: t.fps,
            bitrate_kbps: t.bitrate_kbps,
            packet_loss_pct: t.packet_loss_pct,
            fec_recoveries: t.fec_recoveries,
            still_frames: t.still_frames,
            is_direct,
        });
        self.recompute_cache();
    }

    fn recompute_cache(&mut self) {
        let n = self.samples.len();
        self.rtt_series.clear();
        self.fps_series.clear();
        if n == 0 {
            self.cached_avg_rtt = 0.0;
            self.cached_jitter_ms = 0.0;
            self.cached_avg_fps = 0.0;
            return;
        }
        self.rtt_series.reserve(n);
        self.fps_series.reserve(n);
        let mut rtt_sum = 0.0f32;
        let mut fps_sum = 0.0f32;
        let mut jitter_sum = 0.0f32;
        let mut prev_rtt: Option<f32> = None;
        for s in &self.samples {
            self.rtt_series.push(s.rtt_ms);
            self.fps_series.push(s.fps);
            rtt_sum += s.rtt_ms;
            fps_sum += s.fps;
            if let Some(p) = prev_rtt {
                jitter_sum += (s.rtt_ms - p).abs();
            }
            prev_rtt = Some(s.rtt_ms);
        }
        self.cached_avg_rtt = rtt_sum / (n as f32);
        self.cached_avg_fps = fps_sum / (n as f32);
        self.cached_jitter_ms = if n >= 2 {
            jitter_sum / ((n - 1) as f32)
        } else {
            0.0
        };
    }

    #[inline]
    pub fn avg_rtt(&self) -> f32 {
        self.cached_avg_rtt
    }

    #[inline]
    pub fn jitter_ms(&self) -> f32 {
        self.cached_jitter_ms
    }

    #[inline]
    pub fn avg_fps(&self) -> f32 {
        self.cached_avg_fps
    }

    #[inline]
    pub fn rtt_series(&self) -> &[f32] {
        &self.rtt_series
    }

    #[inline]
    pub fn fps_series(&self) -> &[f32] {
        &self.fps_series
    }
}

/// Paint a crisp, theme-aware real-time sparkline curve card using native `egui::Painter`.
pub fn paint_metric_chart(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    title: &str,
    unit: &str,
    values: &[f32],
    line_color: Color32,
    min_scale_ceiling: f32,
) {
    let cur = values.last().copied().unwrap_or(0.0);
    let max_v = values
        .iter()
        .copied()
        .fold(0.0f32, f32::max)
        .max(min_scale_ceiling);
    let avg_v = if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f32>() / (values.len() as f32)
    };

    egui::Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .strong()
                        .size(12.5)
                        .color(pal.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("当前 {cur:.1}{unit} · 均值 {avg_v:.1}{unit}"))
                            .size(11.0)
                            .color(line_color),
                    );
                });
            });
            ui.add_space(6.0);

            let desired = Vec2::new(ui.available_width().max(180.0), 84.0);
            let (rect, _resp) = ui.allocate_exact_size(desired, Sense::hover());
            let painter = ui.painter_at(rect);

            painter.rect_filled(rect, CornerRadius::same(7), pal.chart_bg);
            painter.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(1.0, pal.divider),
                StrokeKind::Inside,
            );

            // Horizontal reference grid lines
            for frac in [0.25, 0.5, 0.75] {
                let y = rect.bottom() - rect.height() * frac;
                painter.line_segment(
                    [
                        Pos2::new(rect.left() + 4.0, y),
                        Pos2::new(rect.right() - 4.0, y),
                    ],
                    Stroke::new(1.0, pal.chart_grid),
                );
            }

            if values.len() >= 2 {
                let pad = 6.0;
                let inner = Rect::from_min_max(
                    Pos2::new(rect.left() + pad, rect.top() + pad),
                    Pos2::new(rect.right() - pad, rect.bottom() - pad),
                );
                let step = inner.width() / ((values.len() - 1) as f32);
                let pts: Vec<Pos2> = values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let x = inner.left() + (i as f32) * step;
                        let norm = (v / max_v).clamp(0.0, 1.0);
                        let y = inner.bottom() - norm * inner.height();
                        Pos2::new(x, y)
                    })
                    .collect();
                painter.add(egui::Shape::line(pts, Stroke::new(2.0, line_color)));
            } else {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "连接远程桌面后自动采集实时曲线",
                    egui::FontId::proportional(11.5),
                    pal.text_muted,
                );
            }
        });
}

fn fnv1a_short_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let folded = ((hash >> 32) ^ hash) as u32;
    format!("{folded:08x}")
}

/// Redact a device hostname to an irreversible pseudonymous tag (`device-<hash>`).
pub fn redact_device_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "device-unset".to_string()
    } else {
        format!("device-{}", fnv1a_short_hex(trimmed))
    }
}

/// Truncate an EndpointId to a short prefix + hash so full public keys are not leaked in issues.
pub fn redact_endpoint_id(endpoint_id: &str) -> String {
    let trimmed = endpoint_id.trim();
    if trimmed.is_empty() {
        return "unset".to_string();
    }
    let prefix: String = trimmed.chars().take(6).collect();
    format!("{prefix}…#{}", fnv1a_short_hex(trimmed))
}

fn is_token_char(b: u8) -> bool {
    !b.is_ascii_whitespace()
        && !matches!(
            b,
            b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'&' | b'<' | b'>'
        )
}

fn redact_bearer_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if lower_bytes[i..].starts_with(b"bearer ")
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            out.push_str(&input[i..i + 7]);
            let mut j = i + 7;
            while j < bytes.len() && bytes[j] == b' ' {
                out.push(' ');
                j += 1;
            }
            let start = j;
            while j < bytes.len() && is_token_char(bytes[j]) {
                j += 1;
            }
            if j > start {
                out.push_str("[REDACTED_TOKEN]");
                i = j;
                continue;
            }
            i = start;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_key_value_secrets(input: &str) -> String {
    const SECRET_KEYS: &[&str] = &[
        "iroh_relay_access_token",
        "relay_token",
        "relay-token",
        "auth_token",
        "access_token",
        "password",
        "secret",
        "token",
    ];
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched_key_len = None;
        if i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_') {
            for key in SECRET_KEYS {
                if lower_bytes[i..].starts_with(key.as_bytes()) {
                    let after = i + key.len();
                    if after < bytes.len()
                        && matches!(bytes[after], b'=' | b':' | b'"' | b'\'' | b' ')
                    {
                        matched_key_len = Some(key.len());
                        break;
                    }
                }
            }
        }
        if let Some(klen) = matched_key_len {
            let mut j = i + klen;
            // Allow optional closing quote on JSON key (e.g. `"relay_token": "value"`).
            if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                j += 1;
            }
            while j < bytes.len() && bytes[j] == b' ' {
                j += 1;
            }
            let has_delim = if j < bytes.len() && matches!(bytes[j], b'=' | b':') {
                j += 1;
                true
            } else {
                // CLI flag form: `--relay-token <val>`
                i >= 2 && &bytes[i - 2..i] == b"--" && j > i + klen
            };
            if has_delim {
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                let quote = if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let q = bytes[j];
                    j += 1;
                    Some(q)
                } else {
                    None
                };
                let val_start = j;
                while j < bytes.len() {
                    if let Some(q) = quote {
                        if bytes[j] == q {
                            break;
                        }
                    } else if !is_token_char(bytes[j]) {
                        break;
                    }
                    j += 1;
                }
                if j > val_start {
                    out.push_str(&input[i..val_start]);
                    out.push_str("[REDACTED_TOKEN]");
                    i = j;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_user_home_paths(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // Windows: `C:\Users\<user>` or `C:/Users/<user>`
        if i + 9 <= bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (lower_bytes[i + 2..].starts_with(b"\\users\\")
                || lower_bytes[i + 2..].starts_with(b"/users/"))
        {
            let mut j = i + 9;
            while j < bytes.len()
                && !matches!(
                    bytes[j],
                    b'\\' | b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';'
                )
            {
                j += 1;
            }
            if j > i + 9 {
                out.push_str("[REDACTED_HOME]");
                i = j;
                continue;
            }
        }
        // macOS / Linux: `/Users/<user>` or `/home/<user>`
        let unix_prefix_len = if lower_bytes[i..].starts_with(b"/users/") {
            Some(7usize)
        } else if lower_bytes[i..].starts_with(b"/home/") {
            Some(6usize)
        } else {
            None
        };
        if let Some(plen) = unix_prefix_len {
            if i == 0 || !bytes[i - 1].is_ascii_alphanumeric() {
                let mut j = i + plen;
                while j < bytes.len()
                    && !matches!(
                        bytes[j],
                        b'/' | b'\\' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';'
                    )
                {
                    j += 1;
                }
                if j > i + plen {
                    out.push_str("[REDACTED_HOME]");
                    i = j;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_ipv4_at(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
        return None;
    }
    let mut pos = start;
    for octet_idx in 0..4 {
        let seg_start = pos;
        let mut val: u16 = 0;
        let mut digits = 0usize;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() && digits < 3 {
            val = val * 10 + u16::from(bytes[pos] - b'0');
            pos += 1;
            digits += 1;
        }
        if digits == 0 || val > 255 || (digits > 1 && bytes[seg_start] == b'0') {
            return None;
        }
        if octet_idx < 3 {
            if pos >= bytes.len() || bytes[pos] != b'.' {
                return None;
            }
            pos += 1;
        }
    }
    if pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'.') {
        return None;
    }
    Some(pos)
}

fn redact_ipv4_addresses(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            if let Some(end) = parse_ipv4_at(bytes, i) {
                out.push_str("[REDACTED_IP]");
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Sanitize a single diagnostic log line by stripping bearer tokens, secret values,
/// OS user home paths, and IPv4 addresses.
pub fn sanitize_log_line(line: &str) -> String {
    let step1 = redact_bearer_tokens(line);
    let step2 = redact_key_value_secrets(&step1);
    let step3 = redact_user_home_paths(&step2);
    redact_ipv4_addresses(&step3)
}

/// Build a sanitized diagnostic JSON bundle (redacting device names, endpoint IDs,
/// relay tokens, user home paths, and IPv4 addresses) for safe public issue triage.
pub fn build_sanitized_diagnostic_bundle(
    config: &AppConfig,
    local_endpoint_id: &str,
    history: &TelemetryHistory,
    recent_logs: &[String],
    generated_unix_secs: u64,
) -> serde_json::Value {
    let sanitized_logs: Vec<String> = recent_logs.iter().map(|l| sanitize_log_line(l)).collect();
    serde_json::json!({
        "generated_unix_secs": generated_unix_secs,
        "app_version": aether_core::version::APP_VERSION,
        "git_sha": aether_core::version::GIT_SHA,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "device_name": redact_device_name(&config.effective_device_name()),
        "endpoint_id": redact_endpoint_id(local_endpoint_id),
        "relay_configured": !config.relay_url.trim().is_empty(),
        "relay_token_configured": !config.relay_token.trim().is_empty(),
        "allowed_peers_count": config.allowed_peers.len(),
        "saved_hosts_count": config.saved_hosts.len(),
        "telemetry_summary": {
            "samples": history.samples.len(),
            "avg_rtt_ms": history.avg_rtt(),
            "jitter_ms": history.jitter_ms(),
            "avg_fps": history.avg_fps(),
            "path_switches": history.path_switches,
        },
        "recent_samples": history.samples.iter().copied().collect::<Vec<_>>(),
        "recent_logs": sanitized_logs,
    })
}

/// Export a sanitized diagnostic JSON bundle (redacting identifiers, tokens, paths & IPs) for issue triage.
pub fn export_sanitized_diagnostic_bundle(
    config: &AppConfig,
    local_endpoint_id: &str,
    history: &TelemetryHistory,
    recent_logs: &[String],
) -> anyhow::Result<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let out_dir = AppConfig::config_dir();
    std::fs::create_dir_all(&out_dir)?;
    let path = out_dir.join(format!("aether-diagnostic-{ts}.json"));
    let bundle =
        build_sanitized_diagnostic_bundle(config, local_endpoint_id, history, recent_logs, ts);
    std::fs::write(&path, serde_json::to_string_pretty(&bundle)?)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::protocol::media::VideoDeliveryMode;

    #[test]
    fn telemetry_history_tracks_jitter_and_path_switches() {
        let mut h = TelemetryHistory::default();
        h.push(&ViewerLiveTelemetry {
            path_mode: PathMode::RelayFallback,
            delivery_mode: VideoDeliveryMode::RelayCancellableStream,
            rtt_ms: 40.0,
            fps: 60.0,
            bitrate_kbps: 2400.0,
            decode_ms: 6.0,
            packet_loss_pct: 0.2,
            fec_recoveries: 0,
            still_frames: 1,
        });
        h.push(&ViewerLiveTelemetry {
            path_mode: PathMode::DirectP2p,
            delivery_mode: VideoDeliveryMode::P2pDatagramFec,
            rtt_ms: 10.0,
            fps: 60.0,
            bitrate_kbps: 4800.0,
            decode_ms: 4.0,
            packet_loss_pct: 0.0,
            fec_recoveries: 1,
            still_frames: 2,
        });
        assert_eq!(h.path_switches, 1);
        assert!((h.avg_rtt() - 25.0).abs() < 0.01);
        assert!((h.jitter_ms() - 30.0).abs() < 0.01);
    }

    #[test]
    fn diagnostic_bundle_redacts_sensitive_values() {
        let cfg = AppConfig {
            device_name: "Dummy-Private-Workstation".to_string(),
            relay_url: "https://relay.example.com/".to_string(),
            relay_token: "dummy-test-relay-credential".to_string(),
            ..Default::default()
        };

        let full_endpoint_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let logs = vec![
            "auth header: Authorization: Bearer dummy-bearer-test-val".to_string(),
            "cli args: --relay-token dummy-cli-test-val relay_token=dummy-kv-test-val".to_string(),
            r#"json payload: {"relay_token": "dummy-json-test-val"}"#.to_string(),
            r"win path: C:\Users\alice_dummy\AppData\Roaming\AetherDesk\app-config.json"
                .to_string(),
            "mac path: /Users/bob_dummy/Library/Application Support/AetherDesk".to_string(),
            "linux path: /home/carol_dummy/.config/aether-desk".to_string(),
            "net: lan=192.0.2.42:4100 wan=203.0.113.99 version=v0.5.1".to_string(),
        ];

        let bundle = build_sanitized_diagnostic_bundle(
            &cfg,
            full_endpoint_id,
            &TelemetryHistory::default(),
            &logs,
            1_700_000_000,
        );
        let serialized = serde_json::to_string_pretty(&bundle).expect("serialize bundle");

        for forbidden in [
            "Dummy-Private-Workstation",
            full_endpoint_id,
            "dummy-test-relay-credential",
            "dummy-bearer-test-val",
            "dummy-cli-test-val",
            "dummy-kv-test-val",
            "dummy-json-test-val",
            "alice_dummy",
            "bob_dummy",
            "carol_dummy",
            "192.0.2.42",
            "203.0.113.99",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "sanitized diagnostic bundle leaked forbidden value: {forbidden}"
            );
        }

        assert!(serialized.contains("[REDACTED_TOKEN]"));
        assert!(serialized.contains("[REDACTED_HOME]"));
        assert!(serialized.contains("[REDACTED_IP]"));
        assert!(serialized.contains("v0.5.1"));
        assert!(bundle["device_name"]
            .as_str()
            .unwrap_or_default()
            .starts_with("device-"));
        assert!(bundle["endpoint_id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("012345…#"));
    }

    #[test]
    #[ignore = "manual release perf benchmark"]
    fn bench_diagnostics_ui_frame_prep() {
        use std::time::Instant;
        let mut h = TelemetryHistory::default();
        for i in 0..180 {
            h.push(&ViewerLiveTelemetry {
                path_mode: PathMode::DirectP2p,
                delivery_mode: VideoDeliveryMode::P2pDatagramFec,
                rtt_ms: 8.0 + (i % 7) as f32 * 0.4,
                fps: 58.0 + (i % 4) as f32,
                bitrate_kbps: 3200.0,
                decode_ms: 5.0,
                packet_loss_pct: 0.0,
                fec_recoveries: i as u32,
                still_frames: 1,
            });
        }
        let iters = 10_000usize;
        let t0 = Instant::now();
        let mut acc = 0.0f32;
        for _ in 0..iters {
            acc += h.avg_rtt() + h.jitter_ms() + h.avg_fps();
            let rtts = h.rtt_series();
            let fpss = h.fps_series();
            acc += std::hint::black_box(rtts[0] + fpss[0]);
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        println!(
            "BENCH_DIAG_10K: total_ms={:.3} per_frame_ns={:.1} acc={acc:.1}",
            elapsed_us / 1000.0,
            elapsed_us * 1000.0 / iters as f64
        );
    }
}
