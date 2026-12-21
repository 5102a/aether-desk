//! Minimalist cross-platform UI for `AetherDesk` (Obsidian Dark + Porcelain Light + System theme):
//! - 4 clean sidebar destinations: `设备` / `本机被控` / `工作区` / `设置`
//! - Device home screen: 2-column live device cards + collapsible smart Add/Pair drawer
//! - Native painter-drawn toggle switches, segmented controls, and crisp vector sidebar icons
//! - Remote Desktop Floating Capsule HUD: auto-collapses to a 28px top pill after 3s, expands
//!   into 5 restrained groups with clean frosted popovers for Display/Input and Shortcuts/Power.

use std::path::PathBuf;
use std::time::Instant;

use aether_core::app_config::{short_id, SavedForwardTemplate};
use aether_core::audit::{generate_qr_matrix, PairInvite};
use aether_core::protocol::control::{
    PathMode, PrivacyScreenFit, RemotePowerAction, SystemShortcut,
};
use aether_core::protocol::input::ModifierMapMode;
use aether_core::protocol::media::{QualityPreset, VideoDeliveryMode};
use aether_core::protocol::tunnel::PeerPermissions;
use aether_core::service_install::query_host_service_status;
use aether_renderer::DisplayScaleMode;
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Vec2,
};

use crate::backend::HostStatus;
use crate::diagnostics::paint_metric_chart;
use crate::fonts::{
    medium_text, mono_text, regular_text, semibold_text, AetherPalette, ThemePreference,
    FONT_FAMILY_MEDIUM,
};
use crate::icons::{paint_brand_logo, paint_icon, Icon};
use crate::tunnel_backend::{GuiForwardKind, TunnelWorkspaceCmd};
use crate::vt100::encode_egui_key_for_pty;
use crate::{
    AetherDeskApp, ControlCenterTab, DeviceFilter, HostSubTab, NavTab, SettingsSubTab,
    TerminalSubTab, UiActions, WorkspaceSubTab, APP_VERSION, DASHBOARD_CHROME_HEIGHT_PT,
    NATIVE_WINDOW_CHROME, REMOTE_TOP_BAR_HEIGHT_PT,
};

// =============================================================================
// Label Helpers
// =============================================================================

pub fn preset_short_label(p: QualityPreset) -> &'static str {
    match p {
        QualityPreset::CodingSharp => "清晰文字",
        QualityPreset::Smooth => "流畅画面",
        QualityPreset::BandwidthSaver => "省流量",
    }
}

pub fn preset_label(p: QualityPreset) -> &'static str {
    match p {
        QualityPreset::CodingSharp => "清晰文字（适合代码与办公）",
        QualityPreset::Smooth => "流畅画面（低延迟优先）",
        QualityPreset::BandwidthSaver => "省流量（弱网环境优先）",
    }
}

pub fn modifier_label(m: ModifierMapMode) -> &'static str {
    match m {
        ModifierMapMode::OfficeProductivity => "自动互换 Ctrl 与 Cmd（跨系统推荐）",
        ModifierMapMode::Native => "保持原键位不变",
    }
}

pub fn path_label(p: PathMode) -> &'static str {
    match p {
        PathMode::DirectP2p => "直连",
        PathMode::RelayFallback => "中继",
    }
}

pub fn delivery_label(d: VideoDeliveryMode) -> &'static str {
    match d {
        VideoDeliveryMode::P2pDatagramFec => "FEC",
        VideoDeliveryMode::RelayCancellableStream => "MoQ",
    }
}

fn format_duration_hms(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn format_bitrate_human(kbps: f32) -> String {
    if kbps >= 1000.0 {
        format!("{:.2} Mbps", kbps / 1000.0)
    } else if kbps >= 10.0 {
        format!("{kbps:.1} Kbps")
    } else {
        format!("{kbps:.0} Kbps")
    }
}

fn format_resolution_tag(w: u32, h: u32) -> String {
    if h >= 2100 {
        "2160P".to_string()
    } else if (1400..=1650).contains(&h) {
        "1440P".to_string()
    } else if (1050..=1220).contains(&h) {
        "1080P".to_string()
    } else if (700..=820).contains(&h) {
        "720P".to_string()
    } else if w > 0 && h > 0 {
        format!("{w}×{h}")
    } else {
        "—".to_string()
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn paint_window_frame_border(ctx: &egui::Context, pal: &AetherPalette, show: bool) {
    if NATIVE_WINDOW_CHROME || !show {
        return;
    }
    let rect = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("aether_frameless_border"),
    ));
    painter.rect_stroke(
        rect.shrink(0.5),
        CornerRadius::same(8),
        Stroke::new(1.0, pal.border_strong),
        StrokeKind::Inside,
    );
}

#[derive(Clone, Copy)]
enum WinCtrlKind {
    Minimize,
    MaximizeRestore(bool),
    Close,
}

fn paint_win_ctrl_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    kind: WinCtrlKind,
    tooltip: &str,
    height: f32,
) -> egui::Response {
    let size = Vec2::new(38.0, height);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    let is_close = matches!(kind, WinCtrlKind::Close);
    if hovered {
        let fill = if is_close {
            Color32::from_rgb(220, 38, 38)
        } else if pal.is_dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 22)
        } else {
            Color32::from_rgba_unmultiplied(15, 23, 42, 16)
        };
        let btn_cr = if is_close {
            CornerRadius {
                ne: 8,
                ..CornerRadius::ZERO
            }
        } else {
            CornerRadius::ZERO
        };
        ui.painter().rect_filled(rect, btn_cr, fill);
    }
    let fg = if hovered && is_close {
        Color32::WHITE
    } else {
        pal.text_secondary
    };
    let ico_rect = Rect::from_center_size(rect.center(), Vec2::splat(13.0));
    match kind {
        WinCtrlKind::Minimize => paint_icon(ui.painter(), ico_rect, Icon::MinimizeWin, fg),
        WinCtrlKind::MaximizeRestore(is_max) => paint_icon(
            ui.painter(),
            ico_rect,
            if is_max {
                Icon::RestoreWin
            } else {
                Icon::MaximizeWin
            },
            fg,
        ),
        WinCtrlKind::Close => paint_icon(ui.painter(), ico_rect, Icon::Close, fg),
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, tooltip));
    resp.on_hover_text(tooltip)
}

fn paint_monitor_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    paint_icon(painter, rect, Icon::Monitor, color);
}

fn paint_shield_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    paint_icon(painter, rect, Icon::Shield, color);
}

fn paint_signal_bars(
    painter: &egui::Painter,
    rect: Rect,
    bars_lit: u8,
    active_col: Color32,
    dim_col: Color32,
) {
    let bar_w = 2.4;
    let gap = 1.6;
    let total_w = bar_w * 4.0 + gap * 3.0;
    let x0 = rect.center().x - total_w * 0.5;
    let bottom = rect.bottom() - 2.0;
    let heights = [4.0, 6.5, 9.0, 11.5];
    for (i, h) in heights.iter().enumerate() {
        let col = if (i as u8) < bars_lit {
            active_col
        } else {
            dim_col
        };
        let r = Rect::from_min_max(
            Pos2::new(x0 + (i as f32) * (bar_w + gap), bottom - *h),
            Pos2::new(x0 + (i as f32) * (bar_w + gap) + bar_w, bottom),
        );
        painter.rect_filled(r, CornerRadius::same(1), col);
    }
}

fn paint_speaker_icon(painter: &egui::Painter, rect: Rect, enabled: bool, color: Color32) {
    paint_icon(
        painter,
        rect,
        if enabled {
            Icon::Volume
        } else {
            Icon::VolumeOff
        },
        color,
    );
}

fn paint_sliders_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    paint_icon(painter, rect, Icon::Sliders, color);
}

fn paint_fullscreen_icon(painter: &egui::Painter, rect: Rect, _is_fs: bool, color: Color32) {
    paint_icon(painter, rect, Icon::Maximize, color);
}

fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

// =============================================================================
// Reusable Minimalist Primitives (Theme-Aware)
// =============================================================================

fn compact_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.len() <= 12 {
        trimmed.to_string()
    } else {
        format!("{}…{}", &trimmed[..6], &trimmed[trimmed.len() - 4..])
    }
}

fn mac_dashboard_bounds(stage: Rect) -> (Rect, Rect) {
    let width = (stage.width() - 40.0).clamp(0.0, 1080.0);
    let left = stage.center().x - width * 0.5;
    let top = stage.top() + 16.0;
    let bottom = (stage.bottom() - 16.0).max(top);
    let dock_right = left + 56.0_f32.min(width);
    let content_left = left + 72.0_f32.min(width);
    (
        Rect::from_min_max(Pos2::new(left, top), Pos2::new(dock_right, bottom)),
        Rect::from_min_max(
            Pos2::new(content_left, top),
            Pos2::new(left + width, bottom),
        ),
    )
}

const MAC_DEVICE_CARD_MAX_WIDTH: f32 = 416.0;
const MAC_DEVICE_CARD_GAP: f32 = 12.0;
const MAC_DEVICE_GRID_MAX_WIDTH: f32 = MAC_DEVICE_CARD_MAX_WIDTH * 2.0 + MAC_DEVICE_CARD_GAP;

fn mac_device_grid(width: f32, count: usize) -> (usize, f32) {
    if count > 1 && width >= 652.0 {
        (2, width.min(MAC_DEVICE_GRID_MAX_WIDTH))
    } else {
        (1, width.min(MAC_DEVICE_CARD_MAX_WIDTH))
    }
}

fn truncated_label(ui: &mut egui::Ui, text: RichText, full_text: &str, width: f32) {
    ui.scope(|ui| {
        ui.set_max_width(width.max(0.0));
        ui.add(egui::Label::new(text).truncate())
            .on_hover_text(full_text);
    });
}

fn paint_keyboard_focus(
    ui: &egui::Ui,
    response: &egui::Response,
    rect: Rect,
    radius: u8,
    pal: &AetherPalette,
) {
    if NATIVE_WINDOW_CHROME && response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(radius.saturating_add(2)),
            Stroke::new(1.5, pal.primary),
            StrokeKind::Outside,
        );
    }
}

pub(crate) fn page_heading(ui: &mut egui::Ui, pal: &AetherPalette, title: &str, detail: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(semibold_text(title, 20.0, pal.text));
        ui.label(regular_text(detail, 11.5, pal.text_muted));
    });
}

pub(crate) fn card_frame(pal: &AetherPalette) -> Frame {
    let mut f = Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(14));
    if !NATIVE_WINDOW_CHROME && !pal.is_dark {
        f = f.shadow(egui::Shadow {
            offset: [0, 3],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(15, 23, 42, 16),
        });
    }
    f
}

pub(crate) fn hero_card_frame(pal: &AetherPalette) -> Frame {
    let mut f = Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0, pal.border_strong))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(18));
    if !NATIVE_WINDOW_CHROME && !pal.is_dark {
        f = f.shadow(egui::Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(15, 23, 42, 20),
        });
    }
    f
}

pub(crate) fn sub_card_frame(pal: &AetherPalette) -> Frame {
    Frame::new()
        .fill(pal.bg_elevated)
        .stroke(Stroke::new(1.0, pal.divider))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 9))
}

pub(crate) fn pill(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(11.0, egui::FontFamily::Name(FONT_FAMILY_MEDIUM.into())),
        fg,
    );
    let size = Vec2::new((galley.size().x + 16.0).ceil(), 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
        let text_pos = Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
}

fn icon_pill(ui: &mut egui::Ui, ico: Icon, text: &str, bg: Color32, fg: Color32) {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(11.0, egui::FontFamily::Name(FONT_FAMILY_MEDIUM.into())),
        fg,
    );
    let size = Vec2::new((galley.size().x + 32.0).ceil(), 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
        let ico_r = Rect::from_center_size(
            Pos2::new(rect.left() + 13.0, rect.center().y),
            Vec2::splat(12.0),
        );
        paint_icon(ui.painter(), ico_r, ico, fg);
        let text_pos = Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, fg);
    }
}

pub(crate) fn status_dot(ui: &mut egui::Ui, color: Color32, glow: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
    if glow {
        let halo = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 48);
        ui.painter().circle_filled(rect.center(), 5.5, halo);
    }
    ui.painter().circle_filled(rect.center(), 3.6, color);
}

fn primary_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    label: &str,
    min_size: Vec2,
) -> egui::Response {
    let font_sz = if min_size.y >= 34.0 { 13.0 } else { 12.0 };
    let radius = if min_size.y >= 34.0 { 9 } else { 7 };
    let response = ui.add(
        egui::Button::new(semibold_text(label, font_sz, pal.primary_button_text()))
            .fill(pal.primary)
            .stroke(Stroke::new(1.0, pal.primary))
            .corner_radius(CornerRadius::same(radius))
            .min_size(min_size),
    );
    paint_keyboard_focus(ui, &response, response.rect, radius, pal);
    response
}

pub(crate) fn primary_icon_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    ico: Icon,
    label: &str,
    height: f32,
) -> egui::Response {
    let font_sz = if height >= 34.0 { 13.0 } else { 12.0 };
    let ico_sz = if height >= 34.0 { 15.0 } else { 13.5 };
    let pad_x = if height >= 34.0 { 14.0 } else { 10.0 };
    let radius = if height >= 34.0 { 9 } else { 7 };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::new(
            font_sz,
            egui::FontFamily::Name(crate::fonts::FONT_FAMILY_SEMIBOLD.into()),
        ),
        pal.primary_button_text(),
    );
    let w = (pad_x * 2.0 + ico_sz + 6.0 + galley.size().x).ceil();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, label));
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() {
            Color32::from_rgb(
                pal.primary.r().saturating_add(16),
                pal.primary.g().saturating_add(16),
                pal.primary.b().saturating_add(12),
            )
        } else {
            pal.primary
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius), fill);
        let ico_r = Rect::from_center_size(
            Pos2::new(rect.left() + pad_x + ico_sz * 0.5, rect.center().y),
            Vec2::splat(ico_sz),
        );
        paint_icon(ui.painter(), ico_r, ico, pal.primary_button_text());
        let text_pos = Pos2::new(
            rect.left() + pad_x + ico_sz + 6.0,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter()
            .galley(text_pos, galley, pal.primary_button_text());
    }
    paint_keyboard_focus(ui, &resp, rect, radius, pal);
    resp
}

pub(crate) fn secondary_icon_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    ico: Icon,
    label: &str,
    height: f32,
) -> egui::Response {
    let font_sz = if height >= 34.0 { 13.0 } else { 12.0 };
    let ico_sz = if height >= 34.0 { 15.0 } else { 14.0 };
    let pad_x = if height >= 34.0 { 13.0 } else { 10.0 };
    let radius = if height >= 34.0 { 9 } else { 7 };
    let icon_only = label.is_empty();
    let galley = if icon_only {
        None
    } else {
        Some(ui.painter().layout_no_wrap(
            label.to_string(),
            egui::FontId::new(font_sz, egui::FontFamily::Name(FONT_FAMILY_MEDIUM.into())),
            pal.text,
        ))
    };
    let w = if let Some(g) = &galley {
        (pad_x * 2.0 + ico_sz + 6.0 + g.size().x).ceil()
    } else {
        height
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, label));
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() {
            pal.hud_hover
        } else {
            pal.bg_elevated
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(radius),
            Stroke::new(
                1.0,
                if resp.hovered() {
                    pal.border_strong
                } else {
                    pal.border
                },
            ),
            StrokeKind::Inside,
        );
        if let Some(g) = galley {
            let ico_r = Rect::from_center_size(
                Pos2::new(rect.left() + pad_x + ico_sz * 0.5, rect.center().y),
                Vec2::splat(ico_sz),
            );
            paint_icon(ui.painter(), ico_r, ico, pal.text_secondary);
            let text_pos = Pos2::new(
                rect.left() + pad_x + ico_sz + 6.0,
                rect.center().y - g.size().y * 0.5,
            );
            ui.painter().galley(text_pos, g, pal.text);
        } else {
            let ico_r = Rect::from_center_size(rect.center(), Vec2::splat(ico_sz));
            paint_icon(ui.painter(), ico_r, ico, pal.text_secondary);
        }
    }
    paint_keyboard_focus(ui, &resp, rect, radius, pal);
    resp
}

fn primary_btn_enabled(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    enabled: bool,
    label: &str,
    min_size: Vec2,
) -> egui::Response {
    if enabled {
        primary_btn(ui, pal, label, min_size)
    } else {
        ui.add_enabled(
            false,
            egui::Button::new(medium_text(label, 12.0, pal.text_secondary))
                .fill(pal.bg_elevated)
                .stroke(Stroke::new(1.0, pal.border_strong))
                .corner_radius(CornerRadius::same(8))
                .min_size(min_size),
        )
    }
}

pub(crate) fn secondary_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    label: &str,
    min_size: Vec2,
) -> egui::Response {
    let font_sz = if min_size.y >= 34.0 { 13.0 } else { 12.0 };
    let radius = if min_size.y >= 34.0 { 9 } else { 7 };
    let response = ui.add(
        egui::Button::new(medium_text(label, font_sz, pal.text))
            .fill(pal.bg_elevated)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(radius))
            .min_size(min_size),
    );
    paint_keyboard_focus(ui, &response, response.rect, radius, pal);
    response
}

pub(crate) fn danger_soft_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    label: &str,
    min_size: Vec2,
) -> egui::Response {
    let response = ui.add(
        egui::Button::new(medium_text(label, 12.0, pal.red_fg))
            .fill(pal.red_soft)
            .stroke(Stroke::new(1.0, pal.red_border))
            .corner_radius(CornerRadius::same(8))
            .min_size(min_size),
    );
    paint_keyboard_focus(ui, &response, response.rect, 8, pal);
    response
}

fn ghost_btn(ui: &mut egui::Ui, pal: &AetherPalette, label: &str) -> egui::Response {
    let response = ui.add(
        egui::Button::new(medium_text(label, 12.0, pal.text_secondary))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(7)),
    );
    paint_keyboard_focus(ui, &response, response.rect, 7, pal);
    response
}

/// Crisp iOS / macOS style pill toggle switch with full AccessKit `Role::Switch` AXTree semantics.
pub(crate) fn toggle_switch(
    ui: &mut egui::Ui,
    label: &str,
    on: &mut bool,
    pal: &AetherPalette,
) -> egui::Response {
    let desired = Vec2::new(34.0, 19.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::accesskit::Role::Switch, ui.is_enabled(), *on, label)
    });
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
        let bg = if *on { pal.primary } else { pal.switch_off };
        let radius = rect.height() * 0.5;
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius as u8), bg);
        let knob_r = radius - 2.2;
        let cx = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        ui.painter()
            .circle_filled(Pos2::new(cx, rect.center().y), knob_r, Color32::WHITE);
    }
    paint_keyboard_focus(ui, &resp, rect, 10, pal);
    resp
}

/// Clean key-value settings row with title, optional subtitle, and right-aligned toggle switch.
fn setting_toggle_row(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    title: &str,
    desc: Option<&str>,
    val: &mut bool,
    with_divider: bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let text_width = ui.available_width() - 34.0 - ui.spacing().item_spacing.x;
        ui.vertical(|ui| {
            if NATIVE_WINDOW_CHROME {
                ui.set_max_width(text_width.max(0.0));
                ui.spacing_mut().item_spacing.y = 2.0;
            }
            if NATIVE_WINDOW_CHROME {
                ui.label(medium_text(title, 13.0, pal.text));
            } else {
                ui.label(RichText::new(title).size(12.5).color(pal.text));
            }
            if let Some(d) = desc {
                ui.label(RichText::new(d).size(11.0).color(pal.text_muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toggle_switch(ui, title, val, pal).changed() {
                changed = true;
            }
        });
    });
    if with_divider {
        subtle_divider(ui, pal);
    }
    changed
}

pub(crate) fn subtle_divider(ui: &mut egui::Ui, pal: &AetherPalette) {
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, pal.divider);
    ui.add_space(6.0);
}

/// Segmented tab control matching the prototype (`bg_input` tray + elevated active pill).
/// Always renders items visually left-to-right and tightly shrunk, even inside right-aligned rows.
fn segmented_tabs<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    current: &mut T,
    items: &[(T, &str)],
) -> bool {
    let mut changed = false;
    let is_rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
    Frame::new()
        .fill(pal.bg_input)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            let mut render_item = |ui: &mut egui::Ui, val: T, lbl: &str| {
                let selected = *current == val;
                let fill = if selected {
                    if pal.is_dark {
                        pal.bg_elevated
                    } else {
                        pal.bg_card
                    }
                } else {
                    Color32::TRANSPARENT
                };
                let stroke = if selected && !pal.is_dark {
                    Stroke::new(1.0, pal.border)
                } else {
                    Stroke::NONE
                };
                let fg = if selected {
                    pal.text
                } else {
                    pal.text_secondary
                };
                let text = if selected {
                    if NATIVE_WINDOW_CHROME {
                        medium_text(lbl, 12.0, fg)
                    } else {
                        RichText::new(lbl).size(12.0).strong().color(fg)
                    }
                } else {
                    regular_text(lbl, 12.0, fg)
                };
                let tab_resp = ui.add(
                    egui::Button::new(text)
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 24.0)),
                );
                tab_resp.widget_info(|| {
                    egui::WidgetInfo::selected(egui::accesskit::Role::Tab, true, selected, lbl)
                });
                paint_keyboard_focus(ui, &tab_resp, tab_resp.rect, 6, pal);
                if tab_resp.clicked() && *current != val {
                    *current = val;
                    changed = true;
                    ui.ctx().request_repaint();
                }
            };
            if is_rtl {
                ui.spacing_mut().item_spacing.x = 2.0;
                for &(val, lbl) in items.iter().rev() {
                    render_item(ui, val, lbl);
                }
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for &(val, lbl) in items {
                        render_item(ui, val, lbl);
                    }
                });
            }
        });
    changed
}

fn summarize_peer_perms(p: &PeerPermissions) -> String {
    if !p.input_control && !p.file_transfer && !p.remote_terminal && !p.port_forward {
        return "仅观看画面（只读）".to_string();
    }
    let mut parts = Vec::new();
    if p.input_control {
        parts.push("键鼠");
    }
    if p.clipboard {
        parts.push("剪贴板");
    }
    if p.audio {
        parts.push("音频");
    }
    if p.file_transfer {
        parts.push("文件");
    }
    if p.port_forward {
        parts.push("端口");
    }
    if p.remote_terminal {
        parts.push("终端");
    }
    if p.privacy_screen {
        parts.push("防窥");
    }
    if p.power_control {
        parts.push("电源");
    }
    if p.agent_hub {
        parts.push("Agent");
    }
    if parts.is_empty() {
        "基础查看".to_string()
    } else {
        parts.join(" · ")
    }
}

