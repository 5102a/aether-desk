//! P2 Visual Network Diagnostics (`egui` sparkline painter) + re-exports from
//! framework-agnostic `aether_desk_runtime::diagnostics`.

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

#[cfg(test)]
use crate::backend::ViewerLiveTelemetry;
#[cfg(test)]
use crate::storage::AppConfig;
#[cfg(test)]
use aether_core::protocol::control::PathMode;
#[cfg(test)]
use aether_desk_runtime::diagnostics::build_sanitized_diagnostic_bundle;
pub use aether_desk_runtime::diagnostics::{export_sanitized_diagnostic_bundle, TelemetryHistory};

use crate::fonts::AetherPalette;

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
