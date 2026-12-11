//! Unified Typography, 3-Weight Hierarchy, and Spatial Bento Glass Design Tokens
//! locked to `design/DESIGN.md` & `design/tokens.css` (A+E Fusion Standard).

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Shadow, Stroke,
    Visuals,
};
use tracing::{debug, info};

pub const FONT_FAMILY_MEDIUM: &str = "aether_medium";
pub const FONT_FAMILY_SEMIBOLD: &str = "aether_semibold";
pub const FONT_FAMILY_ICONS: &str = "aether_icons";

/// Embedded official Phosphor Icons Regular v2.1.1 (MIT) for uniform designer-grade iconography.
static PHOSPHOR_ICONS_TTF: &[u8] = include_bytes!("../assets/fonts/Phosphor.ttf");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Dark,
    Light,
}

impl ThemePreference {
    pub fn from_str_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }

    pub fn as_str_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Dark => "深色",
            Self::Light => "浅色",
        }
    }

    pub fn resolve_dark(self, system_is_dark: bool) -> bool {
        match self {
            Self::System => system_is_dark,
            Self::Dark => true,
            Self::Light => false,
        }
    }

    pub fn window_theme(self) -> Option<winit::window::Theme> {
        match self {
            Self::System => None,
            Self::Dark => Some(winit::window::Theme::Dark),
            Self::Light => Some(winit::window::Theme::Light),
        }
    }
}

/// Canonical Spatial Bento Glass palette (`design/tokens.css` Spatial Dark & Porcelain Light).
#[derive(Debug, Clone, Copy)]
pub struct AetherPalette {
    pub is_dark: bool,
    pub bg_canvas: Color32,
    pub bg_chrome: Color32,
    pub bg_dock: Color32,
    pub bg_card: Color32,
    pub bg_elevated: Color32,
    pub bg_input: Color32,
    pub bg_tab_active: Color32,
    pub glass_highlight: Color32,
    pub ambient_glow_a: Color32,
    pub ambient_glow_b: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub primary: Color32,
    pub primary_soft: Color32,
    pub primary_border: Color32,
    pub primary_fg_on_soft: Color32,
    pub green: Color32,
    pub green_soft: Color32,
    pub amber: Color32,
    pub amber_soft: Color32,
    pub red: Color32,
    pub red_soft: Color32,
    pub red_fg: Color32,
    pub red_border: Color32,
    pub switch_off: Color32,
    pub hud_bg: Color32,
    pub hud_popover_bg: Color32,
    pub hud_border: Color32,
    pub hud_hover: Color32,
    pub hud_text: Color32,
    pub hud_muted: Color32,
    pub telemetry_bg: Color32,
    pub telemetry_border: Color32,
    pub term_bg: Color32,
    pub chart_bg: Color32,
    pub chart_grid: Color32,
}

impl AetherPalette {
    pub fn for_mode(is_dark: bool) -> Self {
        if is_dark {
            Self::dark()
        } else {
            let mut palette = Self::light();
            if cfg!(target_os = "macos") {
                palette.text_muted = Color32::from_rgb(82, 98, 121);
                palette.green = Color32::from_rgb(21, 128, 61);
                palette.amber = Color32::from_rgb(146, 64, 14);
            }
            palette
        }
    }

    pub fn primary_button_text(&self) -> Color32 {
        if cfg!(target_os = "macos") && self.is_dark {
            self.bg_canvas
        } else {
            Color32::WHITE
        }
    }