/// Paints a silky zero-banding vertex-colored radial gradient mesh behind the Spatial Bento stage.
fn paint_radial_glow(painter: &egui::Painter, center: Pos2, radius: f32, base: Color32) {
    let [r, g, b, a] = base.to_srgba_unmultiplied();
    if a == 0 || radius <= 1.0 {
        return;
    }
    const SEGMENTS: usize = 40;
    let center_col = Color32::from_rgba_unmultiplied(r, g, b, (a as f32 * 0.85) as u8);
    let edge_col = Color32::from_rgba_unmultiplied(r, g, b, 0);
    let mut mesh = egui::Mesh::default();
    mesh.vertices.push(egui::epaint::Vertex {
        pos: center,
        uv: egui::epaint::WHITE_UV,
        color: center_col,
    });
    for i in 0..=SEGMENTS {
        let angle = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        let pos = Pos2::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: edge_col,
        });
    }
    for i in 1..=SEGMENTS {
        mesh.indices.push(0);
        mesh.indices.push(i as u32);
        mesh.indices.push((i + 1) as u32);
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn format_last_connected(ts: Option<u64>) -> String {
    let Some(secs) = ts else {
        return "尚未连接".to_string();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(secs);
    let diff = now.saturating_sub(secs);
    if diff < 60 {
        "刚刚连接".to_string()
    } else if diff < 3600 {
        format!("{} 分钟前连接", diff / 60)
    } else if diff < 86400 {
        format!("{} 小时前连接", diff / 3600)
    } else {
        format!("{} 天前连接", diff / 86400)
    }
}

// =============================================================================
// Main Shell & Sidebar
// =============================================================================

impl AetherDeskApp {
    pub(crate) fn build_main_shell_ui(&mut self, ui: &mut egui::Ui, actions: &mut UiActions) {
        let ctx = ui.ctx().clone();
        let pal = self.palette;

        // Global Cmd/Ctrl+K quick device launcher
        let dashboard_dialog_open = self.show_add_device_drawer
            || self.show_add_peer_drawer
            || self.show_share_qr_modal
            || self.pending_power_confirm.is_some();
        if (!NATIVE_WINDOW_CHROME || !dashboard_dialog_open)
            && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::K))
        {
            self.show_quick_palette = !self.show_quick_palette;
            self.quick_palette_query.clear();
        }

        if NATIVE_WINDOW_CHROME {
            egui::Panel::top("aether_macos_toolbar")
                .resizable(false)
                .exact_size(44.0)
                .frame(Frame::new().fill(pal.bg_chrome))
                .show(ui, |ui| {
                    let stage = ui.max_rect();
                    let (dock, content) = mac_dashboard_bounds(stage);
                    let toolbar = Rect::from_min_max(
                        Pos2::new(dock.center().x - 11.0, stage.top()),
                        Pos2::new(content.right(), stage.bottom()),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(toolbar)
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            ui.set_height(toolbar.height());
                            let (logo, _) =
                                ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                            paint_brand_logo(ui.painter(), logo);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                self.build_dashboard_toolbar_actions(ui, &pal, actions);
                            });
                        },
                    );
                    ui.painter().hline(
                        stage.x_range(),
                        stage.bottom() - 0.5,
                        Stroke::new(1.0, pal.divider),
                    );
                });
        } else {
            // Unified 36px Spatial Bento Glass frameless window top chrome bar (`design/DESIGN.md`)
            egui::Panel::top("aether_dashboard_chrome")
                .resizable(false)
                .exact_size(DASHBOARD_CHROME_HEIGHT_PT)
                .frame(
                    Frame::new()
                        .fill(pal.bg_chrome)
                        .stroke(Stroke::new(1.0, pal.border))
                        .inner_margin(Margin {
                            left: 12,
                            right: 0,
                            top: 0,
                            bottom: 0,
                        }),
                )
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        // Official AetherDesk Brand Logo + App title + XS version pill
                        let (logo_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                        paint_brand_logo(ui.painter(), logo_rect);
                        ui.label(semibold_text("AetherDesk", 13.0, pal.text));
                        pill(
                            ui,
                            &format!("v{APP_VERSION}"),
                            pal.bg_elevated,
                            pal.text_muted,
                        );

                        // Right cluster: live host pill + quick theme icon toggle + Lucide window controls
                        let right_cluster_w = 296.0;
                        let drag_w = (ui.available_width() - right_cluster_w).max(24.0);
                        let (_, drag_resp) = ui.allocate_exact_size(
                            Vec2::new(drag_w, DASHBOARD_CHROME_HEIGHT_PT),
                            Sense::click_and_drag(),
                        );
                        if drag_resp.double_clicked() {
                            actions.window_toggle_maximize = true;
                        } else if drag_resp.drag_started() {
                            actions.window_drag = true;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            if paint_win_ctrl_btn(
                                ui,
                                &pal,
                                WinCtrlKind::Close,
                                if self.config.minimize_to_tray_on_close {
                                    "最小化到系统托盘"
                                } else {
                                    "退出 AetherDesk"
                                },
                                DASHBOARD_CHROME_HEIGHT_PT,
                            )
                            .clicked()
                            {
                                actions.window_close = true;
                            }
                            if paint_win_ctrl_btn(
                                ui,
                                &pal,
                                WinCtrlKind::MaximizeRestore(self.is_maximized),
                                if self.is_maximized {
                                    "还原窗口"
                                } else {
                                    "最大化"
                                },
                                DASHBOARD_CHROME_HEIGHT_PT,
                            )
                            .clicked()
                            {
                                actions.window_toggle_maximize = true;
                            }
                            if paint_win_ctrl_btn(
                                ui,
                                &pal,
                                WinCtrlKind::Minimize,
                                "最小化",
                                DASHBOARD_CHROME_HEIGHT_PT,
                            )
                            .clicked()
                            {
                                actions.window_minimize = true;
                            }

                            ui.add_space(6.0);
                            self.build_dashboard_toolbar_actions(ui, &pal, actions);
                        });
                    });
                });
        }

        // Spatial Bento Stage: unified canvas with silky ambient radial glow, floating left pill dock, and main Bento content
        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal.bg_canvas).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                let stage_rect = ui.max_rect();
                paint_radial_glow(
                    ui.painter(),
                    Pos2::new(
                        stage_rect.left() + stage_rect.width() * 0.14,
                        stage_rect.top() + stage_rect.height() * 0.16,
                    ),
                    stage_rect.width().max(stage_rect.height()) * 0.38,
                    pal.ambient_glow_a,
                );
                paint_radial_glow(
                    ui.painter(),
                    Pos2::new(
                        stage_rect.right() - stage_rect.width() * 0.12,
                        stage_rect.bottom() - stage_rect.height() * 0.14,
                    ),
                    stage_rect.width().max(stage_rect.height()) * 0.40,
                    pal.ambient_glow_b,
                );

                let (dock_rect, content_rect) = if NATIVE_WINDOW_CHROME {
                    mac_dashboard_bounds(stage_rect)
                } else {
                    let dock_gutter_w = 78.0_f32;
                    let dock_rect = Rect::from_min_max(
                        Pos2::new(stage_rect.left() + 14.0, stage_rect.top() + 16.0),
                        Pos2::new(
                            (stage_rect.left() + dock_gutter_w - 8.0).min(stage_rect.right()),
                            (stage_rect.bottom() - 16.0).max(stage_rect.top() + 16.0),
                        ),
                    );
                    let content_rect = Rect::from_min_max(
                        Pos2::new(
                            (stage_rect.left() + dock_gutter_w + 6.0).min(stage_rect.right()),
                            stage_rect.top() + 18.0,
                        ),
                        Pos2::new(
                            (stage_rect.right() - 22.0)
                                .max(stage_rect.left() + dock_gutter_w + 6.0),
                            (stage_rect.bottom() - 18.0).max(stage_rect.top() + 18.0),
                        ),
                    );
                    (dock_rect, content_rect)
                };

                // E-Gene: Floating Glass Pill Dock on the left
                ui.scope_builder(egui::UiBuilder::new().max_rect(dock_rect), |ui| {
                    ui.set_clip_rect(stage_rect);
                    self.build_sidebar_ui(ui, &pal, actions);
                });

                // A+E Spatial Bento Central Stage (clean scroll area, zero layout-shifting banners)
                ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt((
                            "aether_main_scroll",
                            NATIVE_WINDOW_CHROME.then_some((
                                self.active_tab as u8,
                                self.selected_device_id.as_deref(),
                            )),
                        ))
                        .auto_shrink([false, false])
                        .show(ui, |ui| match self.active_tab {
                            NavTab::Devices => self.build_devices_tab(ui, &pal, actions),
                            NavTab::Host => self.build_host_tab(ui, &pal, actions),
                            NavTab::Workspace => self.build_workspace_tab(ui, &pal, actions),
                            NavTab::AgentHub => self.build_agent_hub_tab(ui, &pal, actions),
                            NavTab::Settings => self.build_settings_tab(ui, &pal, actions),
                        });
                });
            });

        if self.show_quick_palette {
            self.build_quick_palette_modal(&ctx, &pal, actions);
        } else if NATIVE_WINDOW_CHROME {
            ctx.data_mut(|data| data.remove::<bool>(egui::Id::unique("quick_palette_open")));
        }
        if self.show_add_device_drawer {
            self.build_add_device_modal(&ctx, &pal, actions);
        }
        if self.show_add_peer_drawer {
            self.build_add_peer_modal(&ctx, &pal, actions);
        }
        if self.show_share_qr_modal {
            self.build_share_qr_modal(&ctx, &pal, actions);
        }
        if self.show_add_agent_modal {
            self.build_add_agent_modal(&ctx, &pal, actions);
        }
        if self.pending_power_confirm.is_some() {
            self.build_confirm_power_modal(&ctx, &pal, actions);
        }

        // Non-blocking floating Toast overlay (never shifts page layout!)
        self.build_toast_overlay(&ctx, &pal, false);

        paint_window_frame_border(&ctx, &pal, !self.is_fullscreen && !self.is_maximized);
    }

    fn build_dashboard_toolbar_actions(
        &self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let cur_theme = ThemePreference::from_str_key(&self.config.theme_mode);
        let next_theme = match cur_theme {
            ThemePreference::System => ThemePreference::Dark,
            ThemePreference::Dark => ThemePreference::Light,
            ThemePreference::Light => ThemePreference::System,
        };
        let theme_ico = if pal.is_dark { Icon::Sun } else { Icon::Moon };
        if secondary_icon_btn(
            ui,
            pal,
            theme_ico,
            cur_theme.label_zh(),
            if NATIVE_WINDOW_CHROME { 28.0 } else { 24.0 },
        )
        .on_hover_text("切换深色 / 浅色 / 跟随系统主题")
        .clicked()
        {
            actions.set_theme_mode = Some(next_theme);
        }

        ui.add_space(6.0);
        let (status_bg, status_fg, status_txt) = match &self.host_status {
            HostStatus::Stopped => (pal.bg_elevated, pal.text_muted, "未开启被控"),
            HostStatus::Starting => (pal.amber_soft, pal.amber, "开启中…"),
            HostStatus::Listening {
                relay_online: true, ..
            } => (pal.green_soft, pal.green, "可被远程连接"),
            HostStatus::Listening {
                relay_online: false,
                ..
            } => (pal.amber_soft, pal.amber, "仅局域网可连"),
            HostStatus::Connected { .. } => {
                (pal.primary_soft, pal.primary_fg_on_soft, "正在被控制")
            }
            HostStatus::Error(_) => (pal.red_soft, pal.red_fg, "被控异常"),
        };
        icon_pill(ui, Icon::Radio, status_txt, status_bg, status_fg);
    }

    /// Floating Toast notification stack rendered on `Order::Foreground` (zero layout shift).
    pub(crate) fn build_toast_overlay(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        is_remote: bool,
    ) {
        let now = Instant::now();
        self.toast_queue.retain(|t| now < t.expires_at);
        if self.toast_queue.is_empty() {
            return;
        }
        let (anchor, offset) = if is_remote {
            (Align2::CENTER_TOP, Vec2::new(0.0, 48.0))
        } else {
            (Align2::RIGHT_BOTTOM, Vec2::new(-20.0, -20.0))
        };
        let mut dismiss_id: Option<u64> = None;
        let toasts = self.toast_queue.clone();
        egui::Area::new(egui::Id::unique("aether_floating_toast_stack"))
            .order(egui::Order::Foreground)
            .anchor(anchor, offset)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    for item in &toasts {
                        let remaining =
                            item.expires_at.saturating_duration_since(now).as_secs_f32();
                        let alpha_scale = (remaining / 0.35).clamp(0.0, 1.0);
                        let mul_alpha = |c: Color32| -> Color32 {
                            let [r, g, b, a] = c.to_srgba_unmultiplied();
                            Color32::from_rgba_unmultiplied(
                                r,
                                g,
                                b,
                                ((a as f32) * alpha_scale) as u8,
                            )
                        };
                        let bg = mul_alpha(if pal.is_dark {
                            Color32::from_rgba_unmultiplied(19, 26, 40, 245)
                        } else {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 250)
                        });
                        let border = mul_alpha(if item.is_error {
                            pal.red_border
                        } else {
                            pal.border_strong
                        });
                        let accent = mul_alpha(if item.is_error { pal.red } else { pal.green });
                        let fg = mul_alpha(pal.text);
                        let muted = mul_alpha(pal.text_muted);

                        Frame::new()
                            .fill(bg)
                            .stroke(Stroke::new(1.0, border))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(12, 9))
                            .shadow(egui::Shadow {
                                offset: [0, 8],
                                blur: 24,
                                spread: 0,
                                color: Color32::from_rgba_unmultiplied(
                                    0,
                                    0,
                                    0,
                                    ((if pal.is_dark { 120.0 } else { 32.0 }) * alpha_scale) as u8,
                                ),
                            })
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (ico_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                    paint_icon(
                                        ui.painter(),
                                        ico_r,
                                        if item.is_error {
                                            Icon::WarningCircle
                                        } else {
                                            Icon::CheckCircle
                                        },
                                        accent,
                                    );
                                    ui.add(
                                        egui::Label::new(medium_text(&item.message, 12.0, fg))
                                            .wrap(),
                                    );
                                    let (close_r, close_resp) =
                                        ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                                    paint_icon(
                                        ui.painter(),
                                        Rect::from_center_size(close_r.center(), Vec2::splat(12.0)),
                                        Icon::Close,
                                        if close_resp.hovered() { fg } else { muted },
                                    );
                                    if close_resp.on_hover_text("关闭提示").clicked() {
                                        dismiss_id = Some(item.id);
                                    }
                                });
                            });
                    }
                });
            });
        if let Some(id) = dismiss_id {
            self.toast_queue.retain(|t| t.id != id);
        }
        if !self.toast_queue.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
    }

    /// E-Gene Floating Glass Pill Dock: 52px rounded glass capsule with concentric 36px circle active indicator.
    fn build_sidebar_ui(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let has_update = self
            .update_info
            .as_ref()
            .is_some_and(|info| info.update_available);
        let dock_h = 282.0 + if has_update { 44.0 } else { 0.0 };
        let top_pad = ((ui.available_height() - dock_h) * 0.42).max(8.0);
        if !NATIVE_WINDOW_CHROME {
            ui.add_space(top_pad);
        }

        ui.vertical_centered(|ui| {
            // Exact concentric geometry: 36px circle (r=18) + 8px uniform inner margin => 52px pill (r=26)
            let dock_frame = Frame::new()
                .fill(pal.bg_dock)
                .stroke(Stroke::new(
                    1.0,
                    if NATIVE_WINDOW_CHROME {
                        pal.border
                    } else {
                        pal.border_strong
                    },
                ))
                .corner_radius(CornerRadius::same(26))
                .inner_margin(Margin::same(8))
                .shadow(egui::Shadow {
                    offset: [0, 10],
                    blur: if NATIVE_WINDOW_CHROME { 12 } else { 28 },
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(
                        0,
                        0,
                        0,
                        if pal.is_dark { 105 } else { 24 },
                    ),
                });

            dock_frame.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;

                let nav_items = [
                    (NavTab::Devices, "设备", Icon::Grid),
                    (NavTab::Host, "本机被控", Icon::Radio),
                    (NavTab::Workspace, "终端与文件", Icon::Terminal),
                    (NavTab::AgentHub, "Agent 桥接", Icon::Sparkles),
                    (NavTab::Settings, "设置", Icon::Settings),
                ];

                for (tab, title, ico) in nav_items {
                    let selected = self.active_tab == tab;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::accesskit::Role::Tab,
                            true,
                            selected,
                            title,
                        )
                    });
                    if ui.is_rect_visible(rect) {
                        if selected {
                            ui.painter().circle_filled(rect.center(), 18.0, pal.primary);
                        } else if resp.hovered() {
                            ui.painter()
                                .circle_filled(rect.center(), 18.0, pal.hud_hover);
                        }
                        paint_keyboard_focus(ui, &resp, rect, 18, pal);
                        let ico_r = Rect::from_center_size(rect.center(), Vec2::splat(19.0));
                        paint_icon(
                            ui.painter(),
                            ico_r,
                            ico,
                            if selected {
                                pal.primary_button_text()
                            } else {
                                pal.text_muted
                            },
                        );
                    }
                    if resp.on_hover_text(title).clicked() {
                        self.active_tab = tab;
                        if tab == NavTab::Devices {
                            self.selected_device_id = None;
                        }
                        if tab == NavTab::Settings
                            && self.settings_sub_tab == SettingsSubTab::Diagnostics
                        {
                            self.refresh_local_audit_entries();
                        }
                        ui.ctx().request_repaint();
                    }
                }

                // Subtle hairline divider inside pill dock
                let (div_r, _) = ui.allocate_exact_size(Vec2::new(22.0, 6.0), Sense::hover());
                ui.painter().line_segment(
                    [
                        Pos2::new(div_r.left(), div_r.center().y),
                        Pos2::new(div_r.right(), div_r.center().y),
                    ],
                    Stroke::new(1.0, pal.divider),
                );

                // Quick Command Search (Ctrl+K / Cmd+K)
                let search_tip = if cfg!(target_os = "macos") {
                    "快捷搜索设备与命令 (Cmd+K)"
                } else {
                    "快捷搜索设备与命令 (Ctrl+K)"
                };
                let (s_rect, s_resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                s_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, search_tip)
                });
                if ui.is_rect_visible(s_rect) {
                    if s_resp.hovered() {
                        ui.painter()
                            .circle_filled(s_rect.center(), 18.0, pal.hud_hover);
                    }
                    paint_keyboard_focus(ui, &s_resp, s_rect, 18, pal);
                    let ico_r = Rect::from_center_size(s_rect.center(), Vec2::splat(18.0));
                    paint_icon(ui.painter(), ico_r, Icon::Search, pal.text_muted);
                }
                if s_resp.on_hover_text(search_tip).clicked() {
                    self.show_quick_palette = true;
                    self.quick_palette_query.clear();
                    ui.ctx().request_repaint();
                }

                // Optional Update Ready green sparkle button
                if let Some(info) = &self.update_info {
                    if info.update_available {
                        let tip = format!("点击安装新版 v{}", info.latest_version);
                        let (u_rect, u_resp) =
                            ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                        u_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &tip)
                        });
                        if ui.is_rect_visible(u_rect) {
                            paint_keyboard_focus(ui, &u_resp, u_rect, 18, pal);
                            ui.painter()
                                .circle_filled(u_rect.center(), 18.0, pal.green_soft);
                            let ico_r = Rect::from_center_size(u_rect.center(), Vec2::splat(17.0));
                            paint_icon(ui.painter(), ico_r, Icon::Sparkles, pal.green);
                        }
                        if u_resp.on_hover_text(tip).clicked() {
                            actions.install_update = true;
                        }
                    }
                }

                // Bottom live Host status beacon (36px concentric cell, click copies self EndpointId)
                let (dot_col, status_txt) = match &self.host_status {
                    HostStatus::Stopped => (pal.text_muted, "未开启被控"),
                    HostStatus::Starting => (pal.amber, "被控开启中…"),
                    HostStatus::Listening {
                        relay_online: true, ..
                    } => (pal.green, "可被远程连接"),
                    HostStatus::Listening {
                        relay_online: false,
                        ..
                    } => (pal.amber, "仅局域网可连"),
                    HostStatus::Connected { .. } => (pal.primary, "正在被远程控制"),
                    HostStatus::Error(_) => (pal.red, "被控异常"),
                };
                let (b_rect, b_resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
                if ui.is_rect_visible(b_rect) {
                    if b_resp.hovered() {
                        ui.painter()
                            .circle_filled(b_rect.center(), 18.0, pal.hud_hover);
                    }
                    let halo =
                        Color32::from_rgba_unmultiplied(dot_col.r(), dot_col.g(), dot_col.b(), 46);
                    ui.painter().circle_filled(b_rect.center(), 8.5, halo);
                    ui.painter().circle_filled(b_rect.center(), 4.2, dot_col);
                }
                let tip = format!(
                    "{status_txt}\n本机设备 ID: {}\n点击复制设备 ID",
                    compact_id(&self.local_endpoint_id)
                );
                b_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &tip)
                });
                paint_keyboard_focus(ui, &b_resp, b_rect, 18, pal);
                if b_resp.on_hover_text(tip).clicked() {
                    actions.copy_text =
                        Some((self.local_endpoint_id.clone(), "已复制本机设备 ID".into()));
                }
            });
        });
    }

    // =========================================================================
    // Tab 1: Devices (Connected + Online + History Overview -> Click Card to Control)
    // =========================================================================
    fn host_connection_summary(&self, host_id: &str) -> (bool, bool, usize, usize) {
        let viewer_active = self
            .viewer_last_target
            .as_ref()
            .is_some_and(|(id, _, _)| id.eq_ignore_ascii_case(host_id))
            && (self.viewer_handle.is_some() || self.viewer_session_info.is_some());
        let tunnel_active = self
            .tunnel_last_target
            .as_ref()
            .is_some_and(|(id, _, _)| id.eq_ignore_ascii_case(host_id))
            && (self.tunnel_handle.is_some() || self.tunnel_info.is_some());
        let open_terms = self
            .terminal_sessions
            .iter()
            .filter(|s| s.host_id.eq_ignore_ascii_case(host_id))
            .count();
        let active_fwds = if tunnel_active {
            self.tunnel_forwards.len()
        } else {
            0
        };
        (viewer_active, tunnel_active, open_terms, active_fwds)
    }

    fn build_devices_tab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        if let Some(sel_id) = self.selected_device_id.clone() {
            if self
                .config
                .saved_hosts
                .iter()
                .any(|h| h.id.eq_ignore_ascii_case(&sel_id))
            {
                self.build_device_detail_view(ui, pal, &sel_id, actions);
                return;
            } else {
                self.selected_device_id = None;
            }
        }

        let mut hosts = self.config.saved_hosts.clone();
        if NATIVE_WINDOW_CHROME {
            ui.set_max_width(ui.available_width().min(MAC_DEVICE_GRID_MAX_WIDTH));
        }
        // Sort: currently connected first -> online -> most recently connected -> name
        hosts.sort_by(|a, b| {
            let (va, ta, _, _) = self.host_connection_summary(&a.id);
            let (vb, tb, _, _) = self.host_connection_summary(&b.id);
            let ca = va || ta;
            let cb = vb || tb;
            let oa = self.host_online_status.get(&a.id).is_some_and(|s| s.online);
            let ob = self.host_online_status.get(&b.id).is_some_and(|s| s.online);
            cb.cmp(&ca)
                .then_with(|| ob.cmp(&oa))
                .then_with(|| {
                    b.last_connected_at
                        .unwrap_or(0)
                        .cmp(&a.last_connected_at.unwrap_or(0))
                })
                .then_with(|| a.label.cmp(&b.label))
        });

        let total = hosts.len();
        let connected_count = hosts
            .iter()
            .filter(|h| {
                let (v, t, _, _) = self.host_connection_summary(&h.id);
                v || t
            })
            .count();
        let online_count = hosts
            .iter()
            .filter(|h| {
                self.host_online_status
                    .get(&h.id)
                    .is_some_and(|st| st.online)
            })
            .count();
        let history_offline_count = hosts
            .iter()
            .filter(|h| {
                let (v, t, _, _) = self.host_connection_summary(&h.id);
                let on = self
                    .host_online_status
                    .get(&h.id)
                    .is_some_and(|st| st.online);
                !(v || t) && !on
            })
            .count();

        // Header Row
        ui.horizontal(|ui| {
            let summary = if NATIVE_WINDOW_CHROME {
                format!("共 {total} 台 · 连接中 {connected_count} 台 · 在线 {online_count} 台")
            } else {
                format!("连接中 {connected_count} 台 · 在线 {online_count} 台 · 共 {total} 台，点击卡片即可控制")
            };
            page_heading(ui, pal, "设备", &summary);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if primary_icon_btn(ui, pal, Icon::Plus, "添加设备", 34.0).clicked() {
                    self.connect_host_id.clear();
                    self.connect_host_label.clear();
                    self.connect_direct_addr.clear();
                    self.connect_mac_addr.clear();
                    self.show_add_device_drawer = true;
                }
                if secondary_icon_btn(ui, pal, Icon::QrCode, "本机二维码", 34.0).clicked() {
                    self.show_share_qr_modal = true;
                }
                if secondary_icon_btn(ui, pal, Icon::Refresh, "刷新状态", 34.0).clicked() {
                    actions.probe_saved_hosts = true;
                }
            });
        });

        ui.add_space(12.0);

        // Filter bar: 全部 / 当前连接中 / 在线可连 / 历史离线
        let lbl_all = format!("全部 ({total})");
        let lbl_conn = format!("连接中 ({connected_count})");
        let lbl_on = format!("在线 ({online_count})");
        let lbl_hist = format!("离线 ({history_offline_count})");
        ui.horizontal(|ui| {
            segmented_tabs(
                ui,
                pal,
                &mut self.device_filter,
                &[
                    (DeviceFilter::All, lbl_all.as_str()),
                    (DeviceFilter::Connected, lbl_conn.as_str()),
                    (DeviceFilter::Online, lbl_on.as_str()),
                    (DeviceFilter::History, lbl_hist.as_str()),
                ],
            );
        });

        ui.add_space(14.0);

        if hosts.is_empty() {
            hero_card_frame(pal).show(ui, |ui| {
                ui.set_min_size(Vec2::new(ui.available_width(), 220.0));
                ui.vertical_centered(|ui| {
                    ui.add_space(46.0);
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::Laptop, pal.primary);
                    ui.add_space(10.0);
                    ui.label(semibold_text("尚未添加任何远端设备", 15.0, pal.text));
                    ui.add_space(4.0);
                    ui.label(regular_text(
                        "点击右上角「添加设备」，粘贴 EndpointId 或配对短链即可保存并管理连接。",
                        12.0,
                        pal.text_muted,
                    ));
                    ui.add_space(14.0);
                    if primary_icon_btn(ui, pal, Icon::Plus, "添加第一台设备", 34.0).clicked()
                    {
                        self.show_add_device_drawer = true;
                    }
                });
            });
            return;
        }

        // Partition lists cleanly
        let active_hosts: Vec<_> = hosts
            .iter()
            .filter(|h| {
                let (v, t, _, _) = self.host_connection_summary(&h.id);
                v || t
            })
            .cloned()
            .collect();

        let other_hosts: Vec<_> = hosts
            .iter()
            .filter(|h| {
                let (v, t, _, _) = self.host_connection_summary(&h.id);
                let is_conn = v || t;
                let is_on = self
                    .host_online_status
                    .get(&h.id)
                    .is_some_and(|st| st.online);
                match self.device_filter {
                    DeviceFilter::All => !is_conn,
                    DeviceFilter::Connected => false,
                    DeviceFilter::Online => is_on,
                    DeviceFilter::History => !is_conn && !is_on,
                }
            })
            .cloned()
            .collect();

        let mut clicked_device: Option<String> = None;

        // Section 1: Currently Connected Devices (shown in All when non-empty, or always in Connected tab)
        if self.device_filter == DeviceFilter::Connected
            || (self.device_filter == DeviceFilter::All && !active_hosts.is_empty())
        {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                paint_icon(ui.painter(), ico_r, Icon::Wifi, pal.green);
                ui.label(semibold_text(
                    format!("当前连接中 ({})", active_hosts.len()),
                    13.0,
                    pal.text,
                ));
            });
            ui.add_space(8.0);

            if active_hosts.is_empty() {
                card_frame(pal).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        paint_icon(ui.painter(), ico_r, Icon::Info, pal.text_muted);
                        ui.label(regular_text(
                            "当前没有活跃连接。点击下方任意设备卡片进入后，即可建立远控画面、终端或端口映射。",
                            12.0,
                            pal.text_muted,
                        ));
                    });
                });
            } else {
                self.render_device_cards_grid(ui, pal, &active_hosts, true, &mut clicked_device);
            }
            ui.add_space(16.0);
        }

        // Section 2: Saved / Online / History Devices
        if self.device_filter != DeviceFilter::Connected {
            let section_title = match self.device_filter {
                DeviceFilter::All => format!("历史与已保存设备 ({})", other_hosts.len()),
                DeviceFilter::Online => format!("在线可连设备 ({})", other_hosts.len()),
                DeviceFilter::History => format!("曾连接 / 离线设备 ({})", other_hosts.len()),
                DeviceFilter::Connected => String::new(),
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    ico_r,
                    if self.device_filter == DeviceFilter::Online {
                        Icon::Monitor
                    } else {
                        Icon::ClockHistory
                    },
                    pal.text_muted,
                );
                ui.label(semibold_text(section_title, 13.0, pal.text_secondary));
            });
            ui.add_space(8.0);

            if other_hosts.is_empty() {
                card_frame(pal).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(regular_text(
                        match self.device_filter {
                            DeviceFilter::Online => {
                                "当前没有探测到在线的已保存设备，可点击右上角「刷新状态」重试。"
                            }
                            DeviceFilter::History => "暂无离线或历史记录设备。",
                            _ => "所有设备均处于连接状态。",
                        },
                        12.0,
                        pal.text_muted,
                    ));
                });
            } else {
                self.render_device_cards_grid(ui, pal, &other_hosts, false, &mut clicked_device);
            }
        }

        if let Some(id) = clicked_device {
            self.selected_device_id = Some(id);
            self.show_add_device_drawer = false;
            ui.ctx().request_repaint();
        }
    }

    fn render_device_cards_grid(
        &self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        list: &[aether_core::app_config::SavedHost],
        highlight_connected: bool,
        clicked_device: &mut Option<String>,
    ) {
        if NATIVE_WINDOW_CHROME {
            let (columns, grid_width) = mac_device_grid(ui.available_width(), list.len());
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(MAC_DEVICE_CARD_GAP);
                ui.set_width(grid_width);
                if columns == 2 {
                    for row in list.chunks(2) {
                        ui.columns(2, |cols| {
                            for (col, host) in cols.iter_mut().zip(row) {
                                self.render_overview_device_card(
                                    col,
                                    pal,
                                    host,
                                    highlight_connected,
                                    clicked_device,
                                );
                            }
                        });
                    }
                } else {
                    for host in list {
                        self.render_overview_device_card(
                            ui,
                            pal,
                            host,
                            highlight_connected,
                            clicked_device,
                        );
                    }
                }
            });
            return;
        }
        let use_two_cols = ui.available_width() >= 660.0;
        if use_two_cols {
            for pair in list.chunks(2) {
                ui.columns(2, |cols| {
                    for (idx, host) in pair.iter().enumerate() {
                        self.render_overview_device_card(
                            &mut cols[idx],
                            pal,
                            host,
                            highlight_connected,
                            clicked_device,
                        );
                    }
                });
                ui.add_space(12.0);
            }
        } else {
            for host in list {
                self.render_overview_device_card(
                    ui,
                    pal,
                    host,
                    highlight_connected,
                    clicked_device,
                );
                ui.add_space(12.0);
            }
        }
    }

    /// Clean overview card on Home: displays status + last connected history, click anywhere to open Device Control View.
    fn render_overview_device_card(
        &self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        host: &aether_core::app_config::SavedHost,
        highlight_connected: bool,
        clicked_device: &mut Option<String>,
    ) {
        let probe = self.host_online_status.get(&host.id);
        let is_online = probe.is_some_and(|st| st.online);
        let (viewer_active, tunnel_active, open_terms, active_fwds) =
            self.host_connection_summary(&host.id);
        let is_connected = viewer_active || tunnel_active;

        let border_col = if is_connected || highlight_connected {
            pal.primary_border
        } else {
            pal.border
        };

        let frame_resp = Frame::new()
            .fill(pal.bg_card)
            .stroke(Stroke::new(1.0, border_col))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(if NATIVE_WINDOW_CHROME { 14 } else { 16 }))
            .shadow(egui::Shadow {
                offset: [0, 3],
                blur: 14,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    if NATIVE_WINDOW_CHROME {
                        0
                    } else if pal.is_dark {
                        36
                    } else {
                        10
                    },
                ),
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                // Top row: icon + device name + status badge + chevron
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (badge_r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    let badge_bg = if is_connected {
                        pal.primary_soft
                    } else if is_online {
                        pal.green_soft
                    } else {
                        pal.bg_elevated
                    };
                    let badge_fg = if is_connected {
                        pal.primary
                    } else if is_online {
                        pal.green
                    } else {
                        pal.text_muted
                    };
                    ui.painter()
                        .rect_filled(badge_r, CornerRadius::same(10), badge_bg);
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_r.center(), Vec2::splat(18.0)),
                        Icon::Laptop,
                        badge_fg,
                    );

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let title = semibold_text(&host.label, 14.5, pal.text);
                            if NATIVE_WINDOW_CHROME {
                                let title_width = ui.available_width() - 112.0;
                                truncated_label(ui, title, &host.label, title_width);
                            } else {
                                ui.label(title);
                            }
                            if is_connected {
                                pill(ui, "连接中", pal.primary_soft, pal.primary_fg_on_soft);
                            } else if let Some(st) = probe {
                                if st.online {
                                    let badge = st
                                        .rtt_ms
                                        .map(|r| format!("在线 · {r:.0}ms"))
                                        .unwrap_or_else(|| "在线".into());
                                    pill(ui, &badge, pal.green_soft, pal.green);
                                } else {
                                    pill(ui, "离线", pal.bg_elevated, pal.text_muted);
                                }
                            } else {
                                pill(ui, "待探测", pal.bg_elevated, pal.text_muted);
                            }
                        });
                        ui.label(mono_text(short_id(&host.id), 11.0, pal.text_muted));
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (chev_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_icon(ui.painter(), chev_r, Icon::CaretRight, pal.text_muted);
                    });
                });

                ui.add_space(if NATIVE_WINDOW_CHROME { 2.0 } else { 10.0 });

                // Bottom metadata strip: active session chips OR last-connected history + OS
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if is_connected {
                        if viewer_active {
                            icon_pill(
                                ui,
                                Icon::Monitor,
                                "远控画面",
                                pal.primary_soft,
                                pal.primary_fg_on_soft,
                            );
                        }
                        if tunnel_active {
                            icon_pill(ui, Icon::Plug, "隧道在线", pal.green_soft, pal.green);
                        }
                        if open_terms > 0 {
                            icon_pill(
                                ui,
                                Icon::Terminal,
                                &format!("终端 ×{open_terms}"),
                                pal.bg_elevated,
                                pal.text_secondary,
                            );
                        }
                        if active_fwds > 0 {
                            icon_pill(
                                ui,
                                Icon::ArrowsLeftRight,
                                &format!("端口映射 ×{active_fwds}"),
                                pal.bg_elevated,
                                pal.text_secondary,
                            );
                        }
                    } else {
                        let os_txt = probe
                            .and_then(|s| s.os.clone())
                            .filter(|s| !s.is_empty())
                            .or_else(|| (!host.last_os.is_empty()).then(|| host.last_os.clone()));
                        let mut parts = vec![format_last_connected(host.last_connected_at)];
                        if let Some(os) = os_txt {
                            parts.push(os);
                        }
                        if let Some(pm) = probe.and_then(|s| s.path_mode) {
                            parts.push(path_label(pm).to_string());
                        }
                        ui.label(regular_text(parts.join(" · "), 11.5, pal.text_muted));
                    }
                    if probe.is_some_and(|st| st.privacy_active) {
                        icon_pill(ui, Icon::EyeOff, "防窥中", pal.amber_soft, pal.amber);
                    }
                });
            })
            .response
            .interact(Sense::click());

        frame_resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &host.label)
        });
        paint_keyboard_focus(ui, &frame_resp, frame_resp.rect, 14, pal);
        if frame_resp.hovered() {
            ui.painter().rect_stroke(
                frame_resp.rect,
                CornerRadius::same(14),
                Stroke::new(1.2, pal.primary_border),
                StrokeKind::Inside,
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if frame_resp
            .on_hover_text("点击进入该设备的控制面板")
            .clicked()
        {
            *clicked_device = Some(host.id.clone());
        }
    }

    /// Dedicated per-device control view opened when clicking a device card on Home.
    fn build_device_detail_view(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        host_id: &str,
        actions: &mut UiActions,
    ) {
        let Some(host) = self
            .config
            .saved_hosts
            .iter()
            .find(|h| h.id.eq_ignore_ascii_case(host_id))
            .cloned()
        else {
            self.selected_device_id = None;
            return;
        };

        let probe = self.host_online_status.get(&host.id).cloned();
        let is_online = probe.as_ref().is_some_and(|st| st.online);
        let (viewer_active, tunnel_active, open_terms, active_fwds) =
            self.host_connection_summary(&host.id);
        let host_saved_fwds = self
            .config
            .saved_forwards
            .iter()
            .filter(|f| {
                f.target_host_id.eq_ignore_ascii_case(&host.id)
                    || (f.target_host_id.is_empty() && f.target_host_label == host.label)
            })
            .count();

        // Top Navigation Bar
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if secondary_icon_btn(ui, pal, Icon::ArrowLeft, "返回设备", 30.0).clicked() {
                self.selected_device_id = None;
                self.show_add_device_drawer = false;
                return;
            }
            let heading = semibold_text(&host.label, 20.0, pal.text);
            if NATIVE_WINDOW_CHROME {
                truncated_label(ui, heading, &host.label, ui.available_width() - 390.0);
            } else {
                ui.label(heading);
            }
            if viewer_active || tunnel_active {
                pill(ui, "连接中", pal.primary_soft, pal.primary_fg_on_soft);
            } else if let Some(st) = &probe {
                if st.online {
                    let badge = st
                        .rtt_ms
                        .map(|r| format!("在线 · {r:.1} ms"))
                        .unwrap_or_else(|| "在线".into());
                    pill(ui, &badge, pal.green_soft, pal.green);
                } else {
                    pill(ui, "离线", pal.bg_elevated, pal.text_muted);
                }
            } else {
                pill(ui, "待探测", pal.bg_elevated, pal.text_muted);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if danger_soft_btn(ui, pal, "删除", Vec2::new(56.0, 28.0)).clicked() {
                    self.config.remove_saved_host(&host.id);
                    self.selected_device_id = None;
                    actions.save_config = true;
                    self.set_toast(format!("已删除设备 {}", host.label), false);
                }
                if !host.mac_address.trim().is_empty()
                    && secondary_icon_btn(ui, pal, Icon::Power, "WOL 唤醒", 28.0).clicked()
                {
                    actions.send_wol_mac = Some(host.mac_address.clone());
                }
                if secondary_icon_btn(ui, pal, Icon::Pencil, "编辑", 28.0).clicked() {
                    if self.show_add_device_drawer {
                        self.show_add_device_drawer = false;
                    } else {
                        self.connect_host_id = host.id.clone();
                        self.connect_host_label = host.label.clone();
                        self.connect_direct_addr = host.direct_addr.clone();
                        self.connect_mac_addr = host.mac_address.clone();
                        self.show_add_device_drawer = true;
                    }
                }
                if secondary_icon_btn(ui, pal, Icon::Copy, "复制 ID", 28.0).clicked() {
                    actions.copy_text = Some((
                        host.id.clone(),
                        format!("已复制 {} 的 EndpointId", host.label),
                    ));
                }
            });
        });

        ui.add_space(12.0);

        // Primary 2x2 Control Cards for THIS device
        ui.columns(2, |cols| {
            // Card 1: Remote Desktop Control
            card_frame(pal).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::Monitor, pal.primary);
                    ui.label(semibold_text("远程桌面控制", 14.5, pal.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(mono_text(
                            format!(
                                "{} · {} FPS",
                                preset_short_label(self.config.quality_preset),
                                self.config.target_fps
                            ),
                            11.0,
                            pal.text_muted,
                        ));
                    });
                });
                ui.add_space(6.0);
                ui.label(regular_text(
                    "查看并控制对方电脑屏幕，支持多显示器切换。",
                    12.0,
                    pal.text_secondary,
                ));
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    if viewer_active {
                        if primary_icon_btn(ui, pal, Icon::Monitor, "回到桌面", 34.0).clicked()
                        {
                            self.view_mode = crate::ViewMode::RemoteSession;
                        }
                        if danger_soft_btn(ui, pal, "断开", Vec2::new(70.0, 34.0)).clicked() {
                            actions.disconnect_viewer = true;
                        }
                    } else if primary_icon_btn(ui, pal, Icon::Monitor, "连接桌面", 34.0).clicked()
                    {
                        actions.connect_host = Some((
                            host.id.clone(),
                            host.label.clone(),
                            host.direct_addr.clone(),
                        ));
                    }
                });
            });

            // Card 2: Multi-Terminal Control
            card_frame(pal).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::Terminal, pal.primary);
                    ui.label(semibold_text("远程终端", 14.5, pal.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill(
                            ui,
                            &format!("{open_terms} 个终端"),
                            if open_terms > 0 {
                                pal.green_soft
                            } else {
                                pal.bg_elevated
                            },
                            if open_terms > 0 {
                                pal.green
                            } else {
                                pal.text_muted
                            },
                        );
                    });
                });
                ui.add_space(6.0);
                ui.label(regular_text(
                    "打开对方命令行，支持多开，也支持独立窗口或应用内操作。",
                    12.0,
                    pal.text_secondary,
                ));
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if primary_icon_btn(ui, pal, Icon::Plus, "新建终端", 34.0).clicked() {
                        self.connect_host_id = host.id.clone();
                        self.connect_host_label = host.label.clone();
                        self.connect_direct_addr = host.direct_addr.clone();
                        self.workspace_sub_tab = WorkspaceSubTab::Terminal;
                        self.terminal_sub_tab = TerminalSubTab::PtyShell;
                        self.active_tab = NavTab::Workspace;
                        if tunnel_active {
                            self.create_terminal_session(
                                String::new(),
                                host.id.clone(),
                                host.label.clone(),
                                String::new(),
                                true,
                                actions,
                            );
                        } else {
                            self.create_terminal_session(
                                String::new(),
                                host.id.clone(),
                                host.label.clone(),
                                String::new(),
                                false,
                                actions,
                            );
                            actions.connect_tunnel = Some((
                                host.id.clone(),
                                host.label.clone(),
                                host.direct_addr.clone(),
                            ));
                        }
                    }
                    if secondary_icon_btn(ui, pal, Icon::ListBullets, "终端列表", 34.0).clicked()
                    {
                        self.connect_host_id = host.id.clone();
                        self.connect_host_label = host.label.clone();
                        self.connect_direct_addr = host.direct_addr.clone();
                        self.workspace_sub_tab = WorkspaceSubTab::Terminal;
                        self.active_terminal_id = None;
                        self.active_tab = NavTab::Workspace;
                        if !tunnel_active {
                            actions.connect_tunnel = Some((
                                host.id.clone(),
                                host.label.clone(),
                                host.direct_addr.clone(),
                            ));
                        }
                    }
                });
            });
        });

        ui.add_space(12.0);

        ui.columns(2, |cols| {
            // Card 3: Multi-Port-Forward Control
            card_frame(pal).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(132.0);
                ui.horizontal(|ui| {
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::ArrowsLeftRight, pal.primary);
                    ui.label(semibold_text("端口映射", 14.5, pal.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill(
                            ui,
                            &format!("{host_saved_fwds} 条规则 · {active_fwds} 运行中"),
                            if active_fwds > 0 {
                                pal.green_soft
                            } else {
                                pal.bg_elevated
                            },
                            if active_fwds > 0 {
                                pal.green
                            } else {
                                pal.text_muted
                            },
                        );
                    });
                });
                ui.add_space(6.0);
                ui.label(regular_text(
                    "将对方端口映射到本机，或共享本机端口给对方，支持多条规则。",
                    12.0,
                    pal.text_secondary,
                ));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if secondary_icon_btn(ui, pal, Icon::ArrowsLeftRight, "管理端口映射", 32.0)
                        .clicked()
                    {
                        self.connect_host_id = host.id.clone();
                        self.connect_host_label = host.label.clone();
                        self.connect_direct_addr = host.direct_addr.clone();
                        self.workspace_sub_tab = WorkspaceSubTab::PortsAndSocks5;
                        self.selected_forward_id = None;
                        self.active_tab = NavTab::Workspace;
                        if !tunnel_active {
                            actions.connect_tunnel = Some((
                                host.id.clone(),
                                host.label.clone(),
                                host.direct_addr.clone(),
                            ));
                        }
                    }
                });
            });

            // Card 4: Remote File Manager
            card_frame(pal).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(132.0);
                ui.horizontal(|ui| {
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::Folder, pal.primary);
                    ui.label(semibold_text("文件传输", 14.5, pal.text));
                });
                ui.add_space(6.0);
                ui.label(regular_text(
                    "双栏浏览本机与对方目录，支持拖拽直接上传和下载。",
                    12.0,
                    pal.text_secondary,
                ));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if secondary_icon_btn(ui, pal, Icon::Folder, "打开文件管理", 32.0).clicked()
                    {
                        self.connect_host_id = host.id.clone();
                        self.connect_host_label = host.label.clone();
                        self.connect_direct_addr = host.direct_addr.clone();
                        self.workspace_sub_tab = WorkspaceSubTab::FileManager;
                        self.active_tab = NavTab::Workspace;
                        if !tunnel_active {
                            actions.connect_tunnel = Some((
                                host.id.clone(),
                                host.label.clone(),
                                host.direct_addr.clone(),
                            ));
                        }
                    }
                });
            });
        });

        ui.add_space(12.0);

        // Remote Power Control Card (Wake-on-LAN / Restart / Shutdown / Sleep)
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(ui.painter(), ico_r, Icon::Power, pal.amber);
                ui.label(semibold_text("远程电源控制", 13.5, pal.text));
                ui.label(regular_text(
                    "支持局域网唤醒开机，以及在线远程重启与关机（需对方开启电源授权）",
                    11.5,
                    pal.text_muted,
                ));
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if !host.mac_address.trim().is_empty() {
                    if secondary_icon_btn(ui, pal, Icon::Power, "开机唤醒 (WoL)", 30.0).clicked()
                    {
                        actions.send_wol_mac = Some(host.mac_address.clone());
                    }
                } else if secondary_icon_btn(ui, pal, Icon::Pencil, "设置唤醒 MAC", 30.0).clicked()
                {
                    self.connect_host_id = host.id.clone();
                    self.connect_host_label = host.label.clone();
                    self.connect_direct_addr = host.direct_addr.clone();
                    self.connect_mac_addr = host.mac_address.clone();
                    self.show_add_device_drawer = true;
                }

                if secondary_icon_btn(ui, pal, Icon::Refresh, "重启电脑", 30.0).clicked() {
                    self.pending_power_confirm = Some((
                        host.id.clone(),
                        host.label.clone(),
                        host.direct_addr.clone(),
                        RemotePowerAction::Restart,
                    ));
                }
                if danger_soft_btn(ui, pal, "关闭电脑", Vec2::new(82.0, 30.0)).clicked() {
                    self.pending_power_confirm = Some((
                        host.id.clone(),
                        host.label.clone(),
                        host.direct_addr.clone(),
                        RemotePowerAction::Shutdown,
                    ));
                }
                if secondary_btn(ui, pal, "休眠", Vec2::new(62.0, 30.0)).clicked() {
                    actions.send_device_power_action = Some((
                        host.id.clone(),
                        host.label.clone(),
                        host.direct_addr.clone(),
                        RemotePowerAction::Sleep,
                    ));
                }
                if secondary_btn(ui, pal, "锁屏", Vec2::new(62.0, 30.0)).clicked() {
                    actions.send_device_power_action = Some((
                        host.id.clone(),
                        host.label.clone(),
                        host.direct_addr.clone(),
                        RemotePowerAction::LockScreen,
                    ));
                }
                if host.viewer_overrides.has_any() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary_btn(ui, pal, "恢复被控端默认配置", Vec2::new(136.0, 30.0))
                            .clicked()
                        {
                            self.config.clear_host_overrides(&host.id);
                            actions.save_config = true;
                            self.set_toast(
                                format!(
                                    "已清除 {} 的控制端专属覆盖，下次连接沿用对方默认配置",
                                    host.label
                                ),
                                false,
                            );
                        }
                    });
                }
            });
        });

        ui.add_space(12.0);

        // Device Connection & Identity Metadata Card
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(semibold_text("设备信息", 13.0, pal.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tunnel_active
                        && danger_soft_btn(ui, pal, "断开连接", Vec2::new(80.0, 26.0)).clicked()
                    {
                        actions.disconnect_tunnel = true;
                    } else if !tunnel_active
                        && secondary_icon_btn(ui, pal, Icon::Plug, "连接终端与文件", 26.0).clicked()
                    {
                        actions.connect_tunnel = Some((
                            host.id.clone(),
                            host.label.clone(),
                            host.direct_addr.clone(),
                        ));
                    }
                });
            });
            subtle_divider(ui, pal);
            egui::Grid::new("device_detail_meta_grid")
                .num_columns(2)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    ui.label(regular_text("设备 ID", 12.0, pal.text_muted));
                    ui.label(mono_text(&host.id, 11.5, pal.text_secondary));
                    ui.end_row();

                    ui.label(regular_text("上次连接", 12.0, pal.text_muted));
                    ui.label(regular_text(
                        format_last_connected(host.last_connected_at),
                        12.0,
                        pal.text,
                    ));
                    ui.end_row();

                    ui.label(regular_text("在线探测", 12.0, pal.text_muted));
                    let probe_txt = match &probe {
                        Some(st) if st.online => format!(
                            "在线{}{}",
                            st.path_mode
                                .map(|p| format!(" · {}", path_label(p)))
                                .unwrap_or_default(),
                            st.rtt_ms
                                .map(|r| format!(" · {r:.1} ms"))
                                .unwrap_or_default()
                        ),
                        Some(_) => "当前离线".to_string(),
                        None => {
                            if is_online {
                                "在线".to_string()
                            } else {
                                "尚未探测".to_string()
                            }
                        }
                    };
                    ui.label(regular_text(probe_txt, 12.0, pal.text));
                    ui.end_row();

                    if !host.direct_addr.trim().is_empty() {
                        ui.label(regular_text("直连地址", 12.0, pal.text_muted));
                        ui.label(mono_text(&host.direct_addr, 11.5, pal.text_secondary));
                        ui.end_row();
                    }
                    if !host.mac_address.trim().is_empty() {
                        ui.label(regular_text("WOL MAC", 12.0, pal.text_muted));
                        ui.label(mono_text(&host.mac_address, 11.5, pal.text_secondary));
                        ui.end_row();
                    }
                });
        });
    }

    /// Parses either a raw `EndpointId` or an `aether://pair?...` URI from the Add/Connect drawer,
    /// saves it to `saved_hosts`, and returns `(id, label, direct_addr)`.
    fn resolve_connect_drawer_input(
        &mut self,
        actions: &mut UiActions,
    ) -> Option<(String, String, String)> {
        let raw = self.connect_host_id.trim().to_string();
        if raw.is_empty() {
            self.set_toast("请输入 EndpointId 或配对短链", true);
            return None;
        }
        let (id, label) = if raw.starts_with("aether://")
            || raw.starts_with("https://")
            || raw.starts_with("http://")
        {
            match PairInvite::parse_uri(&raw) {
                Ok(inv) => {
                    if self.config.adopt_invite_relays(&inv) {
                        self.backup_relays_draft = self.config.backup_relay_urls.join(", ");
                    }
                    if self.connect_direct_addr.trim().is_empty()
                        && !inv.direct_addr.trim().is_empty()
                    {
                        self.connect_direct_addr = inv.direct_addr;
                    }
                    if self.connect_mac_addr.trim().is_empty() && !inv.mac_address.trim().is_empty()
                    {
                        self.connect_mac_addr = inv.mac_address;
                    }
                    let lbl = if self.connect_host_label.trim().is_empty() {
                        inv.device_name
                    } else {
                        self.connect_host_label.trim().to_string()
                    };
                    (inv.endpoint_id, lbl)
                }
                Err(e) => {
                    self.set_toast(format!("共享链接无效：{e}"), true);
                    return None;
                }
            }
        } else {
            (raw, self.connect_host_label.trim().to_string())
        };

        let direct = self.connect_direct_addr.trim().to_string();
        self.config.upsert_saved_host(&id, &label, &direct);
        if !self.connect_mac_addr.trim().is_empty() {
            if let Some(h) = self
                .config
                .saved_hosts
                .iter_mut()
                .find(|h| h.id.eq_ignore_ascii_case(&id))
            {
                h.mac_address = self.connect_mac_addr.trim().to_string();
            }
        }
        actions.save_config = true;
        self.connect_host_id = id.clone();
        self.connect_host_label = label.clone();
        Some((id, label, direct))
    }

    // =========================================================================
    // Tab 2: Host (Identity Strip + Clean Sub-Tabs: 授权设备 / 防窥幕布 / 被控选项)
    // =========================================================================
    fn build_host_tab(&mut self, ui: &mut egui::Ui, pal: &AetherPalette, actions: &mut UiActions) {
        let host_running = self.host_handle.is_some()
            || (self.system_service_active && !matches!(self.host_status, HostStatus::Stopped));

        ui.horizontal(|ui| {
            page_heading(ui, pal, "本机被控", "授权设备、防窥屏与远程权限");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if host_running {
                    if danger_soft_btn(ui, pal, "暂停被控", Vec2::new(82.0, 30.0)).clicked() {
                        actions.stop_host = true;
                    }
                    if self.host_config_dirty
                        && secondary_btn(ui, pal, "应用并重启", Vec2::new(90.0, 30.0)).clicked()
                    {
                        actions.restart_host = true;
                    }
                } else if primary_btn(ui, pal, "启动被控", Vec2::new(86.0, 30.0)).clicked() {
                    actions.start_host = true;
                }
                if secondary_icon_btn(ui, pal, Icon::QrCode, "扫码连接", 30.0).clicked() {
                    self.show_share_qr_modal = true;
                }
                if secondary_icon_btn(ui, pal, Icon::Link, "复制共享链接", 30.0).clicked() {
                    let uri = self.build_local_share_uri();
                    actions.copy_text =
                        Some((uri, "已复制共享连接 URL（对方粘贴或扫码即可连接）".into()));
                }
            });
        });

        ui.add_space(14.0);

        // Hero identity & live status card
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (dot_col, state_label, glow) = match &self.host_status {
                HostStatus::Stopped => (pal.text_muted, "已停止".to_string(), false),
                HostStatus::Starting => (pal.amber, "启动中…".to_string(), true),
                HostStatus::Listening { relay_online: true, .. } => {
                    (pal.green, "在线待机".to_string(), true)
                }
                HostStatus::Listening { relay_online: false, .. } => {
                    (pal.amber, "局域网待机".to_string(), true)
                }
                HostStatus::Connected {
                    client_name,
                    path_mode,
                    delivery_mode,
                    ..
                } => (
                    pal.primary,
                    format!(
                        "{client_name} ({} · {})",
                        path_label(*path_mode),
                        delivery_label(*delivery_mode)
                    ),
                    true,
                ),
                HostStatus::Error(_) => (pal.red, "运行异常".to_string(), false),
            };

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        status_dot(ui, dot_col, glow);
                        let identity = format!(
                            "{} · {}",
                            state_label,
                            self.config.effective_device_name()
                        );
                        if NATIVE_WINDOW_CHROME {
                            truncated_label(
                                ui,
                                semibold_text(&identity, 13.5, pal.text),
                                &identity,
                                ui.available_width() - 360.0,
                            );
                        } else {
                            ui.label(RichText::new(identity).size(13.5).strong().color(pal.text));
                        }
                        if self.system_service_active {
                            pill(ui, "SYSTEM 锁屏/UAC", pal.green_soft, pal.green);
                        }
                        #[cfg(target_os = "macos")]
                        {
                            if self.mac_perms.all_granted() {
                                pill(ui, "系统权限正常", pal.green_soft, pal.green);
                            } else {
                                pill(ui, "待授权系统权限", pal.amber_soft, pal.amber);
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&self.local_endpoint_id)
                            .monospace()
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button(
                        RichText::new("临时协助码")
                            .size(12.0)
                            .strong()
                            .color(pal.primary),
                        |ui| {
                            if ui.button("生成完全协助码（10 分钟）").clicked() {
                                let c = self.assist_codes.generate(600, false);
                                self.set_toast(format!("已生成一次性协助码：{}", c.code), false);
                                ui.close();
                            }
                            if ui.button("生成只读协助码（10 分钟）").clicked() {
                                let c = self.assist_codes.generate(600, true);
                                self.set_toast(format!("已生成一次性只读协助码：{}", c.code), false);
                                ui.close();
                            }
                            if self.assist_codes.current().is_some() {
                                ui.separator();
                                if ui.button(RichText::new("撤销协助码").color(pal.red)).clicked() {
                                    self.assist_codes.revoke();
                                    self.set_toast("已撤销所有临时协助码", false);
                                    ui.close();
                                }
                            }
                        },
                    );
                    if secondary_btn(ui, pal, "复制 ID", Vec2::new(66.0, 28.0)).clicked() {
                        actions.copy_text = Some((
                            self.local_endpoint_id.clone(),
                            "已复制本机设备 ID".into(),
                        ));
                    }
                });
            });

            if let HostStatus::Error(err) = &self.host_status {
                ui.add_space(6.0);
                ui.label(RichText::new(err).size(11.5).color(pal.red));
            }

            // Active one-time assist code slim strip
            if let Some(active) = self.assist_codes.current() {
                subtle_divider(ui, pal);
                ui.horizontal(|ui| {
                    pill(
                        ui,
                        if active.view_only { "临时只读码" } else { "临时协助码" },
                        pal.primary_soft,
                        pal.primary_fg_on_soft,
                    );
                    ui.label(
                        RichText::new(&active.code)
                            .monospace()
                            .size(16.0)
                            .strong()
                            .color(pal.text),
                    );
                    ui.label(
                        RichText::new(format!("剩余 {} 秒", active.remaining_secs()))
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ghost_btn(ui, pal, "撤销").clicked() {
                            self.assist_codes.revoke();
                            self.set_toast("已撤销临时协助码", false);
                        }
                        if secondary_btn(ui, pal, "复制", Vec2::new(54.0, 24.0)).clicked() {
                            actions.copy_text =
                                Some((active.code.clone(), "已复制一次性协助码".into()));
                        }
                    });
                });
            }

            // macOS missing permission prompt (only expanded when needed!)
            #[cfg(target_os = "macos")]
            if !self.mac_perms.all_granted() {
                subtle_divider(ui, pal);
                ui.horizontal_wrapped(|ui| {
                    if !self.mac_perms.screen_capture_granted {
                        ui.label(RichText::new("屏幕录制未授权").size(12.0).color(pal.amber));
                        if secondary_btn(ui, pal, "授权屏幕录制", Vec2::new(98.0, 24.0)).clicked() {
                            actions.request_mac_perm = Some(0);
                            actions.open_mac_privacy_url = Some(
                                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                            );
                        }
                    }
                    if !self.mac_perms.accessibility_granted {
                        ui.label(RichText::new("辅助功能未授权").size(12.0).color(pal.amber));
                        if secondary_btn(ui, pal, "授权辅助功能", Vec2::new(98.0, 24.0)).clicked() {
                            actions.request_mac_perm = Some(1);
                            actions.open_mac_privacy_url = Some(
                                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                            );
                        }
                    }
                    if ghost_btn(ui, pal, "刷新检测").clicked() {
                        actions.refresh_mac_perms = true;
                    }
                });
            }
        });

        ui.add_space(14.0);

        // Clean segmented sub-tabs
        let peer_tab_lbl = format!("授权设备 ({})", self.config.allowed_peers.len());
        ui.horizontal(|ui| {
            segmented_tabs(
                ui,
                pal,
                &mut self.host_sub_tab,
                &[
                    (HostSubTab::Access, peer_tab_lbl.as_str()),
                    (HostSubTab::Privacy, "防窥幕布"),
                    (HostSubTab::Options, "被控选项"),
                ],
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.host_sub_tab == HostSubTab::Access {
                    if secondary_btn(
                        ui,
                        pal,
                        if self.show_add_peer_drawer {
                            "收起"
                        } else {
                            "+ 添加白名单"
                        },
                        Vec2::new(92.0, 28.0),
                    )
                    .clicked()
                    {
                        self.show_add_peer_drawer = !self.show_add_peer_drawer;
                    }
                } else if self.host_sub_tab == HostSubTab::Privacy {
                    if self.privacy_controller.is_active() {
                        if danger_soft_btn(ui, pal, "立即解除防窥", Vec2::new(96.0, 28.0)).clicked()
                        {
                            actions.toggle_local_privacy_preview = Some(false);
                        }
                    } else if secondary_btn(ui, pal, "本机测试预览", Vec2::new(96.0, 28.0))
                        .clicked()
                    {
                        actions.toggle_local_privacy_preview = Some(true);
                    }
                }
            });
        });

        ui.add_space(10.0);

        match self.host_sub_tab {
            HostSubTab::Access => self.build_host_access_subtab(ui, pal, actions),
            HostSubTab::Privacy => self.build_host_privacy_subtab(ui, pal, actions),
            HostSubTab::Options => self.build_host_options_subtab(ui, pal, actions),
        }
    }

    fn build_host_access_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        if self.config.allowed_peers.is_empty() {
            card_frame(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "白名单为空：当前拒绝所有主控端接入本机。临时协助码只对已在白名单中且仍有效的设备生效；请先在下方添加并授权设备。",
                    )
                        .size(12.0)
                        .color(pal.text_muted),
                );
            });
            return;
        }

        let mut remove_peer: Option<String> = None;
        let mut perms_changed = false;
        let expanded_id = self.expanded_peer_acl_id.clone();

        let now = aether_core::app_config::now_unix_secs();
        for peer in &mut self.config.allowed_peers {
            let is_expanded = expanded_id.as_deref() == Some(peer.id.as_str());
            let is_read_only = !peer.permissions.input_control
                && !peer.permissions.file_transfer
                && !peer.permissions.remote_terminal;
            let is_expired = peer.is_expired_at(now);
            let validity_lbl = peer.validity_label_at(now);

            card_frame(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if NATIVE_WINDOW_CHROME {
                                truncated_label(
                                    ui,
                                    semibold_text(&peer.label, 13.0, pal.text),
                                    &peer.label,
                                    ui.available_width() - 320.0,
                                );
                            } else {
                                ui.label(
                                    RichText::new(&peer.label)
                                        .size(13.0)
                                        .strong()
                                        .color(pal.text),
                                );
                            }
                            ui.label(
                                RichText::new(short_id(&peer.id))
                                    .monospace()
                                    .size(11.0)
                                    .color(pal.text_muted),
                            );
                        });
                        let mut permissions = summarize_peer_perms(&peer.permissions);
                        if let Some(ref mac) = peer.bound_nic_mac {
                            permissions.push_str(&format!(" · NIC {mac}"));
                        }
                        if NATIVE_WINDOW_CHROME {
                            ui.scope(|ui| {
                                ui.set_max_width((ui.available_width() - 186.0).max(0.0));
                                ui.label(regular_text(&permissions, 11.5, pal.text_muted));
                            });
                        } else {
                            ui.label(regular_text(permissions, 11.0, pal.text_muted));
                        }
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("移除").size(11.5).color(pal.red))
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE),
                            )
                            .clicked()
                        {
                            remove_peer = Some(peer.id.clone());
                        }
                        if ghost_btn(
                            ui,
                            pal,
                            if is_expanded {
                                "收起权限"
                            } else {
                                "配置权限"
                            },
                        )
                        .clicked()
                        {
                            self.expanded_peer_acl_id = if is_expanded {
                                None
                            } else {
                                Some(peer.id.clone())
                            };
                        }
                        if is_expired {
                            pill(ui, &validity_lbl, pal.red_soft, pal.red);
                        } else if peer.expires_at_unix.is_some() {
                            pill(ui, &validity_lbl, pal.amber_soft, pal.amber);
                        } else {
                            pill(ui, &validity_lbl, pal.bg_elevated, pal.text_secondary);
                        }
                        if is_read_only {
                            pill(ui, "只读", pal.bg_elevated, pal.text_secondary);
                        } else {
                            pill(ui, "全权", pal.green_soft, pal.green);
                        }
                    });
                });

                // On-demand fine-grained 8-permission ACL matrix
                if is_expanded {
                    subtle_divider(ui, pal);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("快捷预设：").size(11.5).color(pal.text_muted));
                        if secondary_btn(ui, pal, "标准全权", Vec2::new(72.0, 24.0)).clicked() {
                            peer.permissions = PeerPermissions::default();
                            perms_changed = true;
                        }
                        if secondary_btn(ui, pal, "仅观摩只读", Vec2::new(82.0, 24.0)).clicked()
                        {
                            peer.permissions = PeerPermissions::view_only();
                            perms_changed = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("授权有效期：")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        if secondary_btn(ui, pal, "永久有效", Vec2::new(72.0, 24.0)).clicked() {
                            peer.expires_at_unix = None;
                            peer.granted_at_unix = Some(now);
                            perms_changed = true;
                        }
                        for (lbl, secs) in [
                            ("1小时", 3_600u64),
                            ("24小时", 86_400u64),
                            ("7天", 7 * 86_400u64),
                            ("30天", 30 * 86_400u64),
                        ] {
                            if secondary_btn(ui, pal, lbl, Vec2::new(58.0, 24.0)).clicked() {
                                peer.expires_at_unix = Some(now.saturating_add(secs));
                                peer.granted_at_unix = Some(now);
                                perms_changed = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.input_control, "键鼠操控")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.clipboard, "剪贴板")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.audio, "系统音频")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.file_transfer, "文件管理")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.port_forward, "端口转发")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.remote_terminal, "远端终端")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.privacy_screen, "防窥控制")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.power_control, "电源操作")
                            .changed();
                        perms_changed |= ui
                            .checkbox(&mut peer.permissions.agent_hub, "Agent 桥接")
                            .changed();
                    });
                }
            });
            ui.add_space(8.0);
        }

        if let Some(pid) = remove_peer {
            self.config.remove_allowed_peer(&pid);
            if self.expanded_peer_acl_id.as_deref() == Some(pid.as_str()) {
                self.expanded_peer_acl_id = None;
            }
            actions.save_config = true;
        }
        if perms_changed {
            actions.save_config = true;
            actions.update_host_peer_perms = true;
        }
    }

    fn build_host_privacy_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let mut changed = false;
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            changed |= setting_toggle_row(
                ui,
                pal,
                "主控端连入时自动开启物理防窥屏",
                Some("覆盖本机物理显示器，远控端仍清晰可见；本地按 Ctrl+Alt+Shift+Esc 可紧急解除"),
                &mut self.config.privacy_screensaver.auto_enable_on_connect,
                true,
            );
            changed |= setting_toggle_row(
                ui,
                pal,
                "防窥期间锁定本机键鼠输入",
                Some("防止物理桌面旁人误触，保留紧急解除组合键"),
                &mut self.config.privacy_screensaver.block_local_input,
                true,
            );

            ui.horizontal(|ui| {
                ui.label(RichText::new("幕布样式").size(12.5).color(pal.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut mode_idx = match self.config.privacy_screensaver.mode.as_str() {
                        "color" => 1u8,
                        "text" => 2,
                        "image" => 3,
                        _ => 0,
                    };
                    if segmented_tabs(
                        ui,
                        pal,
                        &mut mode_idx,
                        &[(0, "纯黑"), (1, "纯色"), (2, "文字屏保"), (3, "壁纸")],
                    ) {
                        self.config.privacy_screensaver.mode = match mode_idx {
                            1 => "color",
                            2 => "text",
                            3 => "image",
                            _ => "black",
                        }
                        .to_string();
                        changed = true;
                    }
                });
            });

            if self.config.privacy_screensaver.mode == "text" {
                ui.add_space(10.0);
                egui::Grid::new("privacy_text_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("主标题").size(12.0).color(pal.text_secondary));
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut self.config.privacy_screensaver.title)
                                    .desired_width(380.0),
                            )
                            .changed();
                        ui.end_row();
                        ui.label(RichText::new("副标题").size(12.0).color(pal.text_secondary));
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut self.config.privacy_screensaver.subtitle)
                                    .desired_width(380.0),
                            )
                            .changed();
                        ui.end_row();
                    });
            }

            if self.config.privacy_screensaver.mode == "color"
                || self.config.privacy_screensaver.mode == "text"
            {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("背景预设").size(12.0).color(pal.text_secondary));
                    for (name, rgb) in [
                        ("纯黑", [0u8, 0, 0]),
                        ("深炭灰", [18, 20, 26]),
                        ("深空蓝", [10, 14, 24]),
                        ("墨绿", [9, 32, 28]),
                    ] {
                        if secondary_btn(ui, pal, name, Vec2::new(56.0, 24.0)).clicked() {
                            self.config.privacy_screensaver.bg_rgb = rgb;
                            changed = true;
                        }
                    }
                });
            }

            if self.config.privacy_screensaver.mode == "image" {
                ui.add_space(10.0);
                let cur_path = self.config.privacy_screensaver.image_path.trim().to_string();
                let cur_name = if cur_path.is_empty() {
                    "尚未上传壁纸文件".to_string()
                } else {
                    std::path::Path::new(&cur_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&cur_path)
                        .to_string()
                };
                sub_card_frame(pal).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        paint_icon(ui.painter(), ico_r, Icon::Upload, pal.primary);
                        ui.vertical(|ui| {
                            ui.label(medium_text(&cur_name, 12.5, pal.text));
                            ui.label(regular_text(
                                "支持 PNG / JPG / WebP / BMP 图片及 MP4 / MOV 视频 · 多显示器将分别独立显示",
                                11.0,
                                pal.text_muted,
                            ));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if !cur_path.is_empty()
                                && danger_soft_btn(ui, pal, "移除", Vec2::new(54.0, 28.0)).clicked()
                            {
                                self.config.privacy_screensaver.image_path.clear();
                                changed = true;
                            }
                            if primary_icon_btn(
                                ui,
                                pal,
                                Icon::Upload,
                                if cur_path.is_empty() {
                                    "上传图片 / 视频"
                                } else {
                                    "更换壁纸文件"
                                },
                                28.0,
                            )
                            .clicked()
                            {
                                actions.pick_privacy_wallpaper = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(regular_text("缩放铺满方式", 12.0, pal.text_secondary));
                        egui::ComboBox::from_id_salt("privacy_img_fit")
                            .selected_text(match self.config.privacy_screensaver.image_fit {
                                PrivacyScreenFit::Cover => "铺满裁剪 (Cover)",
                                PrivacyScreenFit::Contain => "完整等比 (Contain)",
                                PrivacyScreenFit::Stretch => "拉伸填充 (Stretch)",
                                PrivacyScreenFit::Center => "原始居中 (Center)",
                            })
                            .width(156.0)
                            .show_ui(ui, |ui| {
                                for (fit, label) in [
                                    (PrivacyScreenFit::Cover, "铺满裁剪 (Cover)"),
                                    (PrivacyScreenFit::Contain, "完整等比 (Contain)"),
                                    (PrivacyScreenFit::Stretch, "拉伸填充 (Stretch)"),
                                    (PrivacyScreenFit::Center, "原始居中 (Center)"),
                                ] {
                                    if ui
                                        .selectable_value(
                                            &mut self.config.privacy_screensaver.image_fit,
                                            fit,
                                            label,
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                    });
                });
            }
        });
        if changed {
            actions.save_config = true;
            actions.update_host_privacy_settings = true;
        }
    }

    fn build_host_options_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let mut changed = false;
        let mut caps_changed = false;
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if setting_toggle_row(
                ui,
                pal,
                "被控时显示桌面安全小浮窗",
                Some("仅本机有权限点击，支持吸边半隐藏、快捷权限调整及一键强断（远端禁用键鼠时仍可用）"),
                &mut self.config.show_host_floating_orb,
                true,
            ) {
                changed = true;
                actions.sync_safety_orb = true;
            }
            ui.horizontal(|ui| {
                ui.label(regular_text("浮窗位置与交互测试", 12.0, pal.text_muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.preview_safety_orb {
                        if danger_soft_btn(ui, pal, "关闭浮窗预览", Vec2::new(98.0, 26.0)).clicked()
                        {
                            actions.toggle_safety_orb_preview = Some(false);
                        }
                    } else if secondary_btn(ui, pal, "预览安全浮窗", Vec2::new(98.0, 26.0)).clicked()
                    {
                        actions.toggle_safety_orb_preview = Some(true);
                    }
                });
            });
            subtle_divider(ui, pal);
            changed |= setting_toggle_row(
                ui,
                pal,
                "打开应用时自动启动被控服务",
                None,
                &mut self.config.auto_start_host,
                true,
            );
            changed |= setting_toggle_row(
                ui,
                pal,
                "启用虚拟显示器",
                Some("无物理外接屏或合盖模式下自动创建虚拟显示"),
                &mut self.config.enable_virtual_display,
                true,
            );
            changed |= setting_toggle_row(
                ui,
                pal,
                "自适应主控端分辨率（断开自动还原）",
                None,
                &mut self.config.match_viewer_resolution,
                true,
            );
            if setting_toggle_row(
                ui,
                pal,
                "允许授权设备执行远端电源操作",
                Some("锁屏、睡眠、重启、关机"),
                &mut self.config.allow_power_control,
                true,
            ) {
                changed = true;
                actions.update_host_power_policy = true;
            }
            changed |= setting_toggle_row(
                ui,
                pal,
                "远控断开后自动锁定本机屏幕",
                None,
                &mut self.config.lock_on_disconnect,
                false,
            );
        });

        ui.add_space(10.0);

        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semibold_text("允许对方使用的功能", 13.0, pal.text));
            ui.add_space(8.0);
            caps_changed |= setting_toggle_row(
                ui,
                pal,
                "远程终端与命令执行",
                None,
                &mut self.config.tunnel_capabilities.allow_remote_terminal,
                true,
            );
            caps_changed |= setting_toggle_row(
                ui,
                pal,
                "端口映射与网络代理",
                None,
                &mut self.config.tunnel_capabilities.allow_port_forward,
                true,
            );
            caps_changed |= setting_toggle_row(
                ui,
                pal,
                "允许通过端口映射访问本机局域网",
                None,
                &mut self.config.tunnel_capabilities.allow_lan_forward_targets,
                true,
            );
            caps_changed |= setting_toggle_row(
                ui,
                pal,
                "文件传输与目录浏览",
                None,
                &mut self.config.tunnel_capabilities.allow_file_transfer,
                false,
            );
        });

        if changed {
            actions.save_config = true;
        }
        if caps_changed {
            actions.update_host_tunnel_caps = true;
        }
    }

    // =========================================================================
    // Tab 3: Workspace (Clean Target Header + Segmented Terminal / Ports / Files)
    // =========================================================================
    fn build_workspace_tab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        ui.horizontal(|ui| {
            ui.label(semibold_text("终端与文件", 20.0, pal.text));
            ui.add_space(if NATIVE_WINDOW_CHROME { 4.0 } else { 6.0 });
            if let Some(info) = &self.tunnel_info {
                pill(
                    ui,
                    &format!(
                        "{} · {} · {:.0}ms",
                        if NATIVE_WINDOW_CHROME {
                            truncate_chars(&info.info.device_name, 24)
                        } else {
                            info.info.device_name.clone()
                        },
                        path_label(info.path_mode),
                        info.rtt_ms
                    ),
                    pal.green_soft,
                    pal.green,
                );
            } else if self.tunnel_connecting {
                pill(ui, "正在连接…", pal.amber_soft, pal.amber);
            } else {
                pill(ui, "未连接", pal.bg_elevated, pal.text_muted);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.tunnel_handle.is_some() {
                    if danger_soft_btn(ui, pal, "断开", Vec2::new(62.0, 28.0)).clicked() {
                        actions.disconnect_tunnel = true;
                    }
                    ui.menu_button(RichText::new("更多").size(12.0).color(pal.text), |ui| {
                        if ui.button("锁定对方屏幕").clicked() {
                            actions.tunnel_cmds.push(TunnelWorkspaceCmd::RemotePower(
                                RemotePowerAction::LockScreen,
                            ));
                            ui.close();
                        }
                        if ui.button("开启对方防窥屏").clicked() {
                            actions
                                .tunnel_cmds
                                .push(TunnelWorkspaceCmd::SetRemotePrivacy(
                                    self.config.privacy_screensaver.to_privacy_config(true),
                                ));
                            ui.close();
                        }
                        if ui.button("关闭对方防窥屏").clicked() {
                            actions
                                .tunnel_cmds
                                .push(TunnelWorkspaceCmd::SetRemotePrivacy(
                                    self.config.privacy_screensaver.to_privacy_config(false),
                                ));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("更新对方客户端").clicked() {
                            actions
                                .tunnel_cmds
                                .push(TunnelWorkspaceCmd::TriggerRemoteUpdate);
                            self.set_toast("已通知对方更新客户端…", false);
                            ui.close();
                        }
                    });
                } else {
                    if primary_btn(ui, pal, "连接设备", Vec2::new(82.0, 28.0)).clicked() {
                        actions.connect_tunnel = Some((
                            self.connect_host_id.clone(),
                            self.connect_host_label.clone(),
                            self.connect_direct_addr.clone(),
                        ));
                    }
                    if !self.config.saved_hosts.is_empty() {
                        let sel_label = if self.connect_host_label.trim().is_empty() {
                            "选择设备".to_string()
                        } else {
                            self.connect_host_label.clone()
                        };
                        let display_label = if NATIVE_WINDOW_CHROME {
                            truncate_chars(&sel_label, 18)
                        } else {
                            sel_label.clone()
                        };
                        egui::ComboBox::from_id_salt("ws_target_picker")
                            .selected_text(display_label)
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                for h in &self.config.saved_hosts {
                                    if ui
                                        .selectable_label(self.connect_host_id == h.id, &h.label)
                                        .clicked()
                                    {
                                        self.connect_host_id = h.id.clone();
                                        self.connect_host_label = h.label.clone();
                                        self.connect_direct_addr = h.direct_addr.clone();
                                        self.connect_mac_addr = h.mac_address.clone();
                                    }
                                }
                            })
                            .response
                            .on_hover_text(sel_label);
                    }
                }
            });
        });

        ui.add_space(12.0);

        // Segmented workspace switcher
        let prev_sub = self.workspace_sub_tab;
        ui.horizontal(|ui| {
            segmented_tabs(
                ui,
                pal,
                &mut self.workspace_sub_tab,
                &[
                    (WorkspaceSubTab::Terminal, "终端"),
                    (WorkspaceSubTab::PortsAndSocks5, "端口映射"),
                    (WorkspaceSubTab::FileManager, "文件管理"),
                ],
            );
        });
        if self.workspace_sub_tab != prev_sub
            && self.workspace_sub_tab == WorkspaceSubTab::FileManager
            && self.tunnel_info.is_some()
            && self.fs_entries.is_empty()
        {
            actions
                .tunnel_cmds
                .push(TunnelWorkspaceCmd::FsList(self.fs_current_path.clone()));
        }

        ui.add_space(10.0);

        match self.workspace_sub_tab {
            WorkspaceSubTab::Terminal => self.build_workspace_terminal_ui(ui, pal, actions),
            WorkspaceSubTab::PortsAndSocks5 => self.build_workspace_ports_ui(ui, pal, actions),
            WorkspaceSubTab::FileManager => self.build_workspace_files_ui(ui, pal, actions),
        }
    }

    fn build_workspace_terminal_ui(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let connected = self.tunnel_info.is_some();

        // Check if currently inside an individual terminal session
        if let Some(active_id) = self.active_terminal_id {
            if self.terminal_sessions.iter().any(|s| s.id == active_id) {
                self.build_single_terminal_detail_ui(ui, pal, active_id, connected, actions);
                return;
            } else {
                self.active_terminal_id = None;
            }
        }

        // Terminal List Overview + Quick Exec
        let pty_tab_lbl = format!("交互式终端 ({})", self.terminal_sessions.len());
        ui.horizontal(|ui| {
            segmented_tabs(
                ui,
                pal,
                &mut self.terminal_sub_tab,
                &[
                    (TerminalSubTab::PtyShell, pty_tab_lbl.as_str()),
                    (TerminalSubTab::QuickExec, "单次命令"),
                ],
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.terminal_sub_tab == TerminalSubTab::PtyShell
                    && primary_icon_btn(
                        ui,
                        pal,
                        Icon::Plus,
                        if self.show_new_term_drawer {
                            "收起新建"
                        } else {
                            "新建终端"
                        },
                        30.0,
                    )
                    .clicked()
                {
                    self.show_new_term_drawer = !self.show_new_term_drawer;
                }
            });
        });

        ui.add_space(10.0);

        if self.terminal_sub_tab == TerminalSubTab::PtyShell {
            // Optional inline create-new-terminal drawer (supports adding unlimited named terminals)
            if self.show_new_term_drawer {
                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0, pal.primary_border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.label(semibold_text("新建独立远端终端", 13.0, pal.text));
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_term_title)
                                    .desired_width(180.0)
                                    .hint_text("终端名称（可选，如 日志/构建）"),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_term_cwd)
                                    .desired_width(210.0)
                                    .hint_text("初始工作目录（可选，如 ~/code）"),
                            );
                            if primary_icon_btn(ui, pal, Icon::Terminal, "创建并进入", 28.0)
                                .clicked()
                            {
                                let title = std::mem::take(&mut self.new_term_title);
                                let cwd = std::mem::take(&mut self.new_term_cwd);
                                let (hid, hlbl) =
                                    if let Some((id, lbl, _)) = &self.tunnel_last_target {
                                        (id.clone(), lbl.clone())
                                    } else {
                                        (
                                            self.connect_host_id.clone(),
                                            if self.connect_host_label.trim().is_empty() {
                                                "未指定设备".to_string()
                                            } else {
                                                self.connect_host_label.clone()
                                            },
                                        )
                                    };
                                self.show_new_term_drawer = false;
                                self.create_terminal_session(
                                    title, hid, hlbl, cwd, connected, actions,
                                );
                                self.set_toast(
                                    if connected {
                                        "已新建远端交互式终端"
                                    } else {
                                        "已创建终端会话，连接隧道后即可启动"
                                    },
                                    false,
                                );
                            }
                        });
                    });
                ui.add_space(10.0);
            }

            if self.terminal_sessions.is_empty() {
                card_frame(pal).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(240.0);
                    ui.vertical_centered(|ui| {
                        ui.add_space(56.0);
                        let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                        paint_icon(ui.painter(), ico_r, Icon::Terminal, pal.primary);
                        ui.add_space(10.0);
                        ui.label(semibold_text("尚未创建终端会话", 14.5, pal.text));
                        ui.add_space(4.0);
                        ui.label(regular_text(
                            "支持同时添加多个独立终端，点击任意终端卡片即可进入该终端独立交互。",
                            12.0,
                            pal.text_muted,
                        ));
                        ui.add_space(14.0);
                        if primary_icon_btn(ui, pal, Icon::Plus, "新建第一个终端", 32.0).clicked()
                        {
                            let (hid, hlbl) = if let Some((id, lbl, _)) = &self.tunnel_last_target {
                                (id.clone(), lbl.clone())
                            } else {
                                (
                                    self.connect_host_id.clone(),
                                    if self.connect_host_label.trim().is_empty() {
                                        "未指定设备".to_string()
                                    } else {
                                        self.connect_host_label.clone()
                                    },
                                )
                            };
                            self.create_terminal_session(
                                String::new(),
                                hid,
                                hlbl,
                                String::new(),
                                connected,
                                actions,
                            );
                        }
                    });
                });
            } else {
                let mut open_id: Option<u64> = None;
                let mut popout_id: Option<u64> = None;
                let mut remove_id: Option<u64> = None;
                type TerminalSummary = (u64, String, String, String, bool, bool, Option<String>);
                let summaries: Vec<TerminalSummary> = self
                    .terminal_sessions
                    .iter()
                    .map(|s| {
                        (
                            s.id,
                            s.title.clone(),
                            s.host_label.clone(),
                            s.cwd.clone(),
                            s.active,
                            self.is_terminal_popped_out(s.id),
                            s.status_note.clone(),
                        )
                    })
                    .collect();

                for (id, title, host_label, cwd, is_active, is_popped, note) in summaries {
                    let mut aux_btn_clicked = false;
                    let card_resp = Frame::new()
                        .fill(pal.bg_card)
                        .stroke(Stroke::new(
                            1.0,
                            if is_active || is_popped {
                                pal.primary_border
                            } else {
                                pal.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let (ico_bg, _) =
                                    ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                                ui.painter().rect_filled(
                                    ico_bg,
                                    CornerRadius::same(9),
                                    if is_active {
                                        pal.primary_soft
                                    } else {
                                        pal.bg_elevated
                                    },
                                );
                                paint_icon(
                                    ui.painter(),
                                    Rect::from_center_size(ico_bg.center(), Vec2::splat(17.0)),
                                    Icon::Terminal,
                                    if is_active {
                                        pal.primary
                                    } else {
                                        pal.text_muted
                                    },
                                );

                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        let title_text = semibold_text(&title, 13.5, pal.text);
                                        if NATIVE_WINDOW_CHROME {
                                            truncated_label(
                                                ui,
                                                title_text,
                                                &title,
                                                ui.available_width() - 404.0,
                                            );
                                        } else {
                                            ui.label(title_text);
                                        }
                                        if is_active {
                                            pill(ui, "运行中", pal.green_soft, pal.green);
                                        } else {
                                            pill(ui, "未启动", pal.bg_elevated, pal.text_muted);
                                        }
                                        if is_popped {
                                            pill(
                                                ui,
                                                "独立窗口",
                                                pal.primary_soft,
                                                pal.primary_fg_on_soft,
                                            );
                                        }
                                        if !host_label.trim().is_empty() {
                                            if NATIVE_WINDOW_CHROME {
                                                pill(
                                                    ui,
                                                    &truncate_chars(&host_label, 18),
                                                    pal.bg_elevated,
                                                    pal.text_secondary,
                                                );
                                            } else {
                                                pill(
                                                    ui,
                                                    &host_label,
                                                    pal.bg_elevated,
                                                    pal.text_secondary,
                                                );
                                            }
                                        }
                                    });
                                    let sub = if !cwd.trim().is_empty() {
                                        format!("目录：{cwd}")
                                    } else if let Some(n) = note {
                                        n
                                    } else {
                                        "点击卡片在应用内打开，或点右侧「独立窗口」弹出使用"
                                            .to_string()
                                    };
                                    let detail = regular_text(&sub, 11.5, pal.text_muted);
                                    if NATIVE_WINDOW_CHROME {
                                        truncated_label(
                                            ui,
                                            detail,
                                            &sub,
                                            ui.available_width() - 154.0,
                                        );
                                    } else {
                                        ui.label(detail);
                                    }
                                });

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (chev_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                    paint_icon(
                                        ui.painter(),
                                        chev_r,
                                        Icon::CaretRight,
                                        pal.text_muted,
                                    );

                                    if ui
                                        .add(
                                            egui::Button::new(medium_text(
                                                "关闭", 11.5, pal.red_fg,
                                            ))
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                        )
                                        .clicked()
                                    {
                                        aux_btn_clicked = true;
                                        remove_id = Some(id);
                                    }

                                    if secondary_icon_btn(
                                        ui,
                                        pal,
                                        Icon::PopOut,
                                        if is_popped {
                                            "切到窗口"
                                        } else {
                                            "独立窗口"
                                        },
                                        26.0,
                                    )
                                    .clicked()
                                    {
                                        aux_btn_clicked = true;
                                        popout_id = Some(id);
                                    }
                                });
                            });
                        })
                        .response
                        .interact(Sense::click());

                    if card_resp.hovered() {
                        ui.painter().rect_stroke(
                            card_resp.rect,
                            CornerRadius::same(12),
                            Stroke::new(1.2, pal.primary_border),
                            StrokeKind::Inside,
                        );
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if card_resp.clicked() && !aux_btn_clicked {
                        open_id = Some(id);
                    }
                    ui.add_space(8.0);
                }

                if let Some(id) = remove_id {
                    if self
                        .terminal_sessions
                        .iter()
                        .any(|s| s.id == id && s.active)
                    {
                        actions
                            .tunnel_cmds
                            .push(TunnelWorkspaceCmd::ClosePty { pty_id: id });
                    }
                    self.popout_terminals.retain(|_, w| w.pty_id != id);
                    self.terminal_sessions.retain(|s| s.id != id);
                    self.set_toast("已关闭终端", false);
                } else if let Some(id) = popout_id {
                    actions.popout_terminal_id = Some(id);
                } else if let Some(id) = open_id {
                    if self.is_terminal_popped_out(id) {
                        actions.dock_terminal_id = Some(id);
                    } else {
                        self.active_terminal_id = Some(id);
                    }
                    ui.ctx().request_repaint();
                }
            }
        } else {
            card_frame(pal).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let cmd_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.exec_command)
                            .desired_width((ui.available_width() - 230.0).max(180.0))
                            .hint_text("输入命令（如 git status / ls -la）"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.exec_cwd)
                            .desired_width(140.0)
                            .hint_text("工作目录（可选）"),
                    );
                    let enter =
                        cmd_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (enter
                        || ui
                            .add_enabled(connected && !self.exec_running, egui::Button::new("执行"))
                            .clicked())
                        && connected
                        && !self.exec_command.trim().is_empty()
                    {
                        self.exec_output.clear();
                        self.exec_last_exit = None;
                        self.exec_running = true;
                        let cwd = (!self.exec_cwd.trim().is_empty())
                            .then(|| self.exec_cwd.trim().to_string());
                        actions.tunnel_cmds.push(TunnelWorkspaceCmd::RunExec {
                            command: self.exec_command.trim().to_string(),
                            cwd,
                        });
                    }
                });
                if let Some(code) = self.exec_last_exit {
                    ui.add_space(6.0);
                    pill(
                        ui,
                        &format!("退出码 {code}"),
                        if code == 0 {
                            pal.green_soft
                        } else {
                            pal.red_soft
                        },
                        if code == 0 { pal.green } else { pal.red_fg },
                    );
                }
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .id_salt("exec_out_scroll")
                    .max_height(330.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.exec_output)
                                .code_editor()
                                .desired_width(f32::INFINITY)
                                .desired_rows(16),
                        );
                    });
            });
        }
    }

    /// Individual full-focus interactive terminal session view (entered by clicking a terminal card).
    fn build_single_terminal_detail_ui(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        active_id: u64,
        connected: bool,
        actions: &mut UiActions,
    ) {
        let siblings: Vec<(u64, String, bool)> = self
            .terminal_sessions
            .iter()
            .map(|s| (s.id, s.title.clone(), s.active))
            .collect();

        let mut switch_to: Option<u64> = None;
        let mut close_this = false;
        let mut create_another = false;

        // Top Bar: Back to terminal list + sibling quick pills + terminal controls
        let toolbar = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if secondary_icon_btn(ui, pal, Icon::ArrowLeft, "终端列表", 28.0).clicked() {
                self.active_terminal_id = None;
                return;
            }
            for (sid, stitle, sactive) in &siblings {
                let is_cur = *sid == active_id;
                let fill = if is_cur {
                    pal.primary_soft
                } else {
                    pal.bg_elevated
                };
                let stroke = if is_cur {
                    Stroke::new(1.0, pal.primary_border)
                } else {
                    Stroke::new(1.0, pal.border)
                };
                let fg = if is_cur {
                    pal.primary_fg_on_soft
                } else {
                    pal.text_secondary
                };
                let title = if NATIVE_WINDOW_CHROME {
                    truncate_chars(stitle, 20)
                } else {
                    stitle.clone()
                };
                let lbl = if *sactive {
                    format!("● {title}")
                } else {
                    title
                };
                if ui
                    .add(
                        egui::Button::new(medium_text(lbl, 11.5, fg))
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(7))
                            .min_size(Vec2::new(0.0, 26.0)),
                    )
                    .on_hover_text(stitle)
                    .clicked()
                    && !is_cur
                {
                    switch_to = Some(*sid);
                }
            }
            if secondary_icon_btn(ui, pal, Icon::Plus, "新建", 26.0).clicked() {
                create_another = true;
            }

            if NATIVE_WINDOW_CHROME && ui.available_width() < 300.0 {
                ui.end_row();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if danger_soft_btn(ui, pal, "移除", Vec2::new(52.0, 26.0)).clicked() {
                    close_this = true;
                }
                if secondary_icon_btn(ui, pal, Icon::PopOut, "独立窗口", 26.0)
                    .on_hover_text("弹出到独立终端窗口中操作")
                    .clicked()
                {
                    actions.popout_terminal_id = Some(active_id);
                }
                let is_active = self
                    .terminal_sessions
                    .iter()
                    .find(|s| s.id == active_id)
                    .is_some_and(|s| s.active);
                if is_active {
                    if ghost_btn(ui, pal, "停止").clicked() {
                        actions
                            .tunnel_cmds
                            .push(TunnelWorkspaceCmd::ClosePty { pty_id: active_id });
                    }
                    if ghost_btn(ui, pal, "清屏").clicked() {
                        if let Some(s) = self
                            .terminal_sessions
                            .iter_mut()
                            .find(|s| s.id == active_id)
                        {
                            s.vt100.clear();
                        }
                    }
                    if secondary_btn(ui, pal, "Ctrl+C", Vec2::new(58.0, 26.0)).clicked() {
                        actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                            pty_id: active_id,
                            data: vec![0x03],
                        });
                    }
                } else if primary_btn_enabled(ui, pal, connected, "启动终端", Vec2::new(80.0, 26.0))
                    .clicked()
                {
                    if let Some(s) = self
                        .terminal_sessions
                        .iter_mut()
                        .find(|s| s.id == active_id)
                    {
                        s.vt100.clear();
                        let (cols, rows) = s.vt100.size();
                        let cwd = (!s.cwd.trim().is_empty()).then(|| s.cwd.trim().to_string());
                        s.status_note = Some("正在启动终端…".into());
                        actions.tunnel_cmds.push(TunnelWorkspaceCmd::OpenPty {
                            pty_id: active_id,
                            cols,
                            rows,
                            cwd,
                        });
                    }
                }
            });
        };
        if NATIVE_WINDOW_CHROME {
            ui.horizontal_wrapped(toolbar);
        } else {
            ui.horizontal(toolbar);
        }

        if create_another {
            let (hid, hlbl) = if let Some((id, lbl, _)) = &self.tunnel_last_target {
                (id.clone(), lbl.clone())
            } else {
                (
                    self.connect_host_id.clone(),
                    self.connect_host_label.clone(),
                )
            };
            self.create_terminal_session(
                String::new(),
                hid,
                hlbl,
                String::new(),
                connected,
                actions,
            );
            self.set_toast("已新建独立终端", false);
            return;
        }
        if let Some(next_id) = switch_to {
            self.active_terminal_id = Some(next_id);
            return;
        }
        if close_this {
            if self
                .terminal_sessions
                .iter()
                .any(|s| s.id == active_id && s.active)
            {
                actions
                    .tunnel_cmds
                    .push(TunnelWorkspaceCmd::ClosePty { pty_id: active_id });
            }
            self.terminal_sessions.retain(|s| s.id != active_id);
            self.active_terminal_id = None;
            self.set_toast("已移除终端会话", false);
            return;
        }

        ui.add_space(8.0);

        let Some(sess) = self
            .terminal_sessions
            .iter_mut()
            .find(|s| s.id == active_id)
        else {
            self.active_terminal_id = None;
            return;
        };

        let term_frame = Frame::new()
            .fill(pal.term_bg)
            .stroke(Stroke::new(
                1.0,
                if sess.direct_focus {
                    pal.primary
                } else {
                    pal.border
                },
            ))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(14));
        let resp = term_frame
            .show(ui, |ui| {
                ui.set_min_height(390.0);
                ui.set_width(ui.available_width());
                if !sess.active && !connected {
                    ui.vertical_centered(|ui| {
                        ui.add_space(145.0);
                        ui.label(semibold_text(
                            "尚未连接设备",
                            13.5,
                            Color32::from_rgb(186, 198, 216),
                        ));
                        ui.add_space(4.0);
                        ui.label(regular_text(
                            "请先点击右上角「连接设备」，再点击「启动终端」即可使用",
                            11.5,
                            Color32::from_rgb(130, 144, 166),
                        ));
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(("vt100_term_scroll", sess.id))
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .min_scrolled_height(380.0)
                        .max_height(430.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            sess.vt100.show_in_ui(ui, 12.5, sess.active);
                        });
                }
            })
            .response
            .interact(Sense::click());
        if resp.clicked() {
            sess.direct_focus = true;
        }
        if sess.active && sess.direct_focus && !ui.ctx().egui_wants_keyboard_input() {
            let events = ui.ctx().input(|i| i.events.clone());
            for ev in events {
                match ev {
                    egui::Event::Text(text) if !text.is_empty() => {
                        actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                            pty_id: sess.id,
                            data: text.into_bytes(),
                        });
                    }
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if let Some(bytes) = encode_egui_key_for_pty(key, modifiers) {
                            actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                                pty_id: sess.id,
                                data: bytes,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let line_resp = ui.add(
                egui::TextEdit::singleline(&mut sess.input_line)
                    .desired_width((ui.available_width() - 62.0).max(160.0))
                    .hint_text("输入命令按回车发送，或点击终端区域直接输入"),
            );
            if line_resp.gained_focus() {
                sess.direct_focus = false;
            }
            let enter = line_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (enter
                || ui
                    .add_enabled(
                        sess.active,
                        egui::Button::new("发送").min_size(Vec2::new(54.0, 28.0)),
                    )
                    .clicked())
                && sess.active
            {
                let mut payload = std::mem::take(&mut sess.input_line).into_bytes();
                payload.push(b'\r');
                actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                    pty_id: sess.id,
                    data: payload,
                });
                line_resp.request_focus();
            }
        });
    }

    /// Standalone OS pop-out terminal window UI (shares the exact live PTY session with inline mode).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_popout_terminal_window_ui(
        &mut self,
        ui: &mut egui::Ui,
        pty_id: u64,
        is_maximized: bool,
        actions: &mut UiActions,
        win_drag: &mut bool,
        win_min: &mut bool,
        win_max: &mut bool,
        win_close: &mut bool,
        dock_back: &mut bool,
    ) {
        let pal = self.palette;
        let connected = self.tunnel_info.is_some();
        let meta = self
            .terminal_sessions
            .iter()
            .find(|s| s.id == pty_id)
            .map(|s| (s.title.clone(), s.host_label.clone(), s.active));
        let Some((title, host_label, is_active)) = meta else {
            *win_close = true;
            return;
        };

        // Custom 36px frameless chrome bar matching main AetherDesk window
        egui::Panel::top(("aether_popout_term_chrome", pty_id))
            .resizable(false)
            .exact_size(DASHBOARD_CHROME_HEIGHT_PT)
            .frame(
                Frame::new()
                    .fill(pal.bg_chrome)
                    .stroke(Stroke::new(1.0, pal.border))
                    .inner_margin(Margin {
                        left: 12,
                        right: if NATIVE_WINDOW_CHROME { 12 } else { 0 },
                        top: 0,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::Terminal, pal.primary);
                    if !NATIVE_WINDOW_CHROME {
                        ui.label(semibold_text(&title, 13.0, pal.text));
                        if !host_label.trim().is_empty() {
                            pill(ui, &host_label, pal.bg_elevated, pal.text_secondary);
                        }
                    }

                    if is_active {
                        pill(ui, "运行中", pal.green_soft, pal.green);
                    } else {
                        pill(ui, "未启动", pal.bg_elevated, pal.text_muted);
                    }

                    if !NATIVE_WINDOW_CHROME {
                        let right_cluster_w = 340.0;
                        let drag_w = (ui.available_width() - right_cluster_w).max(20.0);
                        let (_, drag_resp) = ui.allocate_exact_size(
                            Vec2::new(drag_w, DASHBOARD_CHROME_HEIGHT_PT),
                            Sense::click_and_drag(),
                        );
                        if drag_resp.double_clicked() {
                            *win_max = true;
                        } else if drag_resp.drag_started() {
                            *win_drag = true;
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if !NATIVE_WINDOW_CHROME {
                            if paint_win_ctrl_btn(
                                ui,
                                &pal,
                                WinCtrlKind::Close,
                                "关闭独立窗口（保留会话）",
                                DASHBOARD_CHROME_HEIGHT_PT,
                            )
                            .clicked()
                            {
                                *win_close = true;
                            }
                            if paint_win_ctrl_btn(
                                ui,
                                &pal,
                                WinCtrlKind::MaximizeRestore(is_maximized),
                                if is_maximized { "还原" } else { "最大化" },
                                DASHBOARD_CHROME_HEIGHT_PT,
                            )
                            .clicked()
                            {
                                *win_max = true;
                            }
                            if paint_win_ctrl_btn(
                                ui,
                                &pal,
                                WinCtrlKind::Minimize,
                                "最小化",
                                DASHBOARD_CHROME_HEIGHT_PT,
                            )
                            .clicked()
                            {
                                *win_min = true;
                            }
                        }

                        ui.add_space(6.0);
                        if secondary_icon_btn(ui, &pal, Icon::DockIn, "嵌入应用内", 24.0).clicked()
                        {
                            *dock_back = true;
                        }
                        ui.add_space(6.0);
                        if is_active {
                            if ghost_btn(ui, &pal, "清屏").clicked() {
                                if let Some(s) =
                                    self.terminal_sessions.iter_mut().find(|s| s.id == pty_id)
                                {
                                    s.vt100.clear();
                                }
                            }
                            if secondary_btn(ui, &pal, "Ctrl+C", Vec2::new(56.0, 24.0)).clicked() {
                                actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                                    pty_id,
                                    data: vec![0x03],
                                });
                            }
                        } else if primary_btn_enabled(
                            ui,
                            &pal,
                            connected,
                            "启动终端",
                            Vec2::new(72.0, 24.0),
                        )
                        .clicked()
                        {
                            if let Some(s) =
                                self.terminal_sessions.iter_mut().find(|s| s.id == pty_id)
                            {
                                s.vt100.clear();
                                let (cols, rows) = s.vt100.size();
                                let cwd =
                                    (!s.cwd.trim().is_empty()).then(|| s.cwd.trim().to_string());
                                actions.tunnel_cmds.push(TunnelWorkspaceCmd::OpenPty {
                                    pty_id,
                                    cols,
                                    rows,
                                    cwd,
                                });
                            }
                        }
                    });
                });
            });

        // Bottom command bar pinned cleanly to the bottom of the pop-out terminal window
        egui::Panel::bottom(("aether_popout_term_input", pty_id))
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(pal.term_bg)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                let Some(sess) = self.terminal_sessions.iter_mut().find(|s| s.id == pty_id) else {
                    return;
                };
                ui.horizontal(|ui| {
                    let line_resp = ui.add(
                        egui::TextEdit::singleline(&mut sess.input_line)
                            .desired_width((ui.available_width() - 62.0).max(160.0))
                            .hint_text("输入命令按回车发送，或点击上方直接输入"),
                    );
                    if line_resp.gained_focus() {
                        sess.direct_focus = false;
                    }
                    let enter =
                        line_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (enter
                        || ui
                            .add_enabled(
                                sess.active,
                                egui::Button::new("发送").min_size(Vec2::new(54.0, 28.0)),
                            )
                            .clicked())
                        && sess.active
                    {
                        let mut payload = std::mem::take(&mut sess.input_line).into_bytes();
                        payload.push(b'\r');
                        actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                            pty_id,
                            data: payload,
                        });
                        line_resp.request_focus();
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(pal.term_bg)
                    .inner_margin(Margin::same(12)),
            )
            .show(ui, |ui| {
                let Some(sess) = self.terminal_sessions.iter_mut().find(|s| s.id == pty_id) else {
                    return;
                };
                let body_h = ui.available_height().max(180.0);
                let resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), body_h),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_min_height(body_h);
                            if !sess.active && !connected {
                                ui.vertical_centered(|ui| {
                                    ui.add_space((body_h * 0.38).max(40.0));
                                    ui.label(semibold_text(
                                        "尚未连接设备",
                                        14.0,
                                        Color32::from_rgb(186, 198, 216),
                                    ));
                                    ui.add_space(4.0);
                                    ui.label(regular_text(
                                        "请在主窗口连接设备后，点击右上角「启动终端」",
                                        11.5,
                                        Color32::from_rgb(130, 144, 166),
                                    ));
                                });
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt(("popout_vt100_scroll", pty_id))
                                    .stick_to_bottom(true)
                                    .auto_shrink([false, false])
                                    .min_scrolled_height(body_h)
                                    .max_height(body_h)
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        sess.vt100.show_in_ui(ui, 13.0, sess.active);
                                    });
                            }
                        },
                    )
                    .response
                    .interact(Sense::click());
                if resp.clicked() {
                    sess.direct_focus = true;
                }
                if sess.active && sess.direct_focus && !ui.ctx().egui_wants_keyboard_input() {
                    let events = ui.ctx().input(|i| i.events.clone());
                    for ev in events {
                        match ev {
                            egui::Event::Text(text) if !text.is_empty() => {
                                actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                                    pty_id,
                                    data: text.into_bytes(),
                                });
                            }
                            egui::Event::Key {
                                key,
                                pressed: true,
                                modifiers,
                                ..
                            } => {
                                if let Some(bytes) = encode_egui_key_for_pty(key, modifiers) {
                                    actions.tunnel_cmds.push(TunnelWorkspaceCmd::PtyInput {
                                        pty_id,
                                        data: bytes,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
            });

        let ctx = ui.ctx().clone();
        paint_window_frame_border(&ctx, &pal, !is_maximized);
    }

    fn build_workspace_ports_ui(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let connected = self.tunnel_info.is_some();

        // If a specific port forward rule is selected, render its dedicated single-rule configuration page
        if let Some(sel_id) = self.selected_forward_id.clone() {
            if self.config.saved_forwards.iter().any(|f| f.id == sel_id) {
                self.build_single_forward_detail_ui(ui, pal, &sel_id, connected, actions);
                return;
            } else {
                self.selected_forward_id = None;
            }
        }

        // Compact SOCKS5 Proxy Card
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_icon(ui.painter(), ico_r, Icon::Globe, pal.primary);
                        ui.label(semibold_text("SOCKS5 动态代理", 13.5, pal.text));
                        if let Some(addr) = &self.socks5_active_addr {
                            pill(ui, &format!("运行中 {addr}"), pal.green_soft, pal.green);
                        }
                    });
                    ui.label(regular_text(
                        "通过远端主机安全访问对端内网服务",
                        11.5,
                        pal.text_muted,
                    ));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.socks5_active_addr.is_some() {
                        if danger_soft_btn(ui, pal, "停止", Vec2::new(62.0, 28.0)).clicked() {
                            actions.tunnel_cmds.push(TunnelWorkspaceCmd::StopSocks5);
                        }
                    } else if primary_btn_enabled(
                        ui,
                        pal,
                        connected,
                        "启动代理",
                        Vec2::new(76.0, 28.0),
                    )
                    .clicked()
                    {
                        let port = self.config.socks5_bind_port.max(1024);
                        let bind = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                        actions
                            .tunnel_cmds
                            .push(TunnelWorkspaceCmd::StartSocks5(bind));
                    }
                    ui.add(
                        egui::DragValue::new(&mut self.config.socks5_bind_port).range(1024..=65535),
                    );
                    ui.label(mono_text("127.0.0.1:", 11.5, pal.text_muted));
                });
            });
        });

        ui.add_space(12.0);

        // Multi-Port-Forward List Header
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(semibold_text(
                    format!("端口映射配置 ({})", self.config.saved_forwards.len()),
                    14.5,
                    pal.text,
                ));
                ui.label(regular_text(
                    "支持配置多条正向/反向端口映射，点击任意规则卡片即可进入独立配置页",
                    11.5,
                    pal.text_muted,
                ));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_icon_btn(ui, pal, Icon::Plus, "添加端口映射", 30.0).clicked() {
                    let seq = self.next_forward_rule_id;
                    self.next_forward_rule_id += 1;
                    let new_id = format!("fwd-{seq}-{}", self.config.saved_forwards.len() + 1);
                    let default_port =
                        3000u16.saturating_add(self.config.saved_forwards.len() as u16);
                    self.config.saved_forwards.push(SavedForwardTemplate {
                        id: new_id.clone(),
                        label: format!("端口映射 #{}", self.config.saved_forwards.len() + 1),
                        target_host_id: self.connect_host_id.clone(),
                        target_host_label: self.connect_host_label.clone(),
                        is_reverse: false,
                        local_bind: "127.0.0.1".to_string(),
                        local_port: default_port,
                        remote_host: "127.0.0.1".to_string(),
                        remote_port: default_port,
                        auto_start: false,
                        extra_fields: Default::default(),
                    });
                    actions.save_config = true;
                    self.selected_forward_id = Some(new_id);
                    self.set_toast("已创建新端口映射配置", false);
                }
            });
        });

        ui.add_space(10.0);

        if self.config.saved_forwards.is_empty() {
            card_frame(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(180.0);
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::ArrowsLeftRight, pal.primary);
                    ui.add_space(8.0);
                    ui.label(semibold_text("暂无端口映射规则", 14.0, pal.text));
                    ui.add_space(4.0);
                    ui.label(regular_text(
                        "点击右上角「添加端口映射」即可创建多个独立映射规则，支持正向拉取与反向共享。",
                        12.0,
                        pal.text_muted,
                    ));
                });
            });
            return;
        }

        let mut open_rule_id: Option<String> = None;
        let mut toggle_start: Option<SavedForwardTemplate> = None;
        let mut toggle_stop_rule: Option<(String, u64)> = None;

        for tpl in self.config.saved_forwards.clone() {
            let live_rule_id = self.active_forward_map.get(&tpl.id).copied();
            let is_running =
                live_rule_id.is_some_and(|rid| self.tunnel_forwards.iter().any(|f| f.id == rid));
            let dir_txt = if tpl.is_reverse { "反向" } else { "正向" };
            let route_txt = if tpl.is_reverse {
                format!(
                    "远端 127.0.0.1:{} -> 本机 {}:{}",
                    tpl.remote_port, tpl.local_bind, tpl.local_port
                )
            } else {
                format!(
                    "本机 {}:{} -> 远端 {}:{}",
                    tpl.local_bind, tpl.local_port, tpl.remote_host, tpl.remote_port
                )
            };

            let mut action_btn_clicked = false;
            let card_resp = Frame::new()
                .fill(pal.bg_card)
                .stroke(Stroke::new(
                    1.0,
                    if is_running {
                        pal.primary_border
                    } else {
                        pal.border
                    },
                ))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (ico_bg, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                        ui.painter().rect_filled(
                            ico_bg,
                            CornerRadius::same(9),
                            if is_running {
                                pal.green_soft
                            } else {
                                pal.bg_elevated
                            },
                        );
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(ico_bg.center(), Vec2::splat(17.0)),
                            Icon::ArrowsLeftRight,
                            if is_running {
                                pal.green
                            } else {
                                pal.text_muted
                            },
                        );

                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let title = semibold_text(&tpl.label, 13.5, pal.text);
                                if NATIVE_WINDOW_CHROME {
                                    truncated_label(
                                        ui,
                                        title,
                                        &tpl.label,
                                        ui.available_width() - 292.0,
                                    );
                                } else {
                                    ui.label(title);
                                }
                                pill(
                                    ui,
                                    dir_txt,
                                    if tpl.is_reverse {
                                        pal.amber_soft
                                    } else {
                                        pal.primary_soft
                                    },
                                    if tpl.is_reverse {
                                        pal.amber
                                    } else {
                                        pal.primary_fg_on_soft
                                    },
                                );
                                if is_running {
                                    pill(ui, "运行中", pal.green_soft, pal.green);
                                } else {
                                    pill(ui, "未启动", pal.bg_elevated, pal.text_muted);
                                }
                                if tpl.auto_start {
                                    pill(ui, "连入自启", pal.bg_elevated, pal.text_secondary);
                                }
                                if !tpl.target_host_label.trim().is_empty() {
                                    pill(
                                        ui,
                                        &if NATIVE_WINDOW_CHROME {
                                            truncate_chars(&tpl.target_host_label, 22)
                                        } else {
                                            tpl.target_host_label.clone()
                                        },
                                        pal.bg_elevated,
                                        pal.text_muted,
                                    );
                                }
                            });
                            ui.label(mono_text(route_txt, 11.5, pal.text_secondary));
                        });

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (chev_r, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_icon(ui.painter(), chev_r, Icon::CaretRight, pal.text_muted);

                            if is_running {
                                if danger_soft_btn(ui, pal, "停止", Vec2::new(56.0, 26.0)).clicked()
                                {
                                    action_btn_clicked = true;
                                    if let Some(rid) = live_rule_id {
                                        toggle_stop_rule = Some((tpl.id.clone(), rid));
                                    }
                                }
                            } else if primary_btn_enabled(
                                ui,
                                pal,
                                connected,
                                "启动",
                                Vec2::new(56.0, 26.0),
                            )
                            .clicked()
                            {
                                action_btn_clicked = true;
                                toggle_start = Some(tpl.clone());
                            }
                        });
                    });
                })
                .response
                .interact(Sense::click());

            if card_resp.hovered() {
                ui.painter().rect_stroke(
                    card_resp.rect,
                    CornerRadius::same(12),
                    Stroke::new(1.2, pal.primary_border),
                    StrokeKind::Inside,
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if card_resp.clicked() && !action_btn_clicked {
                open_rule_id = Some(tpl.id.clone());
            }
            ui.add_space(8.0);
        }

        if let Some((tpl_id, rid)) = toggle_stop_rule {
            self.active_forward_map.remove(&tpl_id);
            actions
                .tunnel_cmds
                .push(TunnelWorkspaceCmd::RemoveForward(rid));
            self.set_toast("已停止端口映射", false);
        }
        if let Some(tpl) = toggle_start {
            self.start_forward_template(&tpl, actions);
        }
        if let Some(id) = open_rule_id {
            self.selected_forward_id = Some(id);
            ui.ctx().request_repaint();
        }
    }

    fn start_forward_template(&mut self, tpl: &SavedForwardTemplate, actions: &mut UiActions) {
        let rule_id = self.next_forward_rule_id;
        self.next_forward_rule_id += 1;
        self.active_forward_map.insert(tpl.id.clone(), rule_id);
        let cmd = if tpl.is_reverse {
            let local_target = format!("{}:{}", tpl.local_bind.trim(), tpl.local_port)
                .parse()
                .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], tpl.local_port)));
            TunnelWorkspaceCmd::AddReverseForward {
                rule_id,
                remote_port: tpl.remote_port,
                local_target,
            }
        } else {
            let listen_addr = format!("{}:{}", tpl.local_bind.trim(), tpl.local_port)
                .parse()
                .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], tpl.local_port)));
            TunnelWorkspaceCmd::AddLocalForward {
                rule_id,
                listen_addr,
                target_host: tpl.remote_host.trim().to_string(),
                target_port: tpl.remote_port,
            }
        };
        self.tunnel_saved_forwards.push(cmd.clone());
        actions.tunnel_cmds.push(cmd);
    }

    /// Dedicated single port-forward rule configuration page (entered by clicking a rule card).
    fn build_single_forward_detail_ui(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        rule_id_str: &str,
        connected: bool,
        actions: &mut UiActions,
    ) {
        let Some(idx) = self
            .config
            .saved_forwards
            .iter()
            .position(|f| f.id == rule_id_str)
        else {
            self.selected_forward_id = None;
            return;
        };

        let live_rid = self.active_forward_map.get(rule_id_str).copied();
        let is_running =
            live_rid.is_some_and(|rid| self.tunnel_forwards.iter().any(|f| f.id == rid));
        let title_snapshot = self.config.saved_forwards[idx].label.clone();

        let mut go_back = false;
        let mut delete_this = false;
        let mut start_this = false;
        let mut stop_this = false;
        let mut changed = false;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if secondary_icon_btn(ui, pal, Icon::ArrowLeft, "映射列表", 28.0).clicked() {
                go_back = true;
            }
            ui.label(semibold_text(&title_snapshot, 16.0, pal.text));
            if is_running {
                pill(ui, "运行中", pal.green_soft, pal.green);
            } else {
                pill(ui, "未启动", pal.bg_elevated, pal.text_muted);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if danger_soft_btn(ui, pal, "删除配置", Vec2::new(76.0, 28.0)).clicked() {
                    delete_this = true;
                }
                if is_running {
                    if secondary_icon_btn(ui, pal, Icon::Stop, "停止映射", 28.0).clicked() {
                        stop_this = true;
                    }
                } else if primary_btn_enabled(ui, pal, connected, "立即启动", Vec2::new(82.0, 28.0))
                    .clicked()
                {
                    start_this = true;
                }
            });
        });

        ui.add_space(12.0);

        let saved_hosts_list = self.config.saved_hosts.clone();
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let tpl = &mut self.config.saved_forwards[idx];

            egui::Grid::new("single_forward_cfg_grid")
                .num_columns(2)
                .spacing([18.0, 12.0])
                .show(ui, |ui| {
                    ui.label(medium_text("规则名称", 12.5, pal.text_secondary));
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut tpl.label)
                                .desired_width(300.0)
                                .hint_text("例如：Web 前端 3000 / 数据库 5432"),
                        )
                        .changed();
                    ui.end_row();

                    ui.label(medium_text("关联设备", 12.5, pal.text_secondary));
                    let sel_dev = if tpl.target_host_label.trim().is_empty() {
                        "任意已连接隧道设备".to_string()
                    } else {
                        tpl.target_host_label.clone()
                    };
                    egui::ComboBox::from_id_salt(("fwd_dev_pick", &tpl.id))
                        .selected_text(sel_dev)
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    tpl.target_host_id.is_empty(),
                                    "任意已连接隧道设备",
                                )
                                .clicked()
                            {
                                tpl.target_host_id.clear();
                                tpl.target_host_label.clear();
                                changed = true;
                            }
                            for h in &saved_hosts_list {
                                if ui
                                    .selectable_label(
                                        tpl.target_host_id.eq_ignore_ascii_case(&h.id),
                                        &h.label,
                                    )
                                    .clicked()
                                {
                                    tpl.target_host_id = h.id.clone();
                                    tpl.target_host_label = h.label.clone();
                                    changed = true;
                                }
                            }
                        });
                    ui.end_row();

                    ui.label(medium_text("映射方向", 12.5, pal.text_secondary));
                    let mut dir = if tpl.is_reverse {
                        GuiForwardKind::Reverse
                    } else {
                        GuiForwardKind::Local
                    };
                    if segmented_tabs(
                        ui,
                        pal,
                        &mut dir,
                        &[
                            (GuiForwardKind::Local, "访问远端（本机 → 远端）"),
                            (GuiForwardKind::Reverse, "共享本机（远端 → 本机）"),
                        ],
                    ) {
                        tpl.is_reverse = dir == GuiForwardKind::Reverse;
                        changed = true;
                    }
                    ui.end_row();

                    ui.label(medium_text(
                        if tpl.is_reverse {
                            "本机目标服务"
                        } else {
                            "本机监听地址"
                        },
                        12.5,
                        pal.text_secondary,
                    ));
                    ui.horizontal(|ui| {
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut tpl.local_bind)
                                    .desired_width(140.0),
                            )
                            .changed();
                        ui.label(mono_text(":", 12.5, pal.text_muted));
                        changed |= ui
                            .add(egui::DragValue::new(&mut tpl.local_port).range(1..=65535))
                            .changed();
                    });
                    ui.end_row();

                    ui.label(medium_text(
                        if tpl.is_reverse {
                            "远端监听端口"
                        } else {
                            "远端目标地址"
                        },
                        12.5,
                        pal.text_secondary,
                    ));
                    ui.horizontal(|ui| {
                        if !tpl.is_reverse {
                            changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut tpl.remote_host)
                                        .desired_width(140.0),
                                )
                                .changed();
                            ui.label(mono_text(":", 12.5, pal.text_muted));
                        } else {
                            ui.label(mono_text("127.0.0.1 :", 12.0, pal.text_muted));
                        }
                        changed |= ui
                            .add(egui::DragValue::new(&mut tpl.remote_port).range(1..=65535))
                            .changed();
                    });
                    ui.end_row();
                });

            subtle_divider(ui, pal);
            let tpl = &mut self.config.saved_forwards[idx];
            changed |= setting_toggle_row(
                ui,
                pal,
                "连接设备时自动开启",
                Some("下次连上这台设备时自动启用这条映射"),
                &mut tpl.auto_start,
                false,
            );

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if primary_btn(ui, pal, "保存配置", Vec2::new(88.0, 30.0)).clicked() {
                    actions.save_config = true;
                    self.set_toast("端口映射配置已保存", false);
                }
                if !connected {
                    ui.label(regular_text(
                        "提示：请先在右上角点击「连接设备」后再启动映射",
                        11.5,
                        pal.text_muted,
                    ));
                }
            });
        });

        if changed {
            actions.save_config = true;
        }
        if stop_this {
            if let Some(rid) = live_rid {
                self.active_forward_map.remove(rule_id_str);
                actions
                    .tunnel_cmds
                    .push(TunnelWorkspaceCmd::RemoveForward(rid));
                self.set_toast("已停止该端口映射", false);
            }
        }
        if start_this {
            let tpl = self.config.saved_forwards[idx].clone();
            self.start_forward_template(&tpl, actions);
        }
        if delete_this {
            if let Some(rid) = live_rid {
                self.active_forward_map.remove(rule_id_str);
                actions
                    .tunnel_cmds
                    .push(TunnelWorkspaceCmd::RemoveForward(rid));
            }
            self.config.saved_forwards.remove(idx);
            self.selected_forward_id = None;
            actions.save_config = true;
            self.set_toast("已删除端口映射配置", false);
            return;
        }
        if go_back {
            self.selected_forward_id = None;
        }
    }

    fn build_workspace_files_ui(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let connected = self.tunnel_info.is_some();
        // Reading the macOS Desktop can block on a file-access prompt until the user responds.
        actions.refresh_local_fs |= self.local_fs_initial_refresh;

        // Active transfer progress bar (when uploading / downloading)
        if let Some((lbl, done, total)) = &self.file_progress {
            card_frame(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let frac = if *total == 0 {
                    1.0
                } else {
                    (*done as f32) / (*total as f32)
                };
                ui.add(egui::ProgressBar::new(frac).text(format!(
                    "{lbl} ({}/{})",
                    format_bytes_human(*done),
                    format_bytes_human(*total)
                )));
            });
            ui.add_space(10.0);
        }

        // Compute file & directory counts for both sides
        let local_files_cnt = self.local_fs_entries.iter().filter(|e| !e.is_dir).count();
        let local_dirs_cnt = self.local_fs_entries.iter().filter(|e| e.is_dir).count();
        let remote_files_cnt = self.fs_entries.iter().filter(|e| !e.is_dir).count();
        let remote_dirs_cnt = self.fs_entries.iter().filter(|e| e.is_dir).count();

        let avail_w = ui.available_width();
        let shuttle_w = 88.0_f32;
        let pane_gap = 10.0_f32;
        let pane_w = ((avail_w - shuttle_w - pane_gap * 2.0) * 0.5).max(240.0);
        let list_h = if NATIVE_WINDOW_CHROME {
            // Leave room for the page heading, path controls and transfer status at compact heights.
            (ui.clip_rect().bottom() - ui.cursor().top() - 112.0).clamp(224.0, 460.0)
        } else {
            370.0
        };

        let mut upload_pair: Option<(PathBuf, String)> = None;
        let mut download_pair: Option<(String, PathBuf)> = None;
        let mut remote_pane_rect = Rect::NOTHING;
        let mut hovered_remote_subdir: Option<String> = None;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = pane_gap;

            // =================================================================
            // LEFT PANE: Local Machine Files
            // =================================================================
            ui.allocate_ui_with_layout(
                Vec2::new(pane_w, list_h + 110.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    card_frame(pal).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // Header + Local File Counts
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (ico_r, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_icon(ui.painter(), ico_r, Icon::Laptop, pal.primary);
                            ui.label(semibold_text("本机文件", 13.5, pal.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                pill(
                                    ui,
                                    &format!("{local_files_cnt} 文件 · {local_dirs_cnt} 文件夹"),
                                    pal.bg_elevated,
                                    pal.text_secondary,
                                );
                            });
                        });
                        ui.add_space(8.0);

                        // Local Path Navigation Bar
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if secondary_icon_btn(ui, pal, Icon::ArrowLeft, "", 26.0)
                                .on_hover_text("返回上一级")
                                .clicked()
                            {
                                if let Some(parent) = self.local_fs_path.parent() {
                                    self.local_fs_path = parent.to_path_buf();
                                    actions.refresh_local_fs = true;
                                }
                            }
                            if secondary_icon_btn(ui, pal, Icon::House, "", 26.0)
                                .on_hover_text("回到桌面 / 主目录")
                                .clicked()
                            {
                                self.local_fs_path = crate::default_local_fs_dir();
                                actions.refresh_local_fs = true;
                            }
                            let path_w = (ui.available_width() - 36.0).max(80.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.local_fs_path_input)
                                    .desired_width(path_w),
                            );
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                let cand = PathBuf::from(self.local_fs_path_input.trim());
                                if cand.is_dir() {
                                    self.local_fs_path = cand;
                                    actions.refresh_local_fs = true;
                                } else {
                                    self.set_toast("本地路径不存在或不是文件夹", true);
                                }
                            }
                            if secondary_icon_btn(ui, pal, Icon::Refresh, "", 26.0)
                                .on_hover_text("刷新本机目录")
                                .clicked()
                            {
                                actions.refresh_local_fs = true;
                            }
                        });

                        ui.add_space(8.0);

                        // Local File List (supports double-click folder, click select, drag to right pane!)
                        let local_entries = self.local_fs_entries.clone();
                        let mut nav_local_dir: Option<PathBuf> = None;
                        egui::ScrollArea::vertical()
                            .id_salt("local_fs_shuttle_scroll")
                            .auto_shrink([false, false])
                            .min_scrolled_height(list_h)
                            .max_height(list_h)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if local_entries.is_empty() {
                                    ui.add_space(40.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(regular_text("此文件夹为空", 12.0, pal.text_muted));
                                    });
                                } else {
                                    for entry in &local_entries {
                                        let selected = self
                                            .local_fs_selected
                                            .as_ref()
                                            .is_some_and(|p| p == &entry.path);
                                        let row_bg = if selected {
                                            pal.primary_soft
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        let row_border = if selected {
                                            Stroke::new(1.0, pal.primary_border)
                                        } else {
                                            Stroke::NONE
                                        };
                                        let resp = Frame::new()
                                            .fill(row_bg)
                                            .stroke(row_border)
                                            .corner_radius(CornerRadius::same(7))
                                            .inner_margin(Margin::symmetric(8, 5))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    let (ico_r, _) = ui.allocate_exact_size(
                                                        Vec2::splat(15.0),
                                                        Sense::hover(),
                                                    );
                                                    paint_icon(
                                                        ui.painter(),
                                                        ico_r,
                                                        if entry.is_dir {
                                                            Icon::Folder
                                                        } else {
                                                            Icon::File
                                                        },
                                                        if entry.is_dir {
                                                            pal.primary
                                                        } else {
                                                            pal.text_muted
                                                        },
                                                    );
                                                    ui.add(
                                                        egui::Label::new(medium_text(
                                                            &entry.name,
                                                            12.0,
                                                            pal.text,
                                                        ))
                                                        .truncate(),
                                                    );
                                                    if !entry.is_dir {
                                                        ui.with_layout(
                                                            Layout::right_to_left(Align::Center),
                                                            |ui| {
                                                                ui.label(mono_text(
                                                                    format_bytes_human(
                                                                        entry.size_bytes,
                                                                    ),
                                                                    10.5,
                                                                    pal.text_muted,
                                                                ));
                                                            },
                                                        );
                                                    }
                                                });
                                            })
                                            .response
                                            .interact(Sense::click_and_drag());

                                        if resp.hovered() && !selected {
                                            ui.painter().rect_filled(
                                                resp.rect,
                                                CornerRadius::same(7),
                                                pal.hud_hover,
                                            );
                                        }
                                        if resp.double_clicked() && entry.is_dir {
                                            nav_local_dir = Some(entry.path.clone());
                                        } else if resp.clicked() {
                                            self.local_fs_selected = Some(entry.path.clone());
                                        }
                                        if resp.drag_started() && !entry.is_dir {
                                            self.local_fs_selected = Some(entry.path.clone());
                                            self.dragging_local_file = Some(entry.path.clone());
                                        }
                                    }
                                }
                            });
                        if let Some(d) = nav_local_dir {
                            self.local_fs_path = d;
                            self.local_fs_selected = None;
                            actions.refresh_local_fs = true;
                        }
                    });
                },
            );

            // =================================================================
            // CENTER SHUTTLE CONTROLS
            // =================================================================
            ui.allocate_ui_with_layout(
                Vec2::new(shuttle_w, list_h + 110.0),
                Layout::top_down(Align::Center),
                |ui| {
                    ui.add_space(150.0);
                    let can_upload = connected
                        && self
                            .local_fs_selected
                            .as_ref()
                            .is_some_and(|p| p.is_file());
                    if primary_btn_enabled(ui, pal, can_upload, "上传 →", Vec2::new(78.0, 32.0))
                        .on_hover_text("把左侧选中的本机文件上传到右侧远端目录")
                        .clicked()
                    {
                        if let Some(lp) = self.local_fs_selected.clone() {
                            if let Some(name) = lp.file_name() {
                                let remote_dest = format!(
                                    "{}/{}",
                                    self.fs_current_path.trim_end_matches(['/', '\\']),
                                    name.to_string_lossy()
                                );
                                upload_pair = Some((lp, remote_dest));
                            }
                        }
                    }

                    ui.add_space(10.0);

                    let can_download = connected && self.remote_fs_selected.is_some();
                    if secondary_btn(ui, pal, "← 下载", Vec2::new(78.0, 32.0))
                        .on_hover_text("把右侧选中的远端文件下载到左侧本机目录")
                        .clicked()
                        && can_download
                    {
                        if let Some(rp) = self.remote_fs_selected.clone() {
                            let fname = rp
                                .rsplit(['/', '\\'])
                                .next()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("download.bin");
                            let local_dest = self.local_fs_path.join(fname);
                            download_pair = Some((rp, local_dest));
                        }
                    }

                    ui.add_space(14.0);
                    ui.checkbox(&mut self.file_overwrite, "覆盖同名");
                },
            );

            // =================================================================
            // RIGHT PANE: Remote Machine Files (with drag-drop target!)
            // =================================================================
            ui.allocate_ui_with_layout(
                Vec2::new(pane_w, list_h + 110.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    let is_drag_hovering =
                        self.dragging_local_file.is_some() || self.hovered_drop_file.is_some();
                    let frame_resp = Frame::new()
                        .fill(pal.bg_card)
                        .stroke(Stroke::new(
                            if is_drag_hovering { 1.8 } else { 1.0 },
                            if is_drag_hovering {
                                pal.primary
                            } else {
                                pal.border
                            },
                        ))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // Header + Remote File Counts
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let (ico_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    ico_r,
                                    Icon::Desktop,
                                    if connected { pal.green } else { pal.text_muted },
                                );
                                ui.label(semibold_text("远端文件", 13.5, pal.text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    pill(
                                        ui,
                                        &format!("{remote_files_cnt} 文件 · {remote_dirs_cnt} 文件夹"),
                                        if connected {
                                            pal.green_soft
                                        } else {
                                            pal.bg_elevated
                                        },
                                        if connected {
                                            pal.green
                                        } else {
                                            pal.text_muted
                                        },
                                    );
                                });
                            });
                            ui.add_space(8.0);

                            // Remote Path Navigation Bar
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if secondary_icon_btn(ui, pal, Icon::ArrowLeft, "", 26.0)
                                    .on_hover_text("返回上一级")
                                    .clicked()
                                    && connected
                                {
                                    if let Some(parent) = self.fs_parent_path.clone() {
                                        self.fs_current_path = parent.clone();
                                        actions
                                            .tunnel_cmds
                                            .push(TunnelWorkspaceCmd::FsList(parent));
                                    }
                                }
                                let path_w = (ui.available_width() - 72.0).max(80.0);
                                let path_resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.fs_current_path)
                                        .desired_width(path_w)
                                        .hint_text("~ 或远端目录路径"),
                                );
                                let enter = path_resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if (enter
                                    || secondary_icon_btn(ui, pal, Icon::Refresh, "", 26.0)
                                        .on_hover_text("刷新远端目录")
                                        .clicked())
                                    && connected
                                {
                                    actions.tunnel_cmds.push(TunnelWorkspaceCmd::FsList(
                                        self.fs_current_path.clone(),
                                    ));
                                }
                                ui.menu_button(medium_text("新建", 11.5, pal.text), |ui| {
                                    ui.set_min_width(200.0);
                                    ui.label(regular_text("新建远端文件夹", 11.5, pal.text_muted));
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.fs_new_dir_name)
                                                .desired_width(130.0)
                                                .hint_text("文件夹名称"),
                                        );
                                        if primary_btn_enabled(
                                            ui,
                                            pal,
                                            connected && !self.fs_new_dir_name.trim().is_empty(),
                                            "创建",
                                            Vec2::new(50.0, 24.0),
                                        )
                                        .clicked()
                                        {
                                            let base = self
                                                .fs_current_path
                                                .trim()
                                                .trim_end_matches(['/', '\\']);
                                            let full =
                                                format!("{base}/{}", self.fs_new_dir_name.trim());
                                            self.fs_new_dir_name.clear();
                                            actions
                                                .tunnel_cmds
                                                .push(TunnelWorkspaceCmd::FsMkdir(full));
                                            ui.close();
                                        }
                                    });
                                });
                            });

                            ui.add_space(8.0);

                            // Remote File List
                            let entries = self.fs_entries.clone();
                            let pointer_pos = ui.ctx().pointer_hover_pos();
                            egui::ScrollArea::vertical()
                                .id_salt("remote_fs_shuttle_scroll")
                                .auto_shrink([false, false])
                                .min_scrolled_height(list_h)
                                .max_height(list_h)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    if !connected {
                                        ui.add_space(120.0);
                                        ui.vertical_centered(|ui| {
                                            ui.label(semibold_text(
                                                "尚未连接设备",
                                                13.5,
                                                pal.text_secondary,
                                            ));
                                            ui.add_space(4.0);
                                            ui.label(regular_text(
                                                "连接设备后可浏览对方目录，并支持直接拖入文件上传",
                                                11.5,
                                                pal.text_muted,
                                            ));
                                        });
                                    } else if entries.is_empty() {
                                        ui.add_space(110.0);
                                        ui.vertical_centered(|ui| {
                                            ui.label(regular_text(
                                                "目录为空，可直接拖入文件上传到这里",
                                                12.0,
                                                pal.text_muted,
                                            ));
                                        });
                                    } else {
                                        for e in &entries {
                                            let selected = self
                                                .remote_fs_selected
                                                .as_deref()
                                                == Some(e.path.as_str());
                                            let mut del_clicked = false;
                                            let resp = Frame::new()
                                                .fill(if selected {
                                                    pal.primary_soft
                                                } else {
                                                    Color32::TRANSPARENT
                                                })
                                                .stroke(if selected {
                                                    Stroke::new(1.0, pal.primary_border)
                                                } else {
                                                    Stroke::NONE
                                                })
                                                .corner_radius(CornerRadius::same(7))
                                                .inner_margin(Margin::symmetric(8, 5))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                        let (ico_r, _) = ui.allocate_exact_size(
                                                            Vec2::splat(15.0),
                                                            Sense::hover(),
                                                        );
                                                        paint_icon(
                                                            ui.painter(),
                                                            ico_r,
                                                            if e.is_dir {
                                                                Icon::Folder
                                                            } else {
                                                                Icon::File
                                                            },
                                                            if e.is_dir {
                                                                pal.primary
                                                            } else {
                                                                pal.text_muted
                                                            },
                                                        );
                                                        ui.add(
                                                            egui::Label::new(medium_text(
                                                                &e.name,
                                                                12.0,
                                                                pal.text,
                                                            ))
                                                            .truncate(),
                                                        );
                                                        ui.with_layout(
                                                            Layout::right_to_left(Align::Center),
                                                            |ui| {
                                                                if ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            medium_text(
                                                                                "删除",
                                                                                11.0,
                                                                                pal.red_fg,
                                                                            ),
                                                                        )
                                                                        .fill(Color32::TRANSPARENT)
                                                                        .stroke(Stroke::NONE),
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    del_clicked = true;
                                                                    actions.tunnel_cmds.push(
                                                                        TunnelWorkspaceCmd::FsRemove {
                                                                            path: e.path.clone(),
                                                                            recursive: e.is_dir,
                                                                        },
                                                                    );
                                                                }
                                                                if !e.is_dir {
                                                                    ui.label(mono_text(
                                                                        format_bytes_human(
                                                                            e.size_bytes,
                                                                        ),
                                                                        10.5,
                                                                        pal.text_muted,
                                                                    ));
                                                                }
                                                            },
                                                        );
                                                    });
                                                })
                                                .response
                                                .interact(Sense::click());

                                            if self.dragging_local_file.is_some()
                                                && e.is_dir
                                                && pointer_pos.is_some_and(|p| resp.rect.contains(p))
                                            {
                                                hovered_remote_subdir = Some(e.path.clone());
                                                ui.painter().rect_stroke(
                                                    resp.rect,
                                                    CornerRadius::same(7),
                                                    Stroke::new(1.5, pal.primary),
                                                    StrokeKind::Inside,
                                                );
                                            } else if resp.hovered() && !selected {
                                                ui.painter().rect_filled(
                                                    resp.rect,
                                                    CornerRadius::same(7),
                                                    pal.hud_hover,
                                                );
                                            }
                                            if !del_clicked {
                                                if resp.double_clicked() && e.is_dir {
                                                    self.fs_current_path = e.path.clone();
                                                    self.remote_fs_selected = None;
                                                    actions.tunnel_cmds.push(
                                                        TunnelWorkspaceCmd::FsList(e.path.clone()),
                                                    );
                                                } else if resp.clicked() && !e.is_dir {
                                                    self.remote_fs_selected = Some(e.path.clone());
                                                }
                                            }
                                        }
                                    }
                                });
                        })
                        .response;

                    remote_pane_rect = frame_resp.rect;

                    // Visual Drop Overlay when dragging from Explorer/Finder or Left Local Pane
                    if is_drag_hovering {
                        let target_dir = hovered_remote_subdir
                            .as_deref()
                            .unwrap_or(self.fs_current_path.as_str());
                        let drop_banner = Rect::from_min_max(
                            Pos2::new(remote_pane_rect.left() + 12.0, remote_pane_rect.bottom() - 44.0),
                            Pos2::new(remote_pane_rect.right() - 12.0, remote_pane_rect.bottom() - 12.0),
                        );
                        ui.painter().rect_filled(
                            drop_banner,
                            CornerRadius::same(9),
                            if pal.is_dark {
                                Color32::from_rgba_unmultiplied(37, 99, 235, 225)
                            } else {
                                Color32::from_rgba_unmultiplied(37, 99, 235, 235)
                            },
                        );
                        ui.painter().text(
                            drop_banner.center(),
                            Align2::CENTER_CENTER,
                            format!("松手上传到：{target_dir}"),
                            egui::FontId::new(
                                12.5,
                                egui::FontFamily::Name(crate::fonts::FONT_FAMILY_SEMIBOLD.into()),
                            ),
                            Color32::WHITE,
                        );
                    }
                },
            );
        });

        // Subtle footer tip
        ui.add_space(8.0);
        ui.label(regular_text(
            "提示：可直接把系统文件管理器里的文件拖到窗口上传，也可以把左侧本机文件拖到右侧远端目录。",
            11.5,
            pal.text_muted,
        ));

        // Floating drag pill + drop release handler for in-app Left -> Right drag upload
        if let Some(drag_path) = self.dragging_local_file.clone() {
            let fname = drag_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| drag_path.display().to_string());
            if let Some(pos) = ui.ctx().pointer_hover_pos() {
                let painter = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::unique("aether_drag_file_pill"),
                ));
                let pill_rect = Rect::from_min_size(
                    Pos2::new(pos.x + 14.0, pos.y + 10.0),
                    Vec2::new(220.0, 30.0),
                );
                painter.rect_filled(pill_rect, CornerRadius::same(8), pal.primary);
                painter.text(
                    pill_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("上传 {fname} →"),
                    egui::FontId::new(12.0, egui::FontFamily::Name(FONT_FAMILY_MEDIUM.into())),
                    Color32::WHITE,
                );
            }
            if !ui.ctx().input(|i| i.pointer.primary_down()) {
                let released_pos = ui.ctx().pointer_hover_pos();
                self.dragging_local_file = None;
                if released_pos.is_some_and(|p| remote_pane_rect.contains(p)) {
                    if connected {
                        let base_dir = hovered_remote_subdir
                            .as_deref()
                            .unwrap_or(self.fs_current_path.as_str())
                            .trim_end_matches(['/', '\\']);
                        let remote_dest = format!("{base_dir}/{fname}");
                        upload_pair = Some((drag_path, remote_dest));
                    } else {
                        self.set_toast("请先连接设备后再拖拽上传", true);
                    }
                }
            }
        }

        if let Some((lp, rp)) = upload_pair {
            let fname = lp
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            actions.tunnel_cmds.push(TunnelWorkspaceCmd::PushFile {
                local_path: lp,
                remote_path: rp.clone(),
                overwrite: self.file_overwrite,
            });
            self.set_toast(format!("开始上传：{fname}"), false);
        }
        if let Some((rp, lp)) = download_pair {
            let fname = lp
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            actions.tunnel_cmds.push(TunnelWorkspaceCmd::PullFile {
                remote_path: rp,
                local_path: lp,
            });
            self.set_toast(format!("开始下载：{fname}"), false);
        }
    }

    // =========================================================================
    // Tab 4: Settings (清晰区分：控制端设置 / 被控端与服务 / 应用常规 / 诊断与审计)
    // =========================================================================
    fn build_settings_tab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        ui.horizontal(|ui| {
            page_heading(
                ui,
                pal,
                "设置",
                &format!(
                    "AetherDesk v{} ({})",
                    APP_VERSION,
                    aether_core::version::GIT_SHA
                ),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(info) = &self.update_info {
                    if info.update_available
                        && ui
                            .add_enabled(
                                !self.update_installing,
                                egui::Button::new(
                                    RichText::new(format!("安装 v{}", info.latest_version))
                                        .size(12.0)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(pal.green)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(7)),
                            )
                            .clicked()
                    {
                        actions.install_update = true;
                    }
                }
                if ui
                    .add_enabled(
                        !self.update_checking && !self.update_installing,
                        egui::Button::new(RichText::new("检查更新").size(12.0).color(pal.text))
                            .fill(pal.bg_elevated)
                            .stroke(Stroke::new(1.0, pal.border_strong))
                            .corner_radius(CornerRadius::same(7)),
                    )
                    .clicked()
                {
                    actions.check_update = true;
                }
            });
        });

        ui.add_space(14.0);

        let prev_sub = self.settings_sub_tab;
        segmented_tabs(
            ui,
            pal,
            &mut self.settings_sub_tab,
            &[
                (SettingsSubTab::RemoteControl, "控制设置"),
                (SettingsSubTab::HostAndService, "被控与网络"),
                (SettingsSubTab::AppGeneral, "常规"),
                (SettingsSubTab::Diagnostics, "日志诊断"),
            ],
        );
        if self.settings_sub_tab != prev_sub && self.settings_sub_tab == SettingsSubTab::Diagnostics
        {
            self.refresh_local_audit_entries();
        }

        ui.add_space(12.0);

        match self.settings_sub_tab {
            SettingsSubTab::RemoteControl => {
                self.build_settings_remote_control_subtab(ui, pal, actions)
            }
            SettingsSubTab::HostAndService => {
                self.build_settings_host_service_subtab(ui, pal, actions)
            }
            SettingsSubTab::AppGeneral => self.build_settings_app_general_subtab(ui, pal, actions),
            SettingsSubTab::Diagnostics => self.build_settings_diagnostics_subtab(ui, pal, actions),
        }
    }

    /// 控制端（Viewer）默认配置：仅作用于“本机去控制远端电脑”时的画质、顶栏/浮窗、数据面板与键鼠音画。
    fn build_settings_remote_control_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let mut changed = false;

        // Scope banner
        sub_card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                pill(ui, "远程控制", pal.primary_soft, pal.primary_fg_on_soft);
                ui.label(
                    RichText::new(
                        "控制对方电脑时的默认设置，连接后也能随时在顶部「控制中心」修改。",
                    )
                    .size(11.5)
                    .color(pal.text_secondary),
                );
            });
        });

        ui.add_space(10.0);

        // Card 1: Stream & Display Defaults
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semibold_text("画面与帧率", 13.5, pal.text));
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("画质模式").size(12.5).color(pal.text));
                    ui.label(
                        RichText::new("写代码和办公推荐「清晰文字」，动态画面可选「流畅画面」")
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("cfg_quality_preset")
                        .selected_text(preset_short_label(self.config.quality_preset))
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for p in [
                                QualityPreset::CodingSharp,
                                QualityPreset::Smooth,
                                QualityPreset::BandwidthSaver,
                            ] {
                                if ui
                                    .selectable_value(
                                        &mut self.config.quality_preset,
                                        p,
                                        preset_label(p),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
            });
            subtle_divider(ui, pal);

            ui.horizontal(|ui| {
                ui.label(RichText::new("帧率上限").size(12.5).color(pal.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut fps = self.config.target_fps;
                    if segmented_tabs(
                        ui,
                        pal,
                        &mut fps,
                        &[(30, "30 FPS"), (60, "60 FPS"), (120, "120 FPS")],
                    ) {
                        self.config.target_fps = fps;
                        changed = true;
                    }
                });
            });
            subtle_divider(ui, pal);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("画面缩放").size(12.5).color(pal.text));
                    ui.label(
                        RichText::new("自适应窗口大小，或按对方原始分辨率 1:1 显示")
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut scale = DisplayScaleMode::from_str_key(&self.config.display_scale_mode);
                    if segmented_tabs(
                        ui,
                        pal,
                        &mut scale,
                        &[
                            (DisplayScaleMode::Fit, "自适应"),
                            (DisplayScaleMode::Actual1to1, "1:1 原始大小"),
                            (DisplayScaleMode::Stretch, "铺满窗口"),
                        ],
                    ) {
                        self.config.display_scale_mode = scale.as_str_key().to_string();
                        changed = true;
                    }
                });
            });
        });

        ui.add_space(10.0);

        // Card 2: Remote Control Top Bar & Translucent Telemetry Overlay
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semibold_text("远控工具栏与状态浮窗", 13.5, pal.text));
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("远控工具栏样式").size(12.5).color(pal.text));
                    ui.label(
                        RichText::new(
                            "「顶部标签栏」类似浏览器切屏且不遮挡菜单；「悬浮胶囊」3 秒后自动收起",
                        )
                        .size(11.0)
                        .color(pal.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut style_idx = if self.config.remote_hud_style == "floating" {
                        1u8
                    } else {
                        0u8
                    };
                    if segmented_tabs(
                        ui,
                        pal,
                        &mut style_idx,
                        &[(0u8, "顶部标签栏"), (1u8, "悬浮胶囊")],
                    ) {
                        self.config.remote_hud_style = if style_idx == 1 {
                            "floating".to_string()
                        } else {
                            "topbar".to_string()
                        };
                        changed = true;
                    }
                });
            });
            subtle_divider(ui, pal);

            changed |= setting_toggle_row(
                ui,
                pal,
                "显示右下角连接状态浮窗",
                Some("显示延迟、帧率、码率、丢包率等信息，不遮挡鼠标点击"),
                &mut self.config.show_live_stats_overlay,
                false,
            );
        });

        ui.add_space(10.0);

        // Card 3: Input, Audio & Clipboard during Remote Control
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("操控、音频与剪贴板")
                    .size(13.5)
                    .strong()
                    .color(pal.text),
            );
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("修饰键映射").size(12.5).color(pal.text));
                    ui.label(
                        RichText::new("跨平台办公时自动互换 Ctrl 与 Cmd")
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("cfg_mod_map")
                        .selected_text(modifier_label(self.config.modifier_map))
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            for m in [ModifierMapMode::OfficeProductivity, ModifierMapMode::Native]
                            {
                                if ui
                                    .selectable_value(
                                        &mut self.config.modifier_map,
                                        m,
                                        modifier_label(m),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
            });
            subtle_divider(ui, pal);

            changed |= setting_toggle_row(
                ui,
                pal,
                "自然滚动方向",
                None,
                &mut self.config.invert_scroll,
                true,
            );
            changed |= setting_toggle_row(
                ui,
                pal,
                "双向剪贴板同步",
                None,
                &mut self.config.enable_clipboard_sync,
                true,
            );
            changed |= setting_toggle_row(
                ui,
                pal,
                "远端系统音频传输",
                None,
                &mut self.config.enable_audio,
                false,
            );
        });

        if changed {
            actions.save_config = true;
        }
    }

    /// 被控端（Host）网络策略与系统常驻服务配置。
    fn build_settings_host_service_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let mut changed = false;

        sub_card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                pill(ui, "被控与网络", pal.green_soft, pal.green);
                ui.label(
                    RichText::new(format!(
                        "已授权 {} 台设备 · 授权名单与防窥屏请在左侧「本机被控」中管理",
                        self.config.allowed_peers.len(),
                    ))
                    .size(11.5)
                    .color(pal.text_secondary),
                );
            });
        });

        ui.add_space(10.0);

        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semibold_text("本机名称与中继服务器", 13.5, pal.text));
            ui.add_space(10.0);

            let field_width = if NATIVE_WINDOW_CHROME {
                (ui.available_width() - 100.0).min(440.0)
            } else {
                340.0
            };
            egui::Grid::new("relay_settings_grid")
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("本机名称")
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.config.device_name)
                                .desired_width(field_width),
                        )
                        .changed();
                    ui.end_row();

                    ui.label(
                        RichText::new("主中继地址")
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.config.relay_url)
                                .desired_width(field_width)
                                .hint_text("https://primary-relay.example.com（最高优先级）"),
                        )
                        .changed();
                    ui.end_row();

                    ui.label(
                        RichText::new("备用中继")
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.backup_relays_draft)
                                .desired_width(field_width)
                                .hint_text("https://backup.example.com（多个用逗号分隔，主恢复后自动切回）"),
                        )
                        .changed()
                    {
                        self.config.set_backup_relay_draft(&self.backup_relays_draft);
                        changed = true;
                    }
                    ui.end_row();

                    ui.label(
                        RichText::new("访问密钥")
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                    ui.horizontal(|ui| {
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut self.config.relay_token)
                                    .password(!self.show_relay_token)
                                    .desired_width(field_width - 64.0),
                            )
                            .changed();
                        if ghost_btn(
                            ui,
                            pal,
                            if self.show_relay_token {
                                "隐藏"
                            } else {
                                "显示"
                            },
                        )
                        .clicked()
                        {
                            self.show_relay_token = !self.show_relay_token;
                        }
                    });
                    ui.end_row();
                });

            subtle_divider(ui, pal);

            changed |= setting_toggle_row(
                ui,
                pal,
                "启用中继辅助连接",
                Some("跨网连接和远程终端需要开启，连接时仍会自动优先走直连"),
                &mut self.config.allow_relay_fallback,
                true,
            );
            changed |= setting_toggle_row(
                ui,
                pal,
                "直连失败时允许中继转发画面",
                Some("中继服务器带宽较小时建议关闭，只走直连画面"),
                &mut self.config.allow_relay_media,
                true,
            );
            if setting_toggle_row(
                ui,
                pal,
                "被控时显示桌面安全小浮窗",
                Some("仅本机可点击的悬浮安全球，支持贴边半隐藏、快捷改权与强制断开"),
                &mut self.config.show_host_floating_orb,
                false,
            ) {
                changed = true;
                actions.sync_safety_orb = true;
            }
        });

        ui.add_space(10.0);

        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let svc = self
                .cached_service_status
                .get_or_insert_with(query_host_service_status)
                .clone();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if cfg!(target_os = "windows") {
                                "Windows SYSTEM 后台服务"
                            } else {
                                "系统后台常驻服务"
                            })
                            .size(13.5)
                            .strong()
                            .color(pal.text),
                        );
                        pill(
                            ui,
                            if svc.installed {
                                "已安装"
                            } else {
                                "未安装"
                            },
                            if svc.installed {
                                pal.green_soft
                            } else {
                                pal.bg_elevated
                            },
                            if svc.installed {
                                pal.green
                            } else {
                                pal.text_muted
                            },
                        );
                    });
                    ui.label(
                        RichText::new(if cfg!(target_os = "windows") {
                            "支持锁屏与 UAC 弹窗全程操控；仅首次安装需管理员权限，后续更新免 UAC"
                        } else {
                            "开机后台常驻，无人值守随时可连"
                        })
                        .size(11.0)
                        .color(pal.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ghost_btn(ui, pal, "刷新").clicked() {
                        self.cached_service_status = None;
                    }
                    if svc.installed {
                        if danger_soft_btn(ui, pal, "卸载服务", Vec2::new(78.0, 28.0)).clicked()
                        {
                            actions.uninstall_bg_service = true;
                        }
                    } else if primary_btn(ui, pal, "一键安装服务", Vec2::new(104.0, 28.0)).clicked()
                    {
                        actions.install_bg_service = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{} · {} · {}",
                    svc.platform, svc.unit_or_task, svc.detail
                ))
                .size(10.5)
                .color(pal.text_muted),
            );
        });

        if changed {
            actions.save_config = true;
        }
    }

    /// AetherDesk 客户端本机 GUI 外观与系统集成设置（与远控连接参数解耦）。
    fn build_settings_app_general_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let mut changed = false;

        sub_card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                pill(ui, "常规", pal.bg_card, pal.text_secondary);
                ui.label(
                    RichText::new("外观主题、系统托盘与开机自启设置。")
                        .size(11.5)
                        .color(pal.text_secondary),
                );
            });
        });

        ui.add_space(10.0);

        // Appearance card (System / Dark / Light)
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("外观主题")
                            .size(13.0)
                            .strong()
                            .color(pal.text),
                    );
                    ui.label(
                        RichText::new(if NATIVE_WINDOW_CHROME {
                            "应用到窗口、工作区和远控工具栏"
                        } else {
                            "统一作用于定制无边框窗口、侧边栏、远控顶栏与控制中心"
                        })
                        .size(11.0)
                        .color(pal.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut pref = ThemePreference::from_str_key(&self.config.theme_mode);
                    if segmented_tabs(
                        ui,
                        pal,
                        &mut pref,
                        &[
                            (ThemePreference::System, ThemePreference::System.label_zh()),
                            (ThemePreference::Dark, ThemePreference::Dark.label_zh()),
                            (ThemePreference::Light, ThemePreference::Light.label_zh()),
                        ],
                    ) {
                        actions.set_theme_mode = Some(pref);
                    }
                });
            });
        });

        ui.add_space(10.0);

        // Window & OS integration card
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("窗口与系统集成")
                    .size(13.0)
                    .strong()
                    .color(pal.text),
            );
            ui.add_space(10.0);

            changed |= setting_toggle_row(
                ui,
                pal,
                "关闭窗口时最小化到系统托盘",
                Some("保持被控服务在后台在线，点击托盘图标可随时唤回主界面"),
                &mut self.config.minimize_to_tray_on_close,
                true,
            );

            let mut autostart = self.config.launch_at_startup;
            if setting_toggle_row(
                ui,
                pal,
                "开机自动启动 AetherDesk",
                Some("登录桌面后自动静默启动并驻留托盘"),
                &mut autostart,
                false,
            ) {
                actions.toggle_launch_at_startup = Some(autostart);
            }
        });

        if changed {
            actions.save_config = true;
        }
    }

    fn build_settings_diagnostics_subtab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("连接遥测与安全审计")
                    .size(13.5)
                    .strong()
                    .color(pal.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_btn(ui, pal, "导出脱敏诊断包", Vec2::new(116.0, 28.0)).clicked() {
                    actions.export_diagnostics = true;
                }
                if secondary_btn(ui, pal, "刷新日志", Vec2::new(74.0, 28.0)).clicked() {
                    self.refresh_local_audit_entries();
                }
            });
        });

        ui.add_space(10.0);

        ui.columns(4, |cols| {
            let metrics = [
                (
                    "平均延迟",
                    format!("{:.1} ms", self.telemetry_history.avg_rtt()),
                    pal.primary,
                ),
                (
                    "网络抖动",
                    format!("{:.1} ms", self.telemetry_history.jitter_ms()),
                    pal.amber,
                ),
                (
                    "平均帧率",
                    format!("{:.0} FPS", self.telemetry_history.avg_fps()),
                    pal.green,
                ),
                (
                    "路径切换",
                    format!("{}", self.telemetry_history.path_switches),
                    pal.text,
                ),
            ];
            for (i, (title, val, col)) in metrics.into_iter().enumerate() {
                card_frame(pal).show(&mut cols[i], |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(title).size(11.0).color(pal.text_muted));
                    ui.add_space(3.0);
                    ui.label(if NATIVE_WINDOW_CHROME {
                        mono_text(val, 17.0, col)
                    } else {
                        RichText::new(val).size(18.0).strong().color(col)
                    });
                });
            }
        });

        ui.add_space(10.0);

        let rtts = self.telemetry_history.rtt_series();
        let fpss = self.telemetry_history.fps_series();
        ui.columns(2, |cols| {
            paint_metric_chart(
                &mut cols[0],
                pal,
                "实时延迟 (RTT)",
                "ms",
                rtts,
                pal.primary,
                30.0,
            );
            paint_metric_chart(
                &mut cols[1],
                pal,
                "实时帧率 (FPS)",
                "fps",
                fpss,
                pal.green,
                60.0,
            );
        });

        ui.add_space(10.0);

        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("安全审计日志 ({} 条)", self.audit_entries.len()))
                    .size(13.0)
                    .strong()
                    .color(pal.text),
            );
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("audit_log_scroll")
                .max_height(190.0)
                .show(ui, |ui| {
                    if self.audit_entries.is_empty() {
                        ui.label(
                            RichText::new("尚无审计记录。连入、防窥、文件与电源操作将自动记入。")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    } else {
                        for entry in &self.audit_entries {
                            ui.horizontal(|ui| {
                                pill(
                                    ui,
                                    if entry.allowed { "允许" } else { "拒绝" },
                                    if entry.allowed {
                                        pal.green_soft
                                    } else {
                                        pal.red_soft
                                    },
                                    if entry.allowed { pal.green } else { pal.red_fg },
                                );
                                ui.label(
                                    RichText::new(&entry.action)
                                        .monospace()
                                        .size(11.0)
                                        .color(pal.primary),
                                );
                                ui.label(
                                    RichText::new(&entry.peer_id)
                                        .monospace()
                                        .size(11.0)
                                        .color(pal.text_muted),
                                );
                                ui.label(RichText::new(&entry.detail).size(11.5).color(pal.text));
                            });
                        }
                    }
                });
        });

        ui.add_space(10.0);

        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("运行日志")
                    .size(13.0)
                    .strong()
                    .color(pal.text),
            );
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("runtime_host_logs")
                .max_height(130.0)
                .show(ui, |ui| {
                    for line in self.host_logs.iter().rev() {
                        ui.label(
                            RichText::new(line)
                                .monospace()
                                .size(11.0)
                                .color(pal.text_muted),
                        );
                    }
                });
        });
    }

    // =========================================================================
    // Cmd/Ctrl+K Quick Device & Command Launcher
    // =========================================================================
    fn build_quick_palette_modal(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_quick_palette = false;
            return;
        }
        let content = |ui: &mut egui::Ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.quick_palette_query)
                    .desired_width(f32::INFINITY)
                    .hint_text("搜索设备 · Enter 连接桌面 · Shift+Enter 打开工作区 · Esc 关闭"),
            );
            if !NATIVE_WINDOW_CHROME
                || ctx.data_mut(|data| {
                    let was_open = data
                        .get_temp_mut_or_default::<bool>(egui::Id::unique("quick_palette_open"));
                    !std::mem::replace(was_open, true)
                })
            {
                edit.request_focus();
            }
            let (enter_pressed, shift_held) =
                ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.modifiers.shift));
            ui.add_space(8.0);

            let q = self.quick_palette_query.trim().to_ascii_lowercase();
            let mut first_match: Option<(String, String, String)> = None;
            for host in &self.config.saved_hosts {
                if !q.is_empty()
                    && !host.label.to_ascii_lowercase().contains(&q)
                    && !host.id.to_ascii_lowercase().contains(&q)
                {
                    continue;
                }
                if first_match.is_none() {
                    first_match = Some((
                        host.id.clone(),
                        host.label.clone(),
                        host.direct_addr.clone(),
                    ));
                }
                let online_st = self.host_online_status.get(&host.id);
                sub_card_frame(pal).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let is_on = online_st.is_some_and(|st| st.online);
                        status_dot(ui, if is_on { pal.green } else { pal.text_muted }, is_on);
                        if NATIVE_WINDOW_CHROME {
                            truncated_label(
                                ui,
                                semibold_text(&host.label, 13.0, pal.text),
                                &host.label,
                                ui.available_width() - 242.0,
                            );
                        } else {
                            ui.label(
                                RichText::new(&host.label)
                                    .strong()
                                    .size(12.5)
                                    .color(pal.text),
                            );
                        }
                        ui.label(
                            RichText::new(short_id(&host.id))
                                .monospace()
                                .size(11.0)
                                .color(pal.text_muted),
                        );
                        if let Some(st) = online_st {
                            if let Some(r) = st.rtt_ms.filter(|_| st.online) {
                                pill(ui, &format!("{r:.0} ms"), pal.green_soft, pal.green);
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ghost_btn(ui, pal, "工作区").clicked() {
                                actions.connect_tunnel = Some((
                                    host.id.clone(),
                                    host.label.clone(),
                                    host.direct_addr.clone(),
                                ));
                                self.show_quick_palette = false;
                            }
                            if primary_btn(ui, pal, "连接", Vec2::new(54.0, 24.0)).clicked() {
                                actions.connect_host = Some((
                                    host.id.clone(),
                                    host.label.clone(),
                                    host.direct_addr.clone(),
                                ));
                                self.show_quick_palette = false;
                            }
                        });
                    });
                });
                ui.add_space(4.0);
            }

            if enter_pressed && (!NATIVE_WINDOW_CHROME || edit.has_focus() || edit.lost_focus()) {
                if let Some(top) = first_match {
                    if shift_held {
                        actions.connect_tunnel = Some(top);
                    } else {
                        actions.connect_host = Some(top);
                    }
                    self.show_quick_palette = false;
                }
            }

            subtle_divider(ui, pal);
            ui.horizontal(|ui| {
                if ghost_btn(ui, pal, "刷新在线状态").clicked() {
                    actions.probe_saved_hosts = true;
                    self.show_quick_palette = false;
                }
                if ghost_btn(ui, pal, "切换本机被控").clicked() {
                    if self.host_handle.is_some() {
                        actions.stop_host = true;
                    } else {
                        actions.start_host = true;
                    }
                    self.show_quick_palette = false;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ghost_btn(ui, pal, "关闭").clicked() {
                        self.show_quick_palette = false;
                    }
                });
            });
        };
        if NATIVE_WINDOW_CHROME {
            if show_dashboard_dialog(ctx, pal, "快捷连接", 460.0, content) {
                self.show_quick_palette = false;
            }
        } else {
            egui::Window::new("快捷连接")
                .title_bar(false)
                .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 76.0))
                .collapsible(false)
                .resizable(false)
                .default_width(460.0)
                .max_width(460.0)
                .frame(
                    Frame::new()
                        .fill(pal.bg_card)
                        .stroke(Stroke::new(1.0, pal.border_strong))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(14)),
                )
                .show(ctx, content);
        }
    }

    pub(crate) fn build_local_share_uri(&self) -> String {
        let os_hint = match aether_core::platform::current_os() {
            aether_core::protocol::control::OsKind::Windows => "Windows",
            aether_core::protocol::control::OsKind::MacOs => "macOS",
            aether_core::protocol::control::OsKind::Linux => "Linux",
            aether_core::protocol::control::OsKind::Android => "Android",
            aether_core::protocol::control::OsKind::Ios => "iOS",
        };
        let assist_code = if self.share_qr_include_code {
            self.assist_codes
                .current()
                .map(|c| c.code)
                .unwrap_or_default()
        } else {
            String::new()
        };
        PairInvite {
            endpoint_id: self.local_endpoint_id.clone(),
            device_name: self.config.effective_device_name(),
            relay_url: self.config.relay_url.clone(),
            backup_relays: self.config.backup_relay_urls.clone(),
            relay_token: if self.share_qr_include_token {
                self.config.relay_token.clone()
            } else {
                String::new()
            },
            direct_addr: String::new(),
            mac_address: self.local_primary_mac.clone(),
            assist_code,
            os_hint: os_hint.to_string(),
            auto_connect: true,
        }
        .to_share_uri()
    }

    /// Centered Modal Popup: Add or Edit Remote Device (with Paste Share URL & QR Image Recognition).
    fn build_add_device_modal(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_add_device_drawer = false;
            return;
        }
        if !NATIVE_WINDOW_CHROME {
            paint_modal_backdrop(ctx, "aether_add_device_backdrop", || {
                self.show_add_device_drawer = false;
            });
        }

        let is_edit = self
            .selected_device_id
            .as_deref()
            .is_some_and(|sid| sid.eq_ignore_ascii_case(self.connect_host_id.trim()));

        let dismissed = show_dashboard_dialog(ctx, pal, "aether_add_device_modal", 480.0, |ui| {
            ui.horizontal(|ui| {
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_icon(ui.painter(), ico_r, Icon::PlusCircle, pal.primary);
                ui.label(semibold_text(
                    if is_edit {
                        "编辑设备信息"
                    } else {
                        "添加设备"
                    },
                    15.5,
                    pal.text,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if dialog_close_button(ui, pal) {
                        self.show_add_device_drawer = false;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(regular_text(
                "支持直接粘贴对方共享链接、设备 ID，或上传二维码截图自动识别添加。",
                11.5,
                pal.text_muted,
            ));

            if !is_edit {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if secondary_icon_btn(ui, pal, Icon::QrCode, "识别二维码图片", 30.0).clicked()
                    {
                        actions.pick_qr_image_for_device = true;
                    }
                    if secondary_icon_btn(ui, pal, Icon::ClipboardText, "粘贴共享链接", 30.0)
                        .clicked()
                    {
                        actions.paste_share_link_for_device = true;
                    }
                });
            }

            ui.add_space(12.0);
            egui::Grid::new("add_device_modal_grid")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    ui.label(medium_text("设备 ID / 链接", 12.0, pal.text_secondary));
                    ui.add_enabled(
                        !is_edit,
                        egui::TextEdit::singleline(&mut self.connect_host_id)
                            .desired_width(336.0)
                            .hint_text("粘贴 aether://connect?... 或 64 位设备 ID"),
                    );
                    ui.end_row();

                    ui.label(medium_text("设备名称", 12.0, pal.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.connect_host_label)
                            .desired_width(336.0)
                            .hint_text("例如：办公室 Mac / 家用台式机（可选）"),
                    );
                    ui.end_row();

                    ui.label(medium_text("局域网直连", 12.0, pal.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.connect_direct_addr)
                            .desired_width(336.0)
                            .hint_text("192.168.x.x:端口（可选，自动优先 P2P）"),
                    );
                    ui.end_row();

                    ui.label(medium_text("唤醒 MAC", 12.0, pal.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.connect_mac_addr)
                            .desired_width(336.0)
                            .hint_text("AA:BB:CC:DD:EE:FF（用于关机远程唤醒）"),
                    );
                    ui.end_row();
                });

            if !is_edit {
                ui.add_space(10.0);
                ui.checkbox(&mut self.add_device_auto_connect, "添加后立即连接远程桌面");
            }

            ui.add_space(14.0);
            subtle_divider(ui, pal);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if primary_btn(
                        ui,
                        pal,
                        if is_edit {
                            "保存修改"
                        } else {
                            "确认添加"
                        },
                        Vec2::new(96.0, 32.0),
                    )
                    .clicked()
                    {
                        if let Some((id, label, direct)) =
                            self.resolve_connect_drawer_input(actions)
                        {
                            self.show_add_device_drawer = false;
                            if !is_edit && self.add_device_auto_connect {
                                actions.connect_host = Some((id, label, direct));
                            } else {
                                self.selected_device_id = Some(id);
                                self.set_toast(
                                    if is_edit {
                                        "已更新设备信息"
                                    } else {
                                        "已添加设备到设备列表"
                                    },
                                    false,
                                );
                            }
                        }
                    }
                    if secondary_btn(ui, pal, "取消", Vec2::new(72.0, 32.0)).clicked() {
                        self.show_add_device_drawer = false;
                    }
                });
            });
        });
        if dismissed {
            self.show_add_device_drawer = false;
        }
    }

    /// Centered Modal Popup: Authorize a Remote Peer on This Host.
    fn build_add_peer_modal(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_add_peer_drawer = false;
            return;
        }
        if !NATIVE_WINDOW_CHROME {
            paint_modal_backdrop(ctx, "aether_add_peer_backdrop", || {
                self.show_add_peer_drawer = false;
            });
        }

        let dismissed = show_dashboard_dialog(ctx, pal, "aether_add_peer_modal", 460.0, |ui| {
            ui.horizontal(|ui| {
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_icon(ui.painter(), ico_r, Icon::Shield, pal.green);
                ui.label(semibold_text("添加授权控制端", 15.5, pal.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if dialog_close_button(ui, pal) {
                        self.show_add_peer_drawer = false;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(regular_text(
                "添加后，对方设备即可免手动确认接入控制本机（支持精细权限控制）。",
                11.5,
                pal.text_muted,
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if secondary_icon_btn(ui, pal, Icon::QrCode, "识别对方二维码", 30.0).clicked()
                {
                    actions.pick_qr_image_for_peer = true;
                }
                if secondary_icon_btn(ui, pal, Icon::ClipboardText, "粘贴对方链接", 30.0).clicked()
                {
                    actions.paste_share_link_for_peer = true;
                }
            });
            ui.add_space(12.0);
            egui::Grid::new("add_peer_modal_grid")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    ui.label(medium_text("对方设备 ID", 12.0, pal.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_peer_id)
                            .desired_width(320.0)
                            .hint_text("粘贴对方 EndpointId 或共享链接"),
                    );
                    ui.end_row();

                    ui.label(medium_text("备注名称", 12.0, pal.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_peer_label)
                            .desired_width(320.0)
                            .hint_text("例如：我的手机 / MacBook"),
                    );
                    ui.end_row();
                });
            ui.add_space(14.0);
            subtle_divider(ui, pal);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if primary_btn(ui, pal, "确认授权", Vec2::new(92.0, 32.0)).clicked() {
                        let raw = self.new_peer_id.trim().to_string();
                        let (pid, plbl) = if let Ok(inv) = PairInvite::parse_uri(&raw) {
                            let lbl = if self.new_peer_label.trim().is_empty() {
                                inv.device_name
                            } else {
                                self.new_peer_label.trim().to_string()
                            };
                            (inv.endpoint_id, lbl)
                        } else {
                            (raw, self.new_peer_label.trim().to_string())
                        };
                        if self.config.add_allowed_peer(&pid, &plbl) {
                            self.new_peer_id.clear();
                            self.new_peer_label.clear();
                            self.show_add_peer_drawer = false;
                            actions.save_config = true;
                            self.set_toast("已添加至授权设备白名单", false);
                        } else {
                            self.set_toast("设备 ID 无效或已在白名单中", true);
                        }
                    }
                    if secondary_btn(ui, pal, "取消", Vec2::new(72.0, 32.0)).clicked() {
                        self.show_add_peer_drawer = false;
                    }
                });
            });
        });
        if dismissed {
            self.show_add_peer_drawer = false;
        }
    }

    /// Centered Modal Popup: Scannable QR Code + One-Click Share URL for This Machine.
    fn build_share_qr_modal(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_share_qr_modal = false;
            return;
        }
        if !NATIVE_WINDOW_CHROME {
            paint_modal_backdrop(ctx, "aether_share_qr_backdrop", || {
                self.show_share_qr_modal = false;
            });
        }

        let share_uri = self.build_local_share_uri();
        if self
            .cached_qr
            .as_ref()
            .is_none_or(|(cached_uri, _)| cached_uri != &share_uri)
        {
            if let Ok(matrix) = generate_qr_matrix(&share_uri) {
                self.cached_qr = Some((share_uri.clone(), matrix));
            }
        }

        let dismissed = show_dashboard_dialog(ctx, pal, "aether_share_qr_modal", 420.0, |ui| {
            ui.horizontal(|ui| {
                let (logo_r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                paint_brand_logo(ui.painter(), logo_r);
                ui.label(semibold_text("扫码连接本机", 15.5, pal.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if dialog_close_button(ui, pal) {
                        self.show_share_qr_modal = false;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(regular_text(
                "使用手机端 AetherDesk 扫码，或复制下方共享链接发给其他电脑一键连接。",
                11.5,
                pal.text_muted,
            ));
            ui.add_space(14.0);

            ui.vertical_centered(|ui| {
                let qr_box_size = 216.0;
                let (qr_rect, _) = ui.allocate_exact_size(Vec2::splat(qr_box_size), Sense::hover());
                if let Some((_, ref matrix)) = self.cached_qr {
                    paint_qr_matrix(ui.painter(), qr_rect, matrix);
                }
                ui.add_space(10.0);
                ui.label(semibold_text(
                    self.config.effective_device_name(),
                    14.0,
                    pal.text,
                ));
                ui.label(mono_text(
                    short_id(&self.local_endpoint_id),
                    11.5,
                    pal.text_muted,
                ));
                if !self.local_primary_mac.is_empty() {
                    ui.label(regular_text(
                        format!("已自动包含开机唤醒 MAC ({})", self.local_primary_mac),
                        11.0,
                        pal.green,
                    ));
                }
            });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut self.share_qr_include_token,
                    "附带中继访问凭证（仅发给完全信任的设备）",
                );
            });
            if self.assist_codes.current().is_some() {
                ui.checkbox(&mut self.share_qr_include_code, "附带当前临时协助码");
            }

            ui.add_space(10.0);
            Frame::new()
                .fill(pal.bg_input)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let masked_uri = mask_share_uri_for_preview(&share_uri);
                    let preview: String = if masked_uri.chars().count() > 72 {
                        format!("{}…", masked_uri.chars().take(72).collect::<String>())
                    } else {
                        masked_uri
                    };
                    ui.label(mono_text(preview, 11.0, pal.text_secondary));
                });

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if primary_icon_btn(ui, pal, Icon::Link, "复制共享链接", 34.0).clicked() {
                    actions.copy_text = Some((
                        share_uri.clone(),
                        "已复制共享链接（粘贴到其他设备即可直连）".into(),
                    ));
                }
                if secondary_icon_btn(ui, pal, Icon::Copy, "复制 ID", 34.0).clicked() {
                    actions.copy_text =
                        Some((self.local_endpoint_id.clone(), "已复制本机设备 ID".into()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if secondary_btn(ui, pal, "完成", Vec2::new(66.0, 34.0)).clicked() {
                        self.show_share_qr_modal = false;
                    }
                });
            });
        });
        if dismissed {
            self.show_share_qr_modal = false;
        }
    }

    /// Centered Modal Confirmation Dialog for Destructive Remote Power Actions (Restart / Shutdown).
    fn build_confirm_power_modal(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let Some((host_id, host_label, direct_addr, act)) = self.pending_power_confirm.clone()
        else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pending_power_confirm = None;
            return;
        }
        if !NATIVE_WINDOW_CHROME {
            paint_modal_backdrop(ctx, "aether_power_confirm_backdrop", || {
                self.pending_power_confirm = None;
            });
        }

        let (title, desc, btn_label) = match act {
            RemotePowerAction::Restart => (
                format!("确认重启 {host_label}？"),
                "将立即向对方发送系统重启指令，未保存的工作可能会丢失。请确保对方已允许远程电源操作。",
                "确认重启",
            ),
            RemotePowerAction::Shutdown => (
                format!("确认关闭 {host_label}？"),
                "对方电脑将立即关机并断开连接。若已配置唤醒 MAC 且主板开启 WoL，后续可局域网远程开机。",
                "确认关机",
            ),
            _ => (
                format!("确认执行电源操作 ({host_label})？"),
                "将向远端设备发送系统电源指令。",
                "确认执行",
            ),
        };

        let dismissed =
            show_dashboard_dialog(ctx, pal, "aether_power_confirm_modal", 400.0, |ui| {
                ui.horizontal(|ui| {
                    let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_icon(ui.painter(), ico_r, Icon::WarningCircle, pal.red);
                    ui.label(semibold_text(&title, 15.0, pal.text));
                });
                ui.add_space(8.0);
                ui.label(regular_text(desc, 12.5, pal.text_secondary));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if danger_soft_btn(ui, pal, btn_label, Vec2::new(92.0, 32.0)).clicked() {
                            actions.send_device_power_action =
                                Some((host_id, host_label, direct_addr, act));
                            self.pending_power_confirm = None;
                        }
                        if secondary_btn(ui, pal, "取消", Vec2::new(72.0, 32.0)).clicked() {
                            self.pending_power_confirm = None;
                        }
                    });
                });
            });
        if dismissed {
            self.pending_power_confirm = None;
        }
    }

    // =========================================================================
    // Remote Desktop Control Chrome (UU-Remote Top Bar + Control Center + Live Stats Overlay)
    // =========================================================================
    pub(crate) fn build_remote_hud_ui(&mut self, ui: &mut egui::Ui, actions: &mut UiActions) {
        let ctx = ui.ctx().clone();
        let pal = self.palette;

        // Close open Control Center cleanly on Escape
        if self.control_center_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.control_center_open = false;
        }

        // Translucent file drop-zone banner
        if self.hovered_drop_file.is_some() {
            egui::Area::new(egui::Id::unique("aether_drop_overlay"))
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(&ctx, |ui| {
                    Frame::new()
                        .fill(pal.hud_popover_bg)
                        .stroke(Stroke::new(2.0, pal.primary))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::symmetric(28, 18))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("松开鼠标，加密上传文件至远端桌面")
                                    .size(15.0)
                                    .strong()
                                    .color(pal.hud_text),
                            );
                        });
                });
        }

        let host_title = self
            .viewer_session_info
            .as_ref()
            .map(|s| s.host_name.as_str())
            .or(self.viewer_connecting_target.as_deref())
            .unwrap_or("远端主机")
            .to_string();

        let elapsed_secs = self
            .viewer_session_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let duration_str = format_duration_hms(elapsed_secs);

        let (sig_bars, sig_col, stat_short) = if let Some(t) = &self.viewer_telemetry {
            let bars = if t.rtt_ms <= 25.0 && t.packet_loss_pct < 0.5 {
                4
            } else if t.rtt_ms <= 60.0 && t.packet_loss_pct < 2.0 {
                3
            } else if t.rtt_ms <= 140.0 {
                2
            } else {
                1
            };
            let col = if t.path_mode == PathMode::DirectP2p && bars >= 3 {
                pal.green
            } else if bars >= 2 {
                pal.amber
            } else {
                pal.red
            };
            (bars, col, format!("{:.0}ms · {:.0}fps", t.rtt_ms, t.fps))
        } else {
            (1, pal.amber, "连接中…".to_string())
        };

        let tech_tip = match (&self.viewer_session_info, &self.viewer_telemetry) {
            (Some(info), Some(t)) => format!(
                "{} ({}) · {} / {}\n{:?} {:?} {:?} · {}×{} · 码率 {} · 丢包 {:.1}% · StillRGB: {}",
                info.host_name,
                short_id(&info.host_id),
                path_label(t.path_mode),
                delivery_label(t.delivery_mode),
                info.codec,
                info.bit_depth,
                info.chroma,
                info.display_width,
                info.display_height,
                format_bitrate_human(t.bitrate_kbps),
                t.packet_loss_pct,
                if info.still_rgb_enabled { "开" } else { "关" },
            ),
            (Some(info), None) => format!(
                "{} ({}) · {:?} {:?} {:?} · {}×{}",
                info.host_name,
                short_id(&info.host_id),
                info.codec,
                info.bit_depth,
                info.chroma,
                info.display_width,
                info.display_height,
            ),
            _ => host_title.clone(),
        };

        let docked_top_bar = self.remote_top_bar_docked();
        if docked_top_bar {
            // UU-Remote-inspired integrated full-width top window & screen switcher bar
            let bar_bg = pal.bg_chrome;
            let tab_active_bg = pal.bg_tab_active;
            let tab_hover_bg = pal.hud_hover;

            egui::Panel::top("aether_remote_topbar")
                .resizable(false)
                .exact_size(REMOTE_TOP_BAR_HEIGHT_PT)
                .frame(
                    Frame::new()
                        .fill(bar_bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .inner_margin(Margin {
                            left: 10,
                            right: 0,
                            top: 0,
                            bottom: 0,
                        }),
                )
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        // Brand icon + Host name + Shield badge
                        let (logo_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        ui.painter()
                            .rect_filled(logo_rect, CornerRadius::same(5), pal.primary);
                        ui.painter().text(
                            logo_rect.center(),
                            Align2::CENTER_CENTER,
                            "A",
                            egui::FontId::proportional(10.5),
                            Color32::WHITE,
                        );

                        ui.label(
                            RichText::new(truncate_chars(&host_title, 18))
                                .size(12.5)
                                .strong()
                                .color(pal.text),
                        )
                        .on_hover_text(&tech_tip);

                        let (shield_rect, shield_resp) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_shield_icon(ui.painter(), shield_rect, sig_col);
                        shield_resp.on_hover_text(format!("Ed25519 端到端加密\n{tech_tip}"));

                        ui.add_space(4.0);

                        // Browser-tab style multi-display switcher (UU Remote style)
                        let displays = self
                            .viewer_session_info
                            .as_ref()
                            .map(|i| i.displays.clone())
                            .unwrap_or_default();

                        if !displays.is_empty() {
                            for (idx, disp) in displays.iter().enumerate() {
                                let selected = disp.display_id == self.active_display_id
                                    || (displays.len() == 1 && idx == 0);
                                let short_name = if disp.name.trim().is_empty() {
                                    format!("{}×{}", disp.width, disp.height)
                                } else {
                                    truncate_chars(disp.name.trim(), 14)
                                };
                                let tab_label = format!("显示屏 {} ({})", idx + 1, short_name);
                                let galley = ui.painter().layout_no_wrap(
                                    tab_label.clone(),
                                    egui::FontId::proportional(11.5),
                                    if selected {
                                        pal.text
                                    } else {
                                        pal.text_secondary
                                    },
                                );
                                let tab_w = (galley.size().x + 34.0).clamp(112.0, 210.0);
                                let tab_h = REMOTE_TOP_BAR_HEIGHT_PT - 4.0;
                                let (tab_rect, tab_resp) =
                                    ui.allocate_exact_size(Vec2::new(tab_w, tab_h), Sense::click());
                                let tab_rect = Rect::from_min_max(
                                    Pos2::new(tab_rect.left(), tab_rect.top() + 3.0),
                                    Pos2::new(tab_rect.right(), tab_rect.bottom() + 2.0),
                                );
                                let radius = CornerRadius {
                                    nw: 7,
                                    ne: 7,
                                    sw: 0,
                                    se: 0,
                                };
                                if selected {
                                    ui.painter().rect_filled(tab_rect, radius, tab_active_bg);
                                    ui.painter().rect_stroke(
                                        tab_rect,
                                        radius,
                                        Stroke::new(1.0, pal.border),
                                        StrokeKind::Inside,
                                    );
                                } else if tab_resp.hovered() {
                                    ui.painter().rect_filled(tab_rect, radius, tab_hover_bg);
                                }
                                let ico_rect = Rect::from_center_size(
                                    Pos2::new(tab_rect.left() + 14.0, tab_rect.center().y),
                                    Vec2::splat(13.0),
                                );
                                paint_monitor_icon(
                                    ui.painter(),
                                    ico_rect,
                                    if selected {
                                        pal.primary
                                    } else {
                                        pal.text_muted
                                    },
                                );
                                let text_pos = Pos2::new(
                                    tab_rect.left() + 25.0,
                                    tab_rect.center().y - galley.size().y * 0.5,
                                );
                                ui.painter().galley(
                                    text_pos,
                                    galley,
                                    if selected {
                                        pal.text
                                    } else {
                                        pal.text_secondary
                                    },
                                );
                                let disp_tip = format!(
                                    "显示屏 {} · {}{}\n分辨率 {}×{} @ {}Hz",
                                    idx + 1,
                                    disp.name,
                                    if disp.is_primary { "（主屏）" } else { "" },
                                    disp.width,
                                    disp.height,
                                    disp.refresh_hz
                                );
                                tab_resp.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::accesskit::Role::Tab,
                                        true,
                                        selected,
                                        tab_label.clone(),
                                    )
                                });
                                if tab_resp.on_hover_text(disp_tip).clicked() && !selected {
                                    self.hud_user_interacted = true;
                                    actions.select_display = Some(disp.display_id);
                                }
                            }

                            // Quick cycle / display info "+" button right beside tabs
                            let plus_resp = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("+").size(14.0).color(pal.text_secondary),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(24.0, 24.0)),
                                )
                                .on_hover_text(if displays.len() > 1 {
                                    "快速切换到下一块显示屏"
                                } else {
                                    "单屏模式 · 可在控制中心调整缩放与显示"
                                });
                            if plus_resp.clicked() {
                                self.hud_user_interacted = true;
                                if displays.len() > 1 {
                                    let cur_idx = displays
                                        .iter()
                                        .position(|d| d.display_id == self.active_display_id)
                                        .unwrap_or(0);
                                    let next_id =
                                        displays[(cur_idx + 1) % displays.len()].display_id;
                                    actions.select_display = Some(next_id);
                                } else {
                                    self.control_center_open = true;
                                    self.control_center_tab = ControlCenterTab::DisplayAndHud;
                                }
                            }
                        }

                        if !NATIVE_WINDOW_CHROME {
                            // Flexible draggable window titlebar spacer
                            let right_reserve = 365.0
                                + if self.remote_privacy_active {
                                    56.0
                                } else {
                                    0.0
                                }
                                + if self.viewer_read_only { 44.0 } else { 0.0 };
                            let drag_w = (ui.available_width() - right_reserve).max(16.0);
                            let (_, drag_resp) = ui.allocate_exact_size(
                                Vec2::new(drag_w, REMOTE_TOP_BAR_HEIGHT_PT),
                                Sense::click_and_drag(),
                            );
                            if drag_resp.double_clicked() {
                                actions.window_toggle_maximize = true;
                            } else if drag_resp.drag_started() {
                                actions.window_drag = true;
                            }
                        }

                        // Right control cluster (Signal + Timer, Audio Mute, Control Center, Fullscreen, Win Controls)
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;

                            if !NATIVE_WINDOW_CHROME {
                                // Unified window controls (× disconnects remote session cleanly to Dashboard)
                                if paint_win_ctrl_btn(
                                    ui,
                                    &pal,
                                    WinCtrlKind::Close,
                                    "断开远控并返回主界面",
                                    REMOTE_TOP_BAR_HEIGHT_PT,
                                )
                                .clicked()
                                {
                                    actions.disconnect_viewer = true;
                                }
                                if paint_win_ctrl_btn(
                                    ui,
                                    &pal,
                                    WinCtrlKind::MaximizeRestore(
                                        self.is_maximized || self.is_fullscreen,
                                    ),
                                    if self.is_fullscreen {
                                        "退出全屏"
                                    } else if self.is_maximized {
                                        "还原窗口"
                                    } else {
                                        "最大化"
                                    },
                                    REMOTE_TOP_BAR_HEIGHT_PT,
                                )
                                .clicked()
                                {
                                    actions.window_toggle_maximize = true;
                                }
                                if paint_win_ctrl_btn(
                                    ui,
                                    &pal,
                                    WinCtrlKind::Minimize,
                                    "最小化",
                                    REMOTE_TOP_BAR_HEIGHT_PT,
                                )
                                .clicked()
                                {
                                    actions.window_minimize = true;
                                }
                            }

                            if NATIVE_WINDOW_CHROME
                                && secondary_icon_btn(ui, &pal, Icon::Plug, "断开远控", 26.0)
                                    .clicked()
                            {
                                actions.disconnect_viewer = true;
                            }
                            ui.add_space(4.0);
                            // Fullscreen toggle icon button
                            let (fs_rect, fs_resp) =
                                ui.allocate_exact_size(Vec2::new(28.0, 26.0), Sense::click());
                            if fs_resp.hovered() {
                                ui.painter().rect_filled(
                                    fs_rect,
                                    CornerRadius::same(6),
                                    tab_hover_bg,
                                );
                            }
                            paint_fullscreen_icon(
                                ui.painter(),
                                fs_rect,
                                self.is_fullscreen,
                                pal.text_secondary,
                            );
                            fs_resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::accesskit::Role::Button,
                                    true,
                                    if self.is_fullscreen {
                                        "退出全屏"
                                    } else {
                                        "全屏"
                                    },
                                )
                            });
                            paint_keyboard_focus(ui, &fs_resp, fs_rect, 6, &pal);
                            if fs_resp
                                .on_hover_text(if self.is_fullscreen {
                                    "退出全屏 (F11)"
                                } else {
                                    "全屏 (F11)"
                                })
                                .clicked()
                            {
                                actions.toggle_fullscreen = true;
                            }

                            ui.add_space(4.0);
                            let (sep_rect, _) =
                                ui.allocate_exact_size(Vec2::new(1.0, 16.0), Sense::hover());
                            ui.painter().rect_filled(sep_rect, 0.0, pal.border_strong);
                            ui.add_space(6.0);

                            // 控制中心 button (sliders vector icon + label)
                            let cc_open = self.control_center_open;
                            let cc_fill = if cc_open {
                                pal.primary_soft
                            } else {
                                Color32::TRANSPARENT
                            };
                            let cc_stroke = if cc_open {
                                Stroke::new(1.0, pal.primary_border)
                            } else {
                                Stroke::NONE
                            };
                            let cc_fg = if cc_open {
                                pal.primary_fg_on_soft
                            } else {
                                pal.text
                            };
                            let cc_resp = Frame::new()
                                .fill(cc_fill)
                                .stroke(cc_stroke)
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let (ico_r, _) = ui
                                            .allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                        paint_sliders_icon(ui.painter(), ico_r, cc_fg);
                                        ui.label(RichText::new("控制中心").size(12.0).color(cc_fg));
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_text("打开控制中心（画质、浮窗、键鼠、快捷操作与电源）");
                            cc_resp.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::accesskit::Role::Button,
                                    true,
                                    cc_open,
                                    "控制中心",
                                )
                            });
                            if cc_resp.clicked() {
                                self.hud_user_interacted = true;
                                self.control_center_open = !self.control_center_open;
                            }

                            ui.add_space(4.0);

                            // Audio quick mute/unmute icon button
                            let (aud_rect, aud_resp) =
                                ui.allocate_exact_size(Vec2::new(28.0, 26.0), Sense::click());
                            if aud_resp.hovered() {
                                ui.painter().rect_filled(
                                    aud_rect,
                                    CornerRadius::same(6),
                                    tab_hover_bg,
                                );
                            }
                            let aud_ico_rect =
                                Rect::from_center_size(aud_rect.center(), Vec2::splat(16.0));
                            paint_speaker_icon(
                                ui.painter(),
                                aud_ico_rect,
                                self.config.enable_audio,
                                if self.config.enable_audio {
                                    pal.text
                                } else {
                                    pal.text_muted
                                },
                            );
                            aud_resp.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::accesskit::Role::Button,
                                    true,
                                    self.config.enable_audio,
                                    "远端声音开关",
                                )
                            });
                            if aud_resp
                                .on_hover_text(if self.config.enable_audio {
                                    "点击静音远端声音"
                                } else {
                                    "点击开启远端声音"
                                })
                                .clicked()
                            {
                                actions.toggle_audio = true;
                            }

                            ui.add_space(4.0);

                            // Signal strength bars + elapsed session duration (click toggles live data panel!)
                            let stats_on = self.config.show_live_stats_overlay;
                            let sig_resp = Frame::new()
                                .fill(if stats_on {
                                    tab_hover_bg
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(7, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let (bar_r, _) = ui.allocate_exact_size(
                                            Vec2::new(15.0, 14.0),
                                            Sense::hover(),
                                        );
                                        paint_signal_bars(
                                            ui.painter(),
                                            bar_r,
                                            sig_bars,
                                            sig_col,
                                            pal.border_strong,
                                        );
                                        ui.label(
                                            RichText::new(&duration_str)
                                                .monospace()
                                                .size(11.5)
                                                .color(pal.text_secondary),
                                        );
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_text(format!(
                                    "{stat_short} · 点击{}右下角实时数据面板",
                                    if stats_on { "隐藏" } else { "显示" }
                                ));
                            if sig_resp.clicked() {
                                actions.toggle_live_stats_overlay = true;
                            }

                            if self.remote_privacy_active {
                                ui.add_space(4.0);
                                let priv_pill = ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("防窥中").size(10.5).color(pal.amber),
                                        )
                                        .fill(pal.amber_soft)
                                        .stroke(Stroke::new(1.0, pal.amber))
                                        .corner_radius(CornerRadius::same(99))
                                        .min_size(Vec2::new(48.0, 20.0)),
                                    )
                                    .on_hover_text("点击关闭远端防窥屏 (Ctrl+Alt+Shift+P)");
                                if priv_pill.clicked() {
                                    actions.toggle_remote_privacy = true;
                                }
                            }
                            if self.viewer_read_only {
                                ui.add_space(4.0);
                                pill(ui, "只读", pal.primary_soft, pal.primary_fg_on_soft);
                            }
                        });
                    });
                });
        } else {
            // E-Gene: Dynamic Liquid Glass Island (100% immersive video, toggleable inside Control Center)
            egui::Area::new(egui::Id::unique("aether_remote_hud"))
                .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 10.0))
                .show(&ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        if !self.hud_expanded {
                            let pill_resp = Frame::new()
                                .fill(pal.hud_bg)
                                .stroke(Stroke::new(1.0, pal.border_strong))
                                .corner_radius(CornerRadius::same(99))
                                .inner_margin(Margin::symmetric(12, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 7.0;
                                        let (sh_r, _) = ui
                                            .allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                                        paint_icon(ui.painter(), sh_r, Icon::Shield, sig_col);
                                        ui.label(semibold_text(&host_title, 12.0, pal.hud_text));
                                        ui.label(mono_text(&duration_str, 11.0, pal.green));
                                        ui.label(mono_text(&stat_short, 11.0, sig_col));
                                        if self.remote_privacy_active {
                                            icon_pill(
                                                ui,
                                                Icon::EyeOff,
                                                "防窥中",
                                                pal.amber_soft,
                                                pal.amber,
                                            );
                                        }
                                        ui.label(medium_text("展开", 11.0, pal.hud_muted));
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_text("展开灵动顶岛 (Ctrl+Alt+Shift+H)");
                            if pill_resp.clicked() {
                                self.hud_expanded = true;
                                self.hud_user_interacted = true;
                                self.hud_auto_collapse_at = None;
                            }
                            return;
                        }

                        // Expanded Dynamic Liquid Glass Island
                        let island_resp = Frame::new()
                            .fill(pal.hud_bg)
                            .stroke(Stroke::new(1.0, pal.border_strong))
                            .corner_radius(CornerRadius::same(99))
                            .inner_margin(Margin::symmetric(12, 6))
                            .shadow(egui::Shadow {
                                offset: [0, 10],
                                blur: 28,
                                spread: 0,
                                color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
                            })
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 7.0;
                                    let (sh_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    paint_icon(ui.painter(), sh_r, Icon::Shield, sig_col);
                                    ui.label(semibold_text(&host_title, 12.0, pal.hud_text))
                                        .on_hover_text(&tech_tip);

                                    if let Some(info) = &self.viewer_session_info {
                                        if !info.displays.is_empty() {
                                            for (idx, disp) in
                                                info.displays.clone().iter().enumerate()
                                            {
                                                let sel = disp.display_id == self.active_display_id
                                                    || (info.displays.len() == 1 && idx == 0);
                                                if ui
                                                    .add(
                                                        egui::Button::new(medium_text(
                                                            format!("屏 {}", idx + 1),
                                                            11.0,
                                                            if sel {
                                                                Color32::WHITE
                                                            } else {
                                                                pal.hud_muted
                                                            },
                                                        ))
                                                        .fill(if sel {
                                                            pal.primary
                                                        } else {
                                                            Color32::TRANSPARENT
                                                        })
                                                        .stroke(Stroke::NONE)
                                                        .corner_radius(CornerRadius::same(99))
                                                        .min_size(Vec2::new(38.0, 22.0)),
                                                    )
                                                    .clicked()
                                                {
                                                    self.hud_user_interacted = true;
                                                    actions.select_display = Some(disp.display_id);
                                                }
                                            }
                                        }
                                    }

                                    ui.label(mono_text(&duration_str, 11.0, pal.green));
                                    hud_sep(ui, &pal);

                                    if hud_menu_toggle_btn(
                                        ui,
                                        &pal,
                                        "控制中心",
                                        self.control_center_open,
                                    )
                                    .clicked()
                                    {
                                        self.hud_user_interacted = true;
                                        self.hud_auto_collapse_at = None;
                                        self.control_center_open = !self.control_center_open;
                                    }
                                    if hud_ghost_btn(
                                        ui,
                                        &pal,
                                        if self.is_fullscreen {
                                            "退全屏"
                                        } else {
                                            "全屏"
                                        },
                                    )
                                    .clicked()
                                    {
                                        actions.toggle_fullscreen = true;
                                    }
                                    if hud_ghost_btn(ui, &pal, "收起").clicked() {
                                        self.hud_expanded = false;
                                        self.control_center_open = false;
                                        self.hud_user_interacted = true;
                                        self.hud_auto_collapse_at = None;
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(semibold_text(
                                                "断开",
                                                11.5,
                                                Color32::WHITE,
                                            ))
                                            .fill(pal.red)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(99))
                                            .min_size(Vec2::new(46.0, 24.0)),
                                        )
                                        .clicked()
                                    {
                                        actions.disconnect_viewer = true;
                                    }
                                });
                            });
                        let ir = island_resp.response.rect;
                        ui.painter().line_segment(
                            [
                                Pos2::new(ir.left() + 18.0, ir.top() + 1.0),
                                Pos2::new(ir.right() - 18.0, ir.top() + 1.0),
                            ],
                            Stroke::new(1.0, pal.glass_highlight),
                        );
                    });
                });
        }

        // Unified Control Center popover panel (anchors cleanly below top bar or floating HUD)
        if self.control_center_open {
            let (anchor, offset) = if docked_top_bar {
                (
                    Align2::RIGHT_TOP,
                    Vec2::new(-12.0, REMOTE_TOP_BAR_HEIGHT_PT + 6.0),
                )
            } else {
                (Align2::CENTER_TOP, Vec2::new(0.0, 52.0))
            };
            egui::Area::new(egui::Id::unique("aether_control_center"))
                .order(egui::Order::Foreground)
                .anchor(anchor, offset)
                .show(&ctx, |ui| {
                    self.build_control_center_popover(ui, &pal, actions);
                });
        }

        // Subtle mid-session host notice banner
        if self.has_video_frame && self.viewer_reconnect_attempt == 0 && !self.control_center_open {
            if let Some((lvl, msg)) = &self.viewer_host_notice {
                let top_offset = if docked_top_bar {
                    REMOTE_TOP_BAR_HEIGHT_PT + 10.0
                } else if self.hud_expanded {
                    56.0
                } else {
                    46.0
                };
                egui::Area::new(egui::Id::unique("aether_live_host_notice"))
                    .anchor(Align2::CENTER_TOP, Vec2::new(0.0, top_offset))
                    .show(&ctx, |ui| {
                        let col = if *lvl >= 2 { pal.red } else { pal.amber };
                        Frame::new()
                            .fill(pal.hud_bg)
                            .stroke(Stroke::new(1.0, col))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(14, 7))
                            .show(ui, |ui| {
                                ui.label(RichText::new(msg).size(11.5).strong().color(col));
                            });
                    });
            }
        }

        // Translucent real-time data transfer overlay (bottom-right, UU Remote style, click-through!)
        if self.has_video_frame && self.config.show_live_stats_overlay {
            self.build_live_stats_overlay(&ctx, &pal, &duration_str);
        }

        // Bottom-left corner badges when Read-Only or Privacy active (never collides with stats panel)
        if self.has_video_frame && (self.viewer_read_only || self.remote_privacy_active) {
            egui::Area::new(egui::Id::unique("aether_corner_status"))
                .interactable(false)
                .anchor(Align2::LEFT_BOTTOM, Vec2::new(14.0, -14.0))
                .show(&ctx, |ui| {
                    ui.horizontal(|ui| {
                        if self.remote_privacy_active {
                            Frame::new()
                                .fill(pal.hud_bg)
                                .stroke(Stroke::new(1.0, pal.amber))
                                .corner_radius(CornerRadius::same(99))
                                .inner_margin(Margin::symmetric(10, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        status_dot(ui, pal.amber, true);
                                        ui.label(
                                            RichText::new("远端防窥屏已开启")
                                                .size(11.0)
                                                .color(pal.amber),
                                        );
                                    });
                                });
                        }
                        if self.viewer_read_only {
                            Frame::new()
                                .fill(pal.hud_bg)
                                .stroke(Stroke::new(1.0, pal.primary_border))
                                .corner_radius(CornerRadius::same(99))
                                .inner_margin(Margin::symmetric(10, 4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("只读观摩 · Ctrl+Alt+Shift+R 恢复")
                                            .size(11.0)
                                            .color(pal.primary_fg_on_soft),
                                    );
                                });
                        }
                    });
                });
        }

        // Clean centered waiting / reconnecting modal
        if !self.has_video_frame || self.viewer_reconnect_attempt > 0 {
            egui::Area::new(egui::Id::unique("aether_waiting_overlay"))
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(&ctx, |ui| {
                    Frame::new()
                        .fill(pal.hud_popover_bg)
                        .stroke(Stroke::new(1.0, pal.hud_border))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::symmetric(28, 22))
                        .show(ui, |ui| {
                            ui.set_min_width(340.0);
                            ui.vertical_centered(|ui| {
                                if self.viewer_reconnect_attempt > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "正在重连 {}（第 {} 次）",
                                            host_title, self.viewer_reconnect_attempt
                                        ))
                                        .size(15.0)
                                        .strong()
                                        .color(pal.amber),
                                    );
                                    if let Some(reason) = &self.viewer_reconnect_reason {
                                        ui.add_space(5.0);
                                        ui.label(
                                            RichText::new(reason).size(11.5).color(pal.hud_muted),
                                        );
                                    }
                                    ui.add_space(14.0);
                                    ui.horizontal(|ui| {
                                        if primary_btn(ui, &pal, "立即重连", Vec2::new(86.0, 28.0))
                                            .clicked()
                                        {
                                            actions.reconnect_viewer_now = true;
                                        }
                                        if secondary_btn(
                                            ui,
                                            &pal,
                                            "返回主界面",
                                            Vec2::new(86.0, 28.0),
                                        )
                                        .clicked()
                                        {
                                            actions.disconnect_viewer = true;
                                        }
                                    });
                                } else if let Some(info) = &self.viewer_session_info {
                                    ui.label(
                                        RichText::new(format!("已连接 {}", info.host_name))
                                            .size(16.0)
                                            .strong()
                                            .color(pal.green),
                                    );
                                    ui.add_space(5.0);
                                    ui.label(
                                        RichText::new(format!(
                                            "{}×{} · {:?} · 等待首帧画面…",
                                            info.display_width, info.display_height, info.codec
                                        ))
                                        .size(12.0)
                                        .color(pal.hud_muted),
                                    );
                                    if let Some((lvl, msg)) = &self.viewer_host_notice {
                                        ui.add_space(10.0);
                                        let col = if *lvl >= 2 { pal.red } else { pal.amber };
                                        ui.label(RichText::new(msg).size(12.0).color(col));
                                    }
                                    ui.add_space(14.0);
                                    if secondary_btn(ui, &pal, "取消并返回", Vec2::new(96.0, 28.0))
                                        .clicked()
                                    {
                                        actions.disconnect_viewer = true;
                                    }
                                } else {
                                    ui.label(
                                        RichText::new(format!("正在连接 {host_title}…"))
                                            .size(16.0)
                                            .strong()
                                            .color(pal.hud_text),
                                    );
                                    ui.add_space(5.0);
                                    ui.label(
                                        RichText::new("正在协商零信任加密隧道与 P2P 物理网卡直连")
                                            .size(11.5)
                                            .color(pal.hud_muted),
                                    );
                                    ui.add_space(14.0);
                                    if secondary_btn(ui, &pal, "取消并返回", Vec2::new(96.0, 28.0))
                                        .clicked()
                                    {
                                        actions.disconnect_viewer = true;
                                    }
                                }
                            });
                        });
                });
        }

        self.build_toast_overlay(&ctx, &pal, true);
        paint_window_frame_border(&ctx, &pal, !self.is_fullscreen && !self.is_maximized);
    }

    fn build_live_stats_overlay(
        &self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        duration_str: &str,
    ) {
        let (path_txt, path_col, fps_txt, bitrate_txt, rtt_txt, frm_txt, loss_txt) =
            if let Some(t) = &self.viewer_telemetry {
                let (pt, pc) = match t.path_mode {
                    PathMode::DirectP2p => ("UDP P2P", pal.green),
                    PathMode::RelayFallback => ("Relay MoQ", pal.amber),
                };
                (
                    pt,
                    pc,
                    format!("{:.0} fps", t.fps),
                    format_bitrate_human(t.bitrate_kbps),
                    format!("{:.0} ms", t.rtt_ms),
                    format!("{:.0} ms frm.", t.decode_ms),
                    format!("{:.1}% loss", t.packet_loss_pct),
                )
            } else {
                (
                    "Connecting",
                    pal.amber,
                    "0 fps".to_string(),
                    "0 Kbps".to_string(),
                    "— ms".to_string(),
                    "— ms frm.".to_string(),
                    "0.0% loss".to_string(),
                )
            };

        let (res_w, res_h) = self
            .presenter
            .as_ref()
            .map(|p| p.renderer.video_dimensions())
            .filter(|&(w, h)| w > 1 && h > 1)
            .or_else(|| {
                self.viewer_session_info
                    .as_ref()
                    .map(|i| (i.display_width, i.display_height))
            })
            .unwrap_or((0, 0));
        let codec_tag = self
            .viewer_session_info
            .as_ref()
            .map(|i| format!("{:?}", i.codec))
            .unwrap_or_default();
        let res_line = if codec_tag.is_empty() {
            format_resolution_tag(res_w, res_h)
        } else {
            format!("{} · {}", format_resolution_tag(res_w, res_h), codec_tag)
        };

        egui::Area::new(egui::Id::unique("aether_live_stats_overlay"))
            .interactable(false)
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-14.0, -14.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(pal.telemetry_bg)
                    .stroke(Stroke::new(1.0, pal.telemetry_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(11, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(108.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let white = Color32::from_rgba_unmultiplied(245, 248, 252, 236);
                        let sub = Color32::from_rgba_unmultiplied(210, 220, 234, 215);
                        ui.label(
                            RichText::new(duration_str)
                                .monospace()
                                .size(11.5)
                                .color(white),
                        );
                        ui.label(
                            RichText::new(path_txt)
                                .monospace()
                                .size(11.5)
                                .strong()
                                .color(path_col),
                        );
                        ui.label(RichText::new(fps_txt).monospace().size(11.5).color(white));
                        ui.label(
                            RichText::new(bitrate_txt)
                                .monospace()
                                .size(11.5)
                                .color(white),
                        );
                        ui.label(RichText::new(rtt_txt).monospace().size(11.5).color(white));
                        ui.label(RichText::new(frm_txt).monospace().size(11.5).color(sub));
                        ui.label(RichText::new(loss_txt).monospace().size(11.5).color(sub));
                        ui.label(RichText::new(res_line).monospace().size(11.0).color(sub));
                    });
            });
    }

    fn build_control_center_popover(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        Frame::new()
            .fill(pal.hud_popover_bg)
            .stroke(Stroke::new(1.0, pal.hud_border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(14))
            .shadow(egui::Shadow {
                offset: [0, 8],
                blur: 24,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 110),
            })
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(326.0);

                    // Header row
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("控制中心")
                                .size(13.5)
                                .strong()
                                .color(pal.hud_text),
                        );
                        if let Some(t) = &self.viewer_telemetry {
                            let is_p2p = t.path_mode == PathMode::DirectP2p;
                            pill(
                                ui,
                                &format!("{} · {:.0}ms", path_label(t.path_mode), t.rtt_ms),
                                if is_p2p { pal.green_soft } else { pal.amber_soft },
                                if is_p2p { pal.green } else { pal.amber },
                            );
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if hud_ghost_btn(ui, pal, "×").clicked() {
                                self.control_center_open = false;
                            }
                        });
                    });

                    ui.add_space(8.0);

                    // 3 clean tabs inside Control Center
                    ui.columns(3, |cols| {
                        for (idx, (tab, lbl)) in [
                            (ControlCenterTab::DisplayAndHud, "画面与浮窗"),
                            (ControlCenterTab::InputAndMedia, "键鼠与音画"),
                            (ControlCenterTab::ActionsAndPower, "快捷操作"),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            if hud_opt_btn(&mut cols[idx], pal, lbl, self.control_center_tab == tab)
                                .clicked()
                            {
                                self.control_center_tab = tab;
                            }
                        }
                    });

                    ui.add_space(10.0);

                    match self.control_center_tab {
                        ControlCenterTab::DisplayAndHud => {
                            if let Some(info) = &self.viewer_session_info {
                                if info.displays.len() > 1 {
                                    ui.label(RichText::new("远端屏幕切换").size(11.0).color(pal.hud_muted));
                                    ui.add_space(4.0);
                                    for (idx, disp) in info.displays.clone().iter().enumerate() {
                                        let active = disp.display_id == self.active_display_id;
                                        let lbl = format!(
                                            "显示屏 {} · {} ({}×{})",
                                            idx + 1,
                                            truncate_chars(&disp.name, 16),
                                            disp.width,
                                            disp.height
                                        );
                                        if hud_opt_btn(ui, pal, &lbl, active).clicked() && !active {
                                            actions.select_display = Some(disp.display_id);
                                        }
                                        ui.add_space(3.0);
                                    }
                                    subtle_divider(ui, pal);
                                }
                            }

                            ui.label(RichText::new("画质模式").size(11.0).color(pal.hud_muted));
                            ui.add_space(4.0);
                            ui.columns(3, |cols| {
                                for (idx, (preset, lbl)) in [
                                    (QualityPreset::CodingSharp, "锐利代码"),
                                    (QualityPreset::Smooth, "流畅动态"),
                                    (QualityPreset::BandwidthSaver, "弱网省流"),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    if hud_opt_btn(
                                        &mut cols[idx],
                                        pal,
                                        lbl,
                                        self.config.quality_preset == preset,
                                    )
                                    .clicked()
                                    {
                                        actions.set_live_quality = Some(preset);
                                    }
                                }
                            });

                            ui.add_space(8.0);
                            ui.label(RichText::new("帧率与画面缩放").size(11.0).color(pal.hud_muted));
                            ui.add_space(4.0);
                            ui.columns(3, |cols| {
                                for (idx, fps) in [30u32, 60, 120].into_iter().enumerate() {
                                    if hud_opt_btn(
                                        &mut cols[idx],
                                        pal,
                                        &format!("{fps} FPS"),
                                        self.config.target_fps == fps,
                                    )
                                    .clicked()
                                    {
                                        actions.set_live_fps = Some(fps);
                                    }
                                }
                            });
                            ui.add_space(4.0);
                            let cur_scale =
                                DisplayScaleMode::from_str_key(&self.config.display_scale_mode);
                            ui.columns(3, |cols| {
                                for (idx, (mode, lbl)) in [
                                    (DisplayScaleMode::Fit, "自适应"),
                                    (DisplayScaleMode::Actual1to1, "1:1 原尺寸"),
                                    (DisplayScaleMode::Stretch, "拉伸填满"),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    if hud_opt_btn(&mut cols[idx], pal, lbl, cur_scale == mode)
                                        .clicked()
                                    {
                                        actions.set_scale_mode = Some(mode);
                                    }
                                }
                            });

                            subtle_divider(ui, pal);
                            ui.label(
                                RichText::new("控制栏与实时数据浮窗")
                                    .size(11.0)
                                    .color(pal.hud_muted),
                            );
                            ui.add_space(4.0);
                            let is_topbar = self.config.remote_hud_style != "floating";
                            ui.columns(2, |cols| {
                                if hud_opt_btn(&mut cols[0], pal, "UU 融合顶栏", is_topbar)
                                    .clicked()
                                {
                                    actions.set_remote_hud_style = Some("topbar");
                                }
                                if hud_opt_btn(
                                    &mut cols[1],
                                    pal,
                                    "灵动玻璃顶岛",
                                    !is_topbar,
                                )
                                .clicked()
                                {
                                    actions.set_remote_hud_style = Some("floating");
                                }
                            });
                            ui.add_space(6.0);
                            let mut show_stats = self.config.show_live_stats_overlay;
                            if hud_switch_row(
                                ui,
                                pal,
                                "右下角半透明实时数据面板",
                                &mut show_stats,
                            ) {
                                actions.toggle_live_stats_overlay = true;
                            }
                            ui.add_space(4.0);
                            ui.columns(2, |cols| {
                                if hud_opt_btn(
                                    &mut cols[0],
                                    pal,
                                    if self.is_fullscreen { "退出全屏 (F11)" } else { "全屏显示 (F11)" },
                                    self.is_fullscreen,
                                )
                                .clicked()
                                {
                                    actions.toggle_fullscreen = true;
                                }
                                if hud_opt_btn(&mut cols[1], pal, "收起顶栏", false).clicked() {
                                    self.hud_expanded = false;
                                    self.control_center_open = false;
                                    self.hud_user_interacted = true;
                                }
                            });
                        }
                        ControlCenterTab::InputAndMedia => {
                            let mut audio = self.config.enable_audio;
                            if hud_switch_row(ui, pal, "远端系统声音", &mut audio) {
                                actions.toggle_audio = true;
                            }
                            let mut clip = self.config.enable_clipboard_sync;
                            if hud_switch_row(ui, pal, "双向剪贴板同步", &mut clip) {
                                actions.toggle_clipboard_sync = true;
                            }
                            let mut swap_mod =
                                self.config.modifier_map == ModifierMapMode::OfficeProductivity;
                            if hud_switch_row(ui, pal, "Ctrl / Cmd 键位互换", &mut swap_mod) {
                                actions.toggle_modifier_map = true;
                            }
                            let mut inv_scroll = self.config.invert_scroll;
                            if hud_switch_row(ui, pal, "自然滚动方向", &mut inv_scroll) {
                                actions.toggle_invert_scroll = true;
                            }
                            subtle_divider(ui, pal);
                            let mut ro = self.viewer_read_only;
                            if hud_switch_row(
                                ui,
                                pal,
                                "只读观摩（禁用键鼠）",
                                &mut ro,
                            ) {
                                actions.toggle_view_only = true;
                            }
                            let mut priv_on = self.remote_privacy_active;
                            if hud_switch_row(
                                ui,
                                pal,
                                "远端防窥屏（黑屏/屏保）",
                                &mut priv_on,
                            ) {
                                actions.toggle_remote_privacy = true;
                            }
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "快捷键：F11 全屏 · Ctrl+Alt+Shift+H 顶栏 · P 防窥 · R 只读 · S 截图",
                                )
                                .size(10.5)
                                .color(pal.hud_muted),
                            );
                        }
                        ControlCenterTab::ActionsAndPower => {
                            ui.label(RichText::new("远端系统快捷键").size(11.0).color(pal.hud_muted));
                            ui.add_space(5.0);
                            let rows = [
                                (
                                    (Some(SystemShortcut::CtrlAltDel), "Ctrl+Alt+Del"),
                                    (Some(SystemShortcut::TaskManager), "任务管理器"),
                                ),
                                (
                                    (Some(SystemShortcut::LockScreen), "锁定远端"),
                                    (Some(SystemShortcut::ShowDesktop), "显示桌面"),
                                ),
                                (
                                    (Some(SystemShortcut::SwitchWindow), "切换窗口"),
                                    (Some(SystemShortcut::SpotlightOrSearch), "系统搜索"),
                                ),
                            ];
                            for ((sc_l, lbl_l), (sc_r, lbl_r)) in rows {
                                ui.columns(2, |cols| {
                                    if hud_opt_btn(&mut cols[0], pal, lbl_l, false).clicked() {
                                        actions.send_system_shortcut = sc_l;
                                        self.control_center_open = false;
                                    }
                                    if hud_opt_btn(&mut cols[1], pal, lbl_r, false).clicked() {
                                        actions.send_system_shortcut = sc_r;
                                        self.control_center_open = false;
                                    }
                                });
                                ui.add_space(4.0);
                            }

                            if hud_opt_btn(ui, pal, "保存无损 PNG 截图  (Ctrl+Alt+Shift+S)", false)
                                .clicked()
                            {
                                actions.capture_screenshot = true;
                                self.control_center_open = false;
                            }

                            subtle_divider(ui, pal);
                            ui.label(
                                RichText::new("远端电源（需被控端允许）")
                                    .size(11.0)
                                    .color(pal.hud_muted),
                            );
                            ui.add_space(5.0);
                            ui.columns(3, |cols| {
                                if hud_opt_btn(&mut cols[0], pal, "睡眠", false).clicked() {
                                    actions.send_remote_power = Some(RemotePowerAction::Sleep);
                                    self.control_center_open = false;
                                }
                                if hud_opt_btn(&mut cols[1], pal, "重启", false).clicked() {
                                    actions.send_remote_power = Some(RemotePowerAction::Restart);
                                    self.control_center_open = false;
                                }
                                if cols[2]
                                    .add_sized(
                                        [cols[2].available_width(), 26.0],
                                        egui::Button::new(
                                            RichText::new("关机").size(11.5).color(pal.red_fg),
                                        )
                                        .fill(pal.red_soft)
                                        .stroke(Stroke::new(1.0, pal.red_border))
                                        .corner_radius(CornerRadius::same(6)),
                                    )
                                    .clicked()
                                {
                                    actions.send_remote_power = Some(RemotePowerAction::Shutdown);
                                    self.control_center_open = false;
                                }
                            });
                        }
                    }

                    subtle_divider(ui, pal);
                    if ui
                        .add_sized(
                            [ui.available_width(), 28.0],
                            egui::Button::new(
                                RichText::new("断开本次远控并返回主界面")
                                    .size(12.0)
                                    .strong()
                                    .color(pal.red_fg),
                            )
                            .fill(pal.red_soft)
                            .stroke(Stroke::new(1.0, pal.red_border))
                            .corner_radius(CornerRadius::same(7)),
                        )
                        .clicked()
                    {
                        actions.disconnect_viewer = true;
                    }
                });
            });
    }
}

