import SwiftUI

@main
struct AetherDeskApp: App {
    @StateObject private var appState = AetherAppState()

    var body: some Scene {
        WindowGroup {
            RootContainerView(state: appState)
                .preferredColorScheme(appState.prefs.themeMode.colorScheme)
                .onOpenURL { url in
                    if url.scheme?.lowercased() == "aether" {
                        _ = appState.importPairUri(url.absoluteString)
                    }
                }
        }
    }
}

private struct RootContainerView: View {
    @ObservedObject var state: AetherAppState
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let palette = AetherPalette.forScheme(colorScheme)

        ZStack {
            if let viewer = state.activeViewer {
                RemoteDesktopView(state: state, viewer: viewer, palette: palette)
            } else {
                LinearGradient(
                    colors: palette.isDark
                        ? [Color(hex: 0x0E1629), palette.bgCanvas, Color(hex: 0x070B12)]
                        : [Color(hex: 0xEAF1FC), palette.bgCanvas, Color(hex: 0xF6F8FC)],
                    startPoint: .top,
                    endPoint: .bottom
                )
                .ignoresSafeArea()

                Group {
                    switch state.activeTab {
                    case .devices: DevicesView(state: state, palette: palette)
                    case .workspace: WorkspaceView(state: state, palette: palette)
                    case .settings: SettingsView(state: state, palette: palette)
                    }
                }

                VStack {
                    Spacer()
                    FloatingGlassBottomDock(activeTab: $state.activeTab, palette: palette) { tab in
                        if tab == .devices { state.selectedDeviceDetailId = nil }
                    }
                    .padding(.bottom, 12)
                }
            }

            VStack {
                FloatingToastOverlay(toasts: state.toasts, palette: palette)
                    .padding(.top, 8)
                Spacer()
            }
        }
    }
}