    /// Spatial Dark — deep titanium canvas (`#0A0E17`), subtle top specular rim, sky-blue accent.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            bg_canvas: Color32::from_rgb(10, 14, 23),
            bg_chrome: Color32::from_rgb(14, 19, 31),
            bg_dock: Color32::from_rgba_unmultiplied(20, 27, 42, 236),
            bg_card: Color32::from_rgba_unmultiplied(20, 27, 42, 232),
            bg_elevated: Color32::from_rgba_unmultiplied(30, 39, 59, 235),
            bg_input: Color32::from_rgb(12, 16, 26),
            bg_tab_active: Color32::from_rgb(28, 36, 54),
            glass_highlight: Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            ambient_glow_a: Color32::from_rgba_unmultiplied(56, 189, 248, 22),
            ambient_glow_b: Color32::from_rgba_unmultiplied(99, 102, 241, 22),
            border: Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            border_strong: Color32::from_rgba_unmultiplied(255, 255, 255, 46),
            divider: Color32::from_rgba_unmultiplied(255, 255, 255, 16),
            text: Color32::from_rgb(244, 247, 252),
            text_secondary: Color32::from_rgb(199, 210, 227),
            text_muted: Color32::from_rgb(132, 148, 173),
            primary: Color32::from_rgb(59, 130, 246),
            primary_soft: Color32::from_rgba_unmultiplied(56, 189, 248, 36),
            primary_border: Color32::from_rgba_unmultiplied(56, 189, 248, 92),
            primary_fg_on_soft: Color32::from_rgb(186, 230, 253),
            green: Color32::from_rgb(52, 211, 153),
            green_soft: Color32::from_rgba_unmultiplied(52, 211, 153, 36),
            amber: Color32::from_rgb(251, 191, 36),
            amber_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 38),
            red: Color32::from_rgb(225, 29, 72),
            red_soft: Color32::from_rgba_unmultiplied(251, 113, 133, 38),
            red_fg: Color32::from_rgb(253, 164, 175),
            red_border: Color32::from_rgba_unmultiplied(251, 113, 133, 96),
            switch_off: Color32::from_rgb(48, 59, 82),
            hud_bg: Color32::from_rgba_unmultiplied(13, 18, 30, 232),
            hud_popover_bg: Color32::from_rgba_unmultiplied(16, 22, 36, 246),
            hud_border: Color32::from_rgba_unmultiplied(255, 255, 255, 36),
            hud_hover: Color32::from_rgba_unmultiplied(255, 255, 255, 20),
            hud_text: Color32::from_rgb(244, 247, 252),
            hud_muted: Color32::from_rgb(148, 163, 184),
            telemetry_bg: Color32::from_rgba_unmultiplied(10, 14, 22, 160),
            telemetry_border: Color32::from_rgba_unmultiplied(255, 255, 255, 32),
            term_bg: Color32::from_rgb(8, 11, 18),
            chart_bg: Color32::from_rgb(13, 18, 29),
            chart_grid: Color32::from_rgba_unmultiplied(255, 255, 255, 18),
        }
    }

    /// Porcelain Glass Light — crisp cool porcelain (`#F3F6FB`), elevated white cards, cobalt accent.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            bg_canvas: Color32::from_rgb(243, 246, 251),
            bg_chrome: Color32::from_rgb(230, 237, 247),
            bg_dock: Color32::from_rgba_unmultiplied(255, 255, 255, 236),
            bg_card: Color32::from_rgba_unmultiplied(255, 255, 255, 245),
            bg_elevated: Color32::from_rgb(235, 241, 250),
            bg_input: Color32::from_rgb(255, 255, 255),
            bg_tab_active: Color32::from_rgb(255, 255, 255),
            glass_highlight: Color32::from_rgba_unmultiplied(255, 255, 255, 210),
            ambient_glow_a: Color32::from_rgba_unmultiplied(37, 99, 235, 16),
            ambient_glow_b: Color32::from_rgba_unmultiplied(14, 165, 233, 14),
            border: Color32::from_rgba_unmultiplied(15, 23, 42, 24),
            border_strong: Color32::from_rgba_unmultiplied(15, 23, 42, 42),
            divider: Color32::from_rgba_unmultiplied(15, 23, 42, 15),
            text: Color32::from_rgb(15, 23, 42),
            text_secondary: Color32::from_rgb(51, 65, 85),
            text_muted: Color32::from_rgb(100, 116, 139),
            primary: Color32::from_rgb(37, 99, 235),
            primary_soft: Color32::from_rgba_unmultiplied(37, 99, 235, 24),
            primary_border: Color32::from_rgba_unmultiplied(37, 99, 235, 72),
            primary_fg_on_soft: Color32::from_rgb(29, 78, 216),
            green: Color32::from_rgb(22, 163, 74),
            green_soft: Color32::from_rgba_unmultiplied(22, 163, 74, 26),
            amber: Color32::from_rgb(217, 119, 6),
            amber_soft: Color32::from_rgba_unmultiplied(217, 119, 6, 30),
            red: Color32::from_rgb(220, 38, 38),
            red_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
            red_fg: Color32::from_rgb(185, 28, 28),
            red_border: Color32::from_rgba_unmultiplied(220, 38, 38, 72),
            switch_off: Color32::from_rgb(203, 213, 225),
            hud_bg: Color32::from_rgba_unmultiplied(248, 250, 253, 240),
            hud_popover_bg: Color32::from_rgba_unmultiplied(255, 255, 255, 248),
            hud_border: Color32::from_rgba_unmultiplied(15, 23, 42, 30),
            hud_hover: Color32::from_rgba_unmultiplied(15, 23, 42, 14),
            hud_text: Color32::from_rgb(15, 23, 42),
            hud_muted: Color32::from_rgb(100, 116, 139),
            telemetry_bg: Color32::from_rgba_unmultiplied(10, 14, 22, 160),
            telemetry_border: Color32::from_rgba_unmultiplied(255, 255, 255, 32),
            term_bg: Color32::from_rgb(12, 16, 24),
            chart_bg: Color32::from_rgb(248, 250, 252),
            chart_grid: Color32::from_rgb(226, 232, 240),
        }
    }

    pub fn clear_wgpu_color(&self) -> wgpu::Color {
        wgpu::Color {
            r: (self.bg_canvas.r() as f64) / 255.0,
            g: (self.bg_canvas.g() as f64) / 255.0,
            b: (self.bg_canvas.b() as f64) / 255.0,
            a: 1.0,
        }
    }
}

