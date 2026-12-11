//! Unified Phosphor Icons v2.1.1 (Regular, 256×256 optical grid) renderer for `AetherDesk`.
//!
//! Uses the authentic embedded `Phosphor.ttf` icon font registered under `FONT_FAMILY_ICONS`
//! so every icon across Windows, macOS, and Linux renders with true Bezier curves, uniform
//! optical stroke weight, and crisp subpixel anti-aliasing — zero Emoji, zero crude polylines.

use egui::{Align2, Color32, FontFamily, FontId, Painter, Rect, RichText};

use crate::fonts::FONT_FAMILY_ICONS;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Grid,
    Radio,
    Terminal,
    Settings,
    Monitor,
    Desktop,
    Laptop,
    Shield,
    Sliders,
    Volume,
    VolumeOff,
    EyeOff,
    Network,
    ArrowsLeftRight,
    Folder,
    Plus,
    PlusCircle,
    Sun,
    Moon,
    Maximize,
    MinimizeWin,
    MaximizeWin,
    RestoreWin,
    Close,
    Sparkles,
    Search,
    Refresh,
    Copy,
    Power,
    ArrowLeft,
    Trash,
    Pencil,
    Play,
    Stop,
    Wifi,
    ClockHistory,
    DotsThree,
    CheckCircle,
    WarningCircle,
    Info,
    CaretRight,
    Link,
    Globe,
    Lock,
    Plug,
    ListBullets,
    PopOut,
    DockIn,
    ArrowRight,
    File,
    Upload,
    Download,
    House,
    FolderPlus,
    QrCode,
    Scan,
    ShareNetwork,
    ClipboardText,
    DeviceMobile,
}

impl Icon {
    /// Exact official Unicode codepoint in `@phosphor-icons/web@2.1.1/src/regular/Phosphor.ttf`.
    pub const fn glyph(self) -> &'static str {
        match self {
            Icon::Grid => "\u{e464}",            // squares-four
            Icon::Radio => "\u{e0f2}",           // broadcast
            Icon::Terminal => "\u{eae8}",        // terminal-window
            Icon::Settings => "\u{e272}",        // gear-six
            Icon::Monitor => "\u{e32e}",         // monitor
            Icon::Desktop => "\u{e560}",         // desktop
            Icon::Laptop => "\u{e586}",          // laptop
            Icon::Shield => "\u{e40c}",          // shield-check
            Icon::Sliders => "\u{e434}",         // sliders-horizontal
            Icon::Volume => "\u{e44a}",          // speaker-high
            Icon::VolumeOff => "\u{e45a}",       // speaker-slash
            Icon::EyeOff => "\u{e224}",          // eye-slash
            Icon::Network => "\u{eb5a}",         // plugs-connected
            Icon::ArrowsLeftRight => "\u{e0a0}", // arrows-left-right
            Icon::Folder => "\u{e25a}",          // folder-simple
            Icon::Plus => "\u{e3d4}",            // plus
            Icon::PlusCircle => "\u{e3d6}",      // plus-circle
            Icon::Sun => "\u{e472}",             // sun
            Icon::Moon => "\u{e330}",            // moon
            Icon::Maximize => "\u{e0a2}",        // arrows-out
            Icon::MinimizeWin => "\u{e32a}",     // minus
            Icon::MaximizeWin => "\u{e45e}",     // square
            Icon::RestoreWin => "\u{e1ce}",      // corners-in
            Icon::Close => "\u{e4f6}",           // x
            Icon::Sparkles => "\u{e6a2}",        // sparkle
            Icon::Search => "\u{e30c}",          // magnifying-glass
            Icon::Refresh => "\u{e094}",         // arrows-clockwise
            Icon::Copy => "\u{e1ca}",            // copy
            Icon::Power => "\u{e3da}",           // power
            Icon::ArrowLeft => "\u{e058}",       // arrow-left
            Icon::Trash => "\u{e4a6}",           // trash
            Icon::Pencil => "\u{e3b4}",          // pencil-simple
            Icon::Play => "\u{e3d0}",            // play
            Icon::Stop => "\u{e46c}",            // stop
            Icon::Wifi => "\u{e4ea}",            // wifi-high
            Icon::ClockHistory => "\u{e1a0}",    // clock-counter-clockwise
            Icon::DotsThree => "\u{e1fe}",       // dots-three
            Icon::CheckCircle => "\u{e184}",     // check-circle
            Icon::WarningCircle => "\u{e4e2}",   // warning-circle
            Icon::Info => "\u{e2ce}",            // info
            Icon::CaretRight => "\u{e13a}",      // caret-right
            Icon::Link => "\u{e2e2}",            // link
            Icon::Globe => "\u{e288}",           // globe
            Icon::Lock => "\u{e308}",            // lock-simple
            Icon::Plug => "\u{e946}",            // plug
            Icon::ListBullets => "\u{e2f2}",     // list-bullets
            Icon::PopOut => "\u{e5de}",          // arrow-square-out
            Icon::DockIn => "\u{e09e}",          // arrows-in-simple
            Icon::ArrowRight => "\u{e06c}",      // arrow-right
            Icon::File => "\u{e230}",            // file
            Icon::Upload => "\u{e4c0}",          // upload-simple
            Icon::Download => "\u{e20c}",        // download-simple
            Icon::House => "\u{e2c2}",           // house
            Icon::FolderPlus => "\u{e258}",      // folder-plus
            Icon::QrCode => "\u{e3e6}",          // qr-code
            Icon::Scan => "\u{ebb6}",            // scan
            Icon::ShareNetwork => "\u{e408}",    // share-network
            Icon::ClipboardText => "\u{e198}",   // clipboard-text
            Icon::DeviceMobile => "\u{e1e0}",    // device-mobile
        }
    }
}

