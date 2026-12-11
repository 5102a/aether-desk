import SwiftUI

struct GlassBentoCard<Content: View>: View {
    let palette: AetherPalette
    var padding: CGFloat = 14
    var elevated: Bool = false
    @ViewBuilder var content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0, content: content)
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(elevated ? palette.bgCardElevated : palette.bgCard)
            .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .strokeBorder(
                        LinearGradient(
                            colors: [palette.borderHighlight, palette.borderHairline],
                            startPoint: .top,
                            endPoint: .bottom
                        ),
                        lineWidth: 1
                    )
            )
    }
}

struct StatusPillView: View {
    let text: String
    let tint: Color
    let bg: Color
    var icon: PhIcon? = nil
    var mono: Bool = false

    var body: some View {
        HStack(spacing: 4) {
            if let icon {
                PhosphorIconView(icon: icon, color: tint, size: 12)
            }
            Text(text)
                .font(mono ? .system(size: 11, weight: .medium, design: .monospaced) : .system(size: 11, weight: .medium))
                .foregroundColor(tint)
                .lineLimit(1)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(bg)
        .clipShape(Capsule())
    }
}

struct PrimaryGlassButton: View {
    let title: String
    let icon: PhIcon?
    let palette: AetherPalette
    let action: () -> Void

    var body: some View {
        let fg = palette.isDark ? Color(hex: 0x06111F) : Color.white
        Button(action: action) {
            HStack(spacing: 6) {
                if let icon {
                    PhosphorIconView(icon: icon, color: fg, size: 17)
                }
                Text(title)
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundColor(fg)
            }
            .frame(maxWidth: .infinity)
            .frame(minHeight: 48)
            .background(palette.accent)
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        }
    }
}

struct SecondaryGlassButton: View {
    let title: String
    let icon: PhIcon?
    var tint: Color? = nil
    let palette: AetherPalette
    let action: () -> Void

    var body: some View {
        let fg = tint ?? palette.textPrimary
        Button(action: action) {
            HStack(spacing: 6) {
                if let icon {
                    PhosphorIconView(icon: icon, color: fg, size: 16)
                }
                Text(title)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundColor(fg)
                    .lineLimit(1)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 44)
            .background(palette.bgCardElevated.opacity(0.8))
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(palette.borderHairline, lineWidth: 1)
            )
        }
    }
}

struct CircleIconButton: View {
    let icon: PhIcon
    let palette: AetherPalette
    var tint: Color? = nil
    var bg: Color? = nil
    var size: CGFloat = 42
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            PhosphorIconView(icon: icon, color: tint ?? palette.textPrimary, size: 18)
                .frame(width: size, height: size)
                .background(bg ?? palette.bgCardElevated)
                .clipShape(Circle())
                .overlay(Circle().strokeBorder(palette.borderHairline, lineWidth: 1))
        }
    }
}

struct FloatingGlassBottomDock: View {
    @Binding var activeTab: MainTab
    let palette: AetherPalette
    let onTabChanged: (MainTab) -> Void

    var body: some View {
        HStack(spacing: 6) {
            ForEach(MainTab.allCases) { tab in
                let selected = activeTab == tab
                let icon: PhIcon = {
                    switch tab {
                    case .devices: return .grid
                    case .workspace: return .terminal
                    case .settings: return .settings
                    }
                }()
                Button {
                    activeTab = tab
                    onTabChanged(tab)
                } label: {
                    HStack(spacing: 6) {
                        PhosphorIconView(icon: icon, color: selected ? palette.accent : palette.textSecondary, size: 19)
                        Text(tab.rawValue)
                            .font(.system(size: 13, weight: selected ? .semibold : .medium))
                            .foregroundColor(selected ? palette.accent : palette.textSecondary)
                    }
                    .padding(.horizontal, 16)
                    .frame(minHeight: 44)
                    .background(selected ? palette.accentSoft : Color.clear)
                    .clipShape(Capsule())
                }
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(palette.bgDock)
        .clipShape(Capsule())
        .overlay(
            Capsule()
                .strokeBorder(
                    LinearGradient(
                        colors: [palette.borderHighlight, palette.borderHairline],
                        startPoint: .top,
                        endPoint: .bottom
                    ),
                    lineWidth: 1
                )
        )
        .shadow(color: Color.black.opacity(0.28), radius: 14, y: 6)
    }
}

struct FloatingToastOverlay: View {
    let toasts: [ToastMessage]
    let palette: AetherPalette

    var body: some View {
        VStack(spacing: 8) {
            ForEach(toasts) { toast in
                let (icon, color): (PhIcon, Color) = {
                    switch toast.tone {
                    case .success: return (.checkCircle, palette.success)
                    case .warning: return (.warningCircle, palette.warning)
                    case .error: return (.warningCircle, palette.danger)
                    case .info: return (.info, palette.accent)
                    }
                }()
                HStack(spacing: 8) {
                    PhosphorIconView(icon: icon, color: color, size: 16)
                    Text(toast.text)
                        .font(.system(size: 13, weight: .medium))
                        .foregroundColor(palette.textPrimary)
                        .lineLimit(2)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(palette.bgDock)
                .clipShape(Capsule())
                .overlay(Capsule().strokeBorder(palette.borderHighlight, lineWidth: 1))
                .shadow(color: Color.black.opacity(0.25), radius: 10, y: 4)
            }
        }
        .padding(.horizontal, 20)
    }
}