/// 600 SemiBold heading / primary CTA typography (paired Latin + CJK SemiBold face).
pub fn semibold_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(
            size,
            FontFamily::Name(FONT_FAMILY_SEMIBOLD.into()),
        ))
        .color(color)
}

/// 500 Medium interactive control / label typography.
pub fn medium_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(
            size,
            FontFamily::Name(FONT_FAMILY_MEDIUM.into()),
        ))
        .color(color)
}

/// 400 Regular body / secondary description typography.
pub fn regular_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::proportional(size))
        .color(color)
}

/// Tabular monospace telemetry / EndpointId typography (`Cascadia Mono` / `SF Mono`).
pub fn mono_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::monospace(size))
        .color(color)
}

fn try_load_first(candidates: &[&str], label: &str) -> Option<(String, Arc<FontData>)> {
    for path in candidates {
        match std::fs::read(path) {
            Ok(bytes) if !bytes.is_empty() => {
                info!(font = path, role = label, "loaded native OS font for egui");
                return Some((path.to_string(), Arc::new(FontData::from_owned(bytes))));
            }
            Ok(_) => {}
            Err(e) => {
                debug!(font = path, role = label, error = %e, "candidate font unavailable");
            }
        }
    }
    None
}

/// Install harmonized native Latin UI Sans + CJK + Tabular Monospace + true Medium/SemiBold font
/// families so Chinese and Latin glyphs share clean optical baselines and restrained 3-weight styling.
pub fn install_cjk_fonts(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    let fonts = {
        static FONTS: std::sync::OnceLock<FontDefinitions> = std::sync::OnceLock::new();
        FONTS.get_or_init(desktop_font_definitions).clone()
    };
    #[cfg(not(target_os = "macos"))]
    let fonts = desktop_font_definitions();
    ctx.set_fonts(fonts);
}