fn hud_sep(ui: &mut egui::Ui, pal: &AetherPalette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 15.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, pal.hud_border);
}

fn hud_ghost_btn(ui: &mut egui::Ui, pal: &AetherPalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(11.5).color(pal.hud_text))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(26.0, 24.0)),
    )
}

fn hud_menu_toggle_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    label: &str,
    active: bool,
) -> egui::Response {
    let fill = if active {
        pal.primary_soft
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.0, pal.primary_border)
    } else {
        Stroke::NONE
    };
    let fg = if active {
        pal.primary_fg_on_soft
    } else {
        pal.hud_text
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(11.5).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

fn hud_opt_btn(
    ui: &mut egui::Ui,
    pal: &AetherPalette,
    label: &str,
    active: bool,
) -> egui::Response {
    let fill = if active {
        pal.primary_soft
    } else {
        pal.hud_hover
    };
    let stroke = if active {
        Stroke::new(1.0, pal.primary_border)
    } else {
        Stroke::new(1.0, pal.hud_border)
    };
    let fg = if active {
        pal.primary_fg_on_soft
    } else {
        pal.hud_text
    };
    ui.add_sized(
        [ui.available_width(), 26.0],
        egui::Button::new(RichText::new(label).size(11.5).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(6)),
    )
}

fn hud_switch_row(ui: &mut egui::Ui, pal: &AetherPalette, label: &str, val: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(pal.hud_text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toggle_switch(ui, label, val, pal).changed() {
                changed = true;
            }
        });
    });
    ui.add_space(3.0);
    changed
}

