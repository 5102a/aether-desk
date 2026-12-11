import SwiftUI

/// Official AetherDesk Fusion · Spatial Bento Glass Design System tokens for iOS / iPadOS.
/// Synced 1:1 with `design/DESIGN.md`, `design/tokens.css`, Desktop Rust, and Android Compose.
enum AetherThemeMode: String, CaseIterable, Codable, Identifiable {
    case system = "SYSTEM"
    case dark = "DARK"
    case light = "LIGHT"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .system: return "跟随系统"
        case .dark: return "深空暗色"
        case .light: return "瓷白浅色"
        }
    }

    var colorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .dark: return .dark
        case .light: return .light
        }
    }
}

struct AetherPalette {
    let isDark: Bool
    let bgCanvas: Color
    let bgCard: Color
    let bgCardElevated: Color
    let bgDock: Color
    let bgInput: Color
    let borderHairline: Color
    let borderHighlight: Color
    let textPrimary: Color
    let textSecondary: Color
    let textTertiary: Color
    let accent: Color
    let accentSoft: Color
    let success: Color
    let successSoft: Color
    let warning: Color
    let warningSoft: Color
    let danger: Color
    let dangerSoft: Color
    let hudBackdrop: Color

    static let spatialDark = AetherPalette(
        isDark: true,
        bgCanvas: Color(hex: 0x0A0E17),
        bgCard: Color(hex: 0x141B2A).opacity(0.80),
        bgCardElevated: Color(hex: 0x1D273D).opacity(0.86),
        bgDock: Color(hex: 0x131A29).opacity(0.92),
        bgInput: Color(hex: 0x0E1422),
        borderHairline: Color.white.opacity(0.12),
        borderHighlight: Color.white.opacity(0.20),
        textPrimary: Color(hex: 0xF1F5F9),
        textSecondary: Color(hex: 0x94A3B8),
        textTertiary: Color(hex: 0x64748B),
        accent: Color(hex: 0x38BDF8),
        accentSoft: Color(hex: 0x38BDF8).opacity(0.16),
        success: Color(hex: 0x34D399),
        successSoft: Color(hex: 0x34D399).opacity(0.15),
        warning: Color(hex: 0xFBBF24),
        warningSoft: Color(hex: 0xFBBF24).opacity(0.15),
        danger: Color(hex: 0xF87171),
        dangerSoft: Color(hex: 0xF87171).opacity(0.15),
        hudBackdrop: Color(hex: 0x0A0E16).opacity(0.72)
    )

    static let porcelainLight = AetherPalette(
        isDark: false,
        bgCanvas: Color(hex: 0xF3F6FB),
        bgCard: Color.white.opacity(0.92),
        bgCardElevated: Color.white,
        bgDock: Color.white.opacity(0.94),
        bgInput: Color(hex: 0xF8FAFD),
        borderHairline: Color(hex: 0x0F172A).opacity(0.09),
        borderHighlight: Color.white.opacity(0.85),
        textPrimary: Color(hex: 0x0F172A),
        textSecondary: Color(hex: 0x475569),
        textTertiary: Color(hex: 0x64748B),
        accent: Color(hex: 0x2563EB),
        accentSoft: Color(hex: 0x2563EB).opacity(0.11),
        success: Color(hex: 0x16A34A),
        successSoft: Color(hex: 0x16A34A).opacity(0.11),
        warning: Color(hex: 0xD97706),
        warningSoft: Color(hex: 0xD97706).opacity(0.12),
        danger: Color(hex: 0xDC2626),
        dangerSoft: Color(hex: 0xDC2626).opacity(0.12),
        hudBackdrop: Color(hex: 0x0A0E16).opacity(0.74)
    )

    static func forScheme(_ scheme: ColorScheme) -> AetherPalette {
        scheme == .light ? .porcelainLight : .spatialDark
    }
}

extension Color {
    init(hex: UInt32, opacity: Double = 1.0) {
        let r = Double((hex >> 16) & 0xFF) / 255.0
        let g = Double((hex >> 8) & 0xFF) / 255.0
        let b = Double(hex & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: opacity)
    }
}