fn desktop_font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();

    let latin_regular_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\segoeui.ttf",
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\SegUIVar.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/SFNS.ttf",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
    ];
    #[cfg(not(target_os = "macos"))]
    let latin_semibold_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\seguisb.ttf",
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\segoeuib.ttf",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/truetype/inter/Inter-SemiBold.ttf",
    ];
    let cjk_regular_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\msyh.ttc",
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\simhei.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/PingFang.ttc",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    ];
    #[cfg(not(target_os = "macos"))]
    let cjk_semibold_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\msyhbd.ttc",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc",
    ];
    let mono_candidates: &[&str] = &[
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts\consola.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/SFNSMono.ttf",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/Menlo.ttc",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];

    let mut prop_regular: Vec<String> = Vec::new();
    let mut prop_medium: Vec<String> = Vec::new();
    let mut prop_semibold: Vec<String> = Vec::new();
    let mut mono_stack: Vec<String> = Vec::new();

    if let Some((_, data)) = try_load_first(latin_regular_candidates, "latin-regular") {
        #[cfg(target_os = "macos")]
        for (name, weight, stack) in [
            ("aether_latin_med", 500.0, &mut prop_medium),
            ("aether_latin_sb", 600.0, &mut prop_semibold),
        ] {
            let mut face = data.as_ref().clone();
            face.tweak.coords.push(b"wght", weight);
            fonts.font_data.insert(name.into(), Arc::new(face));
            stack.push(name.into());
        }
        fonts.font_data.insert("aether_latin_reg".into(), data);
        prop_regular.push("aether_latin_reg".into());
    }
    #[cfg(not(target_os = "macos"))]
    if let Some((_, data)) = try_load_first(latin_semibold_candidates, "latin-semibold") {
        fonts.font_data.insert("aether_latin_sb".into(), data);
        prop_medium.push("aether_latin_sb".into());
        prop_semibold.push("aether_latin_sb".into());
    } else if !prop_regular.is_empty() {
        prop_medium.push("aether_latin_reg".into());
        prop_semibold.push("aether_latin_reg".into());
    }

    if let Some((path, data)) = try_load_first(cjk_regular_candidates, "cjk-regular") {
        #[cfg(target_os = "macos")]
        let data = if path.ends_with("/Hiragino Sans GB.ttc") {
            // Apple's collection lists Simplified Chinese W3 at index 0 and W6 at index 2.
            let mut regular = data.as_ref().clone();
            // Match Hiragino's painted glyph center to SF's within the common UI line box.
            regular.tweak.y_offset_factor = 0.20;
            let mut semibold = regular.clone();
            semibold.index = 2;
            fonts
                .font_data
                .insert("aether_cjk_sb".into(), Arc::new(semibold));
            prop_semibold.push("aether_cjk_sb".into());
            Arc::new(regular)
        } else {
            data
        };
        #[cfg(not(target_os = "macos"))]
        let _ = path;
        fonts.font_data.insert("aether_cjk_reg".into(), data);
        prop_regular.push("aether_cjk_reg".into());
        // Medium keeps crisp Regular CJK (never muddy heavy bold on small buttons!)
        prop_medium.push("aether_cjk_reg".into());
    }
    #[cfg(not(target_os = "macos"))]
    if let Some((_, data)) = try_load_first(cjk_semibold_candidates, "cjk-semibold") {
        fonts.font_data.insert("aether_cjk_sb".into(), data);
        prop_semibold.push("aether_cjk_sb".into());
    } else if fonts.font_data.contains_key("aether_cjk_reg") {
        prop_semibold.push("aether_cjk_reg".into());
    }
    #[cfg(target_os = "macos")]
    if fonts.font_data.contains_key("aether_cjk_reg") {
        prop_semibold.push("aether_cjk_reg".into());
    }

    if let Some((_, data)) = try_load_first(mono_candidates, "mono") {
        fonts.font_data.insert("aether_mono".into(), data);
        mono_stack.push("aether_mono".into());
    }
    if fonts.font_data.contains_key("aether_cjk_reg") {
        mono_stack.push("aether_cjk_reg".into());
    }

    // Preserve built-in fallbacks at the end for symbols/math glyphs.
    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    prop_regular.extend(default_prop.iter().cloned());
    prop_medium.extend(default_prop.iter().cloned());
    prop_semibold.extend(default_prop.iter().cloned());
    mono_stack.extend(default_mono.iter().cloned());

    fonts
        .families
        .insert(FontFamily::Proportional, prop_regular);
    fonts.families.insert(FontFamily::Monospace, mono_stack);
    fonts
        .families
        .insert(FontFamily::Name(FONT_FAMILY_MEDIUM.into()), prop_medium);
    fonts
        .families
        .insert(FontFamily::Name(FONT_FAMILY_SEMIBOLD.into()), prop_semibold);

    // Register embedded Phosphor Icons Regular TTF as a dedicated icon font family
    fonts.font_data.insert(
        "aether_phosphor_icons".into(),
        Arc::new(FontData::from_static(PHOSPHOR_ICONS_TTF)),
    );
    fonts.families.insert(
        FontFamily::Name(FONT_FAMILY_ICONS.into()),
        vec!["aether_phosphor_icons".into()],
    );

    fonts
}