#[allow(dead_code)]
fn dirs_download_fallback(file_name: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads").join(file_name);
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Downloads").join(file_name);
    }
    PathBuf::from(file_name)
}

fn paint_modal_backdrop(ctx: &egui::Context, id_salt: &str, mut on_dismiss: impl FnMut()) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique(id_salt))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(6, 10, 18, 150));
            if resp.clicked() {
                on_dismiss();
            }
        });
}

pub(crate) fn show_dashboard_dialog(
    ctx: &egui::Context,
    pal: &AetherPalette,
    title: &str,
    width: f32,
    content: impl FnOnce(&mut egui::Ui),
) -> bool {
    if NATIVE_WINDOW_CHROME {
        let rect = ctx.content_rect();
        let body_height = (rect.height() - 64.0).max(0.0);
        let response = egui::Modal::new(egui::Id::unique(title))
            .frame(modal_dialog_frame(pal))
            .backdrop_color(Color32::from_rgba_unmultiplied(6, 10, 18, 150))
            .show(ctx, |ui| {
                ui.set_width(width.min((rect.width() - 64.0).max(0.0)));
                ui.set_max_height(body_height);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(body_height)
                    .show(ui, content);
            });
        response.should_close()
    } else {
        egui::Window::new(title)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .max_width(width)
            .frame(modal_dialog_frame(pal))
            .show(ctx, content);
        false
    }
}