/// Paint the official AetherDesk Spatial Portal Prism Logo cleanly as GPU vector geometry
/// at any optical size (16pt tray/titlebar, 44pt Host Safety Orb, QR center emblem, etc.).
pub fn paint_brand_logo(painter: &Painter, rect: Rect) {
    let w = rect.width();
    let h = rect.height();
    let r = (w.min(h) * 0.24).clamp(3.0, 24.0);

    // Base cosmic obsidian-to-cobalt squircle
    painter.rect_filled(rect, r, Color32::from_rgb(15, 29, 62));
    // Lower-right cobalt glow accent
    let inner = rect.shrink((w * 0.04).max(0.5));
    painter.rect_filled(
        Rect::from_min_max(
            egui::pos2(
                inner.left() + inner.width() * 0.25,
                inner.top() + inner.height() * 0.35,
            ),
            inner.max,
        ),
        r * 0.8,
        Color32::from_rgba_unmultiplied(37, 99, 235, 110),
    );
    // Subtle top specular highlight rim
    painter.rect_stroke(
        rect.shrink(0.5),
        r,
        egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(186, 230, 253, 85)),
        egui::StrokeKind::Inside,
    );

    let pt = |u: f32, v: f32| egui::pos2(rect.left() + w * u, rect.top() + h * v);

    // Left luminous prism wing (ice-white -> sky-cyan)
    let left_wing = vec![
        pt(0.50, 0.20),
        pt(0.24, 0.78),
        pt(0.37, 0.78),
        pt(0.50, 0.47),
    ];
    painter.add(egui::Shape::convex_polygon(
        left_wing,
        Color32::from_rgb(196, 238, 255),
        egui::Stroke::NONE,
    ));

    // Right cobalt-sky wing
    let right_wing = vec![
        pt(0.50, 0.20),
        pt(0.76, 0.78),
        pt(0.63, 0.78),
        pt(0.50, 0.47),
    ];
    painter.add(egui::Shape::convex_polygon(
        right_wing,
        Color32::from_rgb(56, 178, 248),
        egui::Stroke::NONE,
    ));

    // Luminous P2P gateway bridge pill + central node spark
    let pill_rect = Rect::from_center_size(pt(0.50, 0.625), egui::vec2(w * 0.24, h * 0.085));
    painter.rect_filled(
        pill_rect,
        pill_rect.height() * 0.5,
        Color32::from_rgb(236, 248, 255),
    );
    painter.circle_filled(
        pt(0.50, 0.625),
        (w.min(h) * 0.028).max(1.2),
        Color32::from_rgb(2, 132, 199),
    );
}

/// Build an inline `RichText` Phosphor icon glyph for labels/menus if needed.
#[allow(dead_code)]
pub fn icon_rich_text(icon: Icon, size: f32, color: Color32) -> RichText {
    RichText::new(icon.glyph())
        .font(FontId::new(
            size,
            FontFamily::Name(FONT_FAMILY_ICONS.into()),
        ))
        .color(color)
}

/// Paint an authentic Phosphor glyph optically centered within `rect`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 1.0 {
        return;
    }
    let font_id = FontId::new(s, FontFamily::Name(FONT_FAMILY_ICONS.into()));
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon.glyph(),
        font_id,
        color,
    );
}