/// Apply Spatial Bento Glass Dark or Porcelain Light visuals and 4px-grid spacing rules to `egui`.
pub fn apply_aether_theme(ctx: &egui::Context, is_dark: bool) -> AetherPalette {
    let p = AetherPalette::for_mode(is_dark);
    let mut visuals = if is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.panel_fill = p.bg_canvas;
    visuals.window_fill = p.bg_card;
    visuals.window_stroke = Stroke::new(1.0, p.border_strong);
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.window_shadow = Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if is_dark { 120 } else { 28 }),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 22,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if is_dark { 130 } else { 26 }),
    };
    visuals.faint_bg_color = p.bg_elevated;
    visuals.extreme_bg_color = p.bg_input;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.primary;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = p.primary;

    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_elevated;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.divider);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.bg_elevated;
    visuals.widgets.inactive.weak_bg_fill = p.bg_elevated;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = if is_dark {
        Color32::from_rgba_unmultiplied(42, 54, 80, 240)
    } else {
        Color32::from_rgb(226, 234, 246)
    };
    visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = p.primary;
    visuals.widgets.active.weak_bg_fill = p.primary;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.primary);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.primary_button_text());
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.widgets.open.bg_fill = p.bg_elevated;
    visuals.widgets.open.weak_bg_fill = p.bg_elevated;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.border_strong);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    ctx.set_visuals(visuals);

    // 4px-grid component-scoped spacing defaults (`design/DESIGN.md`)
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.combo_width = 152.0;
    style.spacing.scroll.bar_width = 6.0;
    if cfg!(target_os = "macos") {
        use egui::TextStyle;
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(13.0));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Name(FONT_FAMILY_MEDIUM.into())),
        );
    }
    ctx.set_global_style(style);

    p
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn mac_system_fonts_shape_mixed_text_at_each_ui_weight() {
        let ctx = egui::Context::default();
        install_cjk_fonts(&ctx);
        let palettes = [
            AetherPalette::for_mode(false),
            AetherPalette::for_mode(true),
        ];
        let faces = desktop_font_definitions();
        let calibrated_hiragino = faces.font_data["aether_cjk_reg"].tweak.y_offset_factor != 0.0;
        let weight_axis = faces.font_data["aether_latin_reg"]
            .variation_axes()
            .into_iter()
            .find(|axis| axis.tag == *b"wght")
            .expect("SF variable weight axis");
        for (name, weight) in [("aether_latin_med", 500.0), ("aether_latin_sb", 600.0)] {
            assert!(weight_axis.range.contains(weight));
            assert_eq!(faces.font_data[name].tweak.coords.as_ref()[0].1, weight);
        }

        for palette in palettes {
            apply_aether_theme(&ctx, palette.is_dark);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let sample = "AetherDesk 设备 4090";
                for family in [
                    FontFamily::Proportional,
                    FontFamily::Name(FONT_FAMILY_MEDIUM.into()),
                    FontFamily::Name(FONT_FAMILY_SEMIBOLD.into()),
                ] {
                    for size in [11.5, 13.0, 20.0] {
                        let id = FontId::new(size, family.clone());
                        assert!(ctx.fonts_mut(|fonts| fonts.has_glyphs(&id, sample)));
                        let row = ui.painter().layout_no_wrap(sample.into(), id, palette.text);
                        assert_eq!(row.rows.len(), 1);
                        assert!(row.size().y <= size * 1.35);
                        let glyphs = &row.rows[0].glyphs;
                        let ink_center = |index: usize| {
                            let glyph = glyphs[index];
                            glyph.pos.y + glyph.uv_rect.offset.y + glyph.uv_rect.size.y * 0.5
                        };
                        let offset = (ink_center(0) - ink_center(11)).abs();
                        if calibrated_hiragino {
                            assert!(
                                offset <= 2.0,
                                "{family:?} at {size} pt differs by {offset} pt"
                            );
                        }
                    }
                }
                ctx.fonts_mut(|fonts| {
                    let id = FontId::monospace(12.0);
                    let advance = fonts.glyph_width(&id, '0');
                    assert!(('1'..='9').all(|c| fonts.glyph_width(&id, c) == advance));
                });
            });
            output.textures_delta.clear();
        }
    }
}