pub(crate) fn dialog_close_button(ui: &mut egui::Ui, pal: &AetherPalette) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, "关闭"));
    if response.hovered() {
        ui.painter().rect_filled(rect, 6.0, pal.bg_elevated);
    }
    paint_icon(
        ui.painter(),
        rect.shrink(5.0),
        Icon::Close,
        pal.text_secondary,
    );
    paint_keyboard_focus(ui, &response, rect, 6, pal);
    response.clicked()
}

fn modal_dialog_frame(pal: &AetherPalette) -> Frame {
    Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0, pal.border_strong))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(20))
        .shadow(egui::Shadow {
            offset: [0, 14],
            blur: 36,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 160 } else { 44 }),
        })
}

/// Paint a crisp, scannable QR code with white quiet zone, rounded frame, and centered
/// official AetherDesk Brand Logo badge.
fn paint_qr_matrix(painter: &egui::Painter, rect: Rect, matrix: &aether_core::audit::QrMatrix) {
    painter.rect_filled(rect, CornerRadius::same(14), Color32::WHITE);
    let n = matrix.size as usize;
    if n == 0 || matrix.modules.len() < n * n {
        return;
    }
    let quiet = 14.0;
    let inner = rect.shrink(quiet);
    let cell = inner.width() / (n as f32);
    let dark = Color32::from_rgb(10, 16, 30);

    // Reserve a tiny 16% center area for the official Logo (well within EcLevel::M 15% recovery!)
    let center_clear = Rect::from_center_size(inner.center(), Vec2::splat(inner.width() * 0.17));

    for row in 0..n {
        for col in 0..n {
            if matrix.modules[row * n + col] == 1 {
                let x = inner.left() + col as f32 * cell;
                let y = inner.top() + row as f32 * cell;
                let mrect = Rect::from_min_size(Pos2::new(x, y), Vec2::splat(cell + 0.35));
                if !mrect.intersects(center_clear) {
                    painter.rect_filled(mrect, 0.0, dark);
                }
            }
        }
    }

    // White backing + official AetherDesk Brand Logo emblem in center
    let badge_bg = Rect::from_center_size(inner.center(), Vec2::splat(inner.width() * 0.19));
    painter.rect_filled(badge_bg, CornerRadius::same(8), Color32::WHITE);
    paint_brand_logo(painter, badge_bg.shrink(3.0));
}

fn mask_share_uri_for_preview(uri: &str) -> String {
    let Some((prefix, query)) = uri.split_once('?') else {
        return uri.to_string();
    };
    let masked: Vec<String> = query
        .split('&')
        .map(|kv| {
            if let Some((k, _)) = kv.split_once('=') {
                if matches!(k, "token" | "relay_token" | "code" | "assist") {
                    return format!("{k}=******");
                }
            }
            kv.to_string()
        })
        .collect();
    format!("{prefix}?{}", masked.join("&"))
}

#[cfg(test)]
mod desktop_layout_tests {
    use super::*;

    #[test]
    fn mac_sidebar_and_content_share_the_top_edge_at_compact_and_wide_sizes() {
        for width in [860.0, 1200.0, 1920.0] {
            let stage = Rect::from_min_size(Pos2::new(8.0, 44.0), Vec2::new(width, 516.0));
            let (dock, content) = mac_dashboard_bounds(stage);
            assert_eq!(dock.top(), content.top());
            assert_eq!(content.left() - dock.right(), 16.0);
            assert_eq!(dock.left() - stage.left(), stage.right() - content.right());
            assert!(content.width() <= 1008.0);
            assert!(content.height() > 400.0);
        }
    }

    #[test]
    fn mac_device_cards_fit_a_compact_grid_and_stop_growing_on_wide_screens() {
        assert_eq!(mac_device_grid(600.0, 4), (1, 416.0));
        assert_eq!(mac_device_grid(740.0, 4), (2, 740.0));
        assert_eq!(mac_device_grid(1008.0, 4), (2, 844.0));
        assert_eq!(mac_device_grid(1008.0, 1), (1, 416.0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_dialog_scrolls_long_content_and_dismisses_on_escape() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(860.0, 560.0));
        let palette = AetherPalette::for_mode(false);
        let mut dismiss = false;
        for escape in [false, true] {
            let events = if escape {
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]
            } else {
                Vec::new()
            };
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |_| {
                    dismiss = show_dashboard_dialog(&ctx, &palette, "preview", 460.0, |ui| {
                        assert!(ui.clip_rect().height() <= screen.height() - 60.0);
                        for _ in 0..48 {
                            ui.label("混排 Mixed text");
                        }
                    });
                },
            );
            output.textures_delta.clear();
            assert_eq!(dismiss, escape);
        }
    }
}
