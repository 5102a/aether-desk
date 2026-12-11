import SwiftUI

struct RemoteDesktopView: View {
    @ObservedObject var state: AetherAppState
    let viewer: ActiveViewerState
    let palette: AetherPalette

    @State private var showControlSheet = false
    @State private var showTextAlert = false
    @State private var clipboardDraft = ""
    @State private var elapsedSec = 0
    @State private var lastDragLocation: CGPoint? = nil

    private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    var body: some View {
        GeometryReader { geo in
            ZStack {
                Color(hex: 0x05070D).ignoresSafeArea()

                VideoToolboxSurfaceView(renderer: state.videoRenderer)
                    .ignoresSafeArea()
                    .contentShape(Rectangle())
                    .onTapGesture(count: 2) { loc in
                        let pt = resolvePoint(loc, in: geo.size)
                        state.sendMouseClick(normX: pt.x, normY: pt.y, button: "left")
                        state.sendMouseClick(normX: pt.x, normY: pt.y, button: "left")
                    }
                    .onTapGesture(count: 1) { loc in
                        let pt = resolvePoint(loc, in: geo.size)
                        state.sendMouseClick(normX: pt.x, normY: pt.y, button: "left")
                    }
                    .onLongPressGesture(minimumDuration: 0.45) {
                        state.sendMouseClick(normX: viewer.cursorNormX, normY: viewer.cursorNormY, button: "right")
                    }
                    .gesture(
                        DragGesture(minimumDistance: 2)
                            .onChanged { value in
                                let prev = lastDragLocation ?? value.startLocation
                                let dx = Float(value.location.x - prev.x)
                                let dy = Float(value.location.y - prev.y)
                                lastDragLocation = value.location
                                let vw = max(Float(geo.size.width), 1)
                                let vh = max(Float(geo.size.height), 1)
                                if viewer.touchMode == .direct {
                                    let mapped = mapTouchToRemotePoint(
                                        touchX: Float(value.location.x),
                                        touchY: Float(value.location.y),
                                        viewportW: vw,
                                        viewportH: vh,
                                        videoW: Float(viewer.displayWidth),
                                        videoH: Float(viewer.displayHeight)
                                    )
                                    state.sendPointerMove(normX: mapped.x, normY: mapped.y, dx: Int16(clamping: Int(dx)), dy: Int16(clamping: Int(dy)))
                                } else {
                                    let nx = viewer.cursorNormX + dx / vw
                                    let ny = viewer.cursorNormY + dy / vh
                                    state.sendPointerMove(normX: nx, normY: ny, dx: Int16(clamping: Int(dx)), dy: Int16(clamping: Int(dy)))
                                }
                            }
                            .onEnded { _ in lastDragLocation = nil }
                    )

                if viewer.connecting {
                    Color.black.opacity(0.68).ignoresSafeArea()
                    GlassBentoCard(palette: palette, padding: 22, elevated: true) {
                        VStack(spacing: 10) {
                            ProgressView().tint(palette.accent)
                            Text("正在连接 \(viewer.hostName)…")
                                .font(.system(size: 14, weight: .semibold))
                                .foregroundColor(palette.textPrimary)
                            Text("建立加密 QUIC 隧道与 VideoToolbox 硬件解码")
                                .font(.system(size: 12))
                                .foregroundColor(palette.textSecondary)
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .padding(.horizontal, 40)
                }

                // Top Floating Glass Control Island
                VStack {
                    HStack(spacing: 10) {
                        PhosphorIconView(icon: .shield, color: palette.success, size: 14)
                        Text(viewer.hostName.isEmpty ? viewer.device.name : viewer.hostName)
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundColor(.white)
                        Text(viewer.telemetry.map { "\(Int($0.rttMs))ms" } ?? "--ms")
                            .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                            .foregroundColor(palette.accent)
                            .onTapGesture { state.activeViewer?.showStatsOverlay.toggle() }
                        Button { showControlSheet = true } label: {
                            PhosphorIconView(icon: .sliders, color: .white, size: 15)
                                .frame(width: 30, height: 30)
                                .background(Color.white.opacity(0.14))
                                .clipShape(Circle())
                        }
                        Button { state.disconnectRemoteDesktop() } label: {
                            PhosphorIconView(icon: .close, color: Color(hex: 0xFCA5A5), size: 15)
                                .frame(width: 30, height: 30)
                                .background(Color(hex: 0xF87171).opacity(0.24))
                                .clipShape(Circle())
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .background(Color(hex: 0x111827).opacity(0.84))
                    .clipShape(Capsule())
                    .overlay(Capsule().strokeBorder(Color.white.opacity(0.18), lineWidth: 1))
                    .padding(.top, 8)

                    Spacer()

                    // Bottom Telemetry HUD + Shortcut Bar
                    HStack(alignment: .bottom) {
                        VStack(alignment: .leading, spacing: 6) {
                            if viewer.viewOnly {
                                StatusPillView(text: "只读观摩", tint: palette.warning, bg: palette.hudBackdrop, icon: .eyeOff)
                            }
                            if viewer.privacyActive {
                                StatusPillView(text: "防窥屏已开启", tint: palette.accent, bg: palette.hudBackdrop, icon: .lock)
                            }
                        }
                        Spacer()
                        if viewer.showStatsOverlay && !viewer.connecting {
                            let t = viewer.telemetry
                            VStack(alignment: .leading, spacing: 2) {
                                hudRow("时长", formatDuration(elapsedSec))
                                hudRow("链路", t?.pathMode == "p2p" ? "UDP P2P" : "Relay")
                                hudRow("帧率", t.map { String(format: "%.1f fps", $0.fps) } ?? "--")
                                hudRow("延迟", t.map { String(format: "%.1f ms", $0.rttMs) } ?? "--")
                                hudRow("画面", "\(viewer.displayWidth)×\(viewer.displayHeight) \(viewer.codec.uppercased())")
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .background(palette.hudBackdrop)
                            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Color.white.opacity(0.14), lineWidth: 1))
                            .allowsHitTesting(false)
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.bottom, 6)

                    if viewer.showShortcutBar {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                shortcutChip(viewer.touchMode.label, accent: true) {
                                    state.activeViewer?.touchMode = (viewer.touchMode == .trackpad) ? .direct : .trackpad
                                }
                                shortcutChip("右键") { state.sendMouseClick(normX: viewer.cursorNormX, normY: viewer.cursorNormY, button: "right") }
                                shortcutChip("上滚") { state.sendMouseScroll(dx: 0, dy: 120) }
                                shortcutChip("下滚") { state.sendMouseScroll(dx: 0, dy: -120) }
                                shortcutChip("发文本") { showTextAlert = true }
                                shortcutChip("Esc") { state.sendVirtualShortcut("esc") }
                                shortcutChip("Tab") { state.sendVirtualShortcut("tab") }
                                shortcutChip("Cmd/Ctrl+C") { state.sendVirtualShortcut(viewer.hostOs == "macOS" ? "cmd_c" : "ctrl_c") }
                                shortcutChip("Cmd/Ctrl+V") { state.sendVirtualShortcut(viewer.hostOs == "macOS" ? "cmd_v" : "ctrl_v") }
                                shortcutChip("切换窗口") { state.sendSystemShortcut("switch_window") }
                                shortcutChip("显示桌面") { state.sendSystemShortcut("show_desktop") }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 6)
                        }
                        .background(Color(hex: 0x101624).opacity(0.86))
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Color.white.opacity(0.14), lineWidth: 1))
                        .padding(.horizontal, 10)
                        .padding(.bottom, 8)
                    }
                }
            }
        }
        .onReceive(timer) { _ in
            elapsedSec = Int(Date().timeIntervalSince(viewer.connectedAt))
        }
        .sheet(isPresented: $showControlSheet) {
            ControlCenterSheet(state: state, viewer: viewer, palette: palette)
                .presentationDetents([.medium, .large])
        }
        .alert("发送到远端剪贴板", isPresented: $showTextAlert) {
            TextField("输入文本", text: $clipboardDraft)
            Button("发送") {
                state.sendClipboardToRemote(clipboardDraft)
                clipboardDraft = ""
            }
            Button("取消", role: .cancel) {}
        }
    }

    private func resolvePoint(_ loc: CGPoint, in size: CGSize) -> (x: Float, y: Float) {
        if viewer.touchMode == .direct {
            let pt = mapTouchToRemotePoint(
                touchX: Float(loc.x),
                touchY: Float(loc.y),
                viewportW: max(Float(size.width), 1),
                viewportH: max(Float(size.height), 1),
                videoW: Float(viewer.displayWidth),
                videoH: Float(viewer.displayHeight)
            )
            return (pt.x, pt.y)
        }
        return (viewer.cursorNormX, viewer.cursorNormY)
    }

    private func hudRow(_ label: String, _ value: String) -> some View {
        HStack(spacing: 8) {
            Text(label).font(.system(size: 10.5, design: .monospaced)).foregroundColor(Color(hex: 0x94A3B8))
            Text(value).font(.system(size: 10.5, weight: .medium, design: .monospaced)).foregroundColor(.white)
        }
    }

    private func shortcutChip(_ title: String, accent: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 12, weight: .medium))
                .foregroundColor(accent ? palette.accent : Color(hex: 0xE2E8F0))
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(accent ? palette.accentSoft : Color.white.opacity(0.12))
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        }
    }
}

private struct ControlCenterSheet: View {
    @ObservedObject var state: AetherAppState
    let viewer: ActiveViewerState
    let palette: AetherPalette
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List {
                if !viewer.displays.isEmpty {
                    Section("屏幕切换") {
                        ForEach(Array(viewer.displays.enumerated()), id: \.offset) { idx, disp in
                            Button {
                                state.selectRemoteDisplay(disp.displayId)
                            } label: {
                                HStack {
                                    Text("显示屏 \(idx + 1) (\(disp.width)×\(disp.height))")
                                    Spacer()
                                    if disp.displayId == viewer.activeDisplayId {
                                        PhosphorIconView(icon: .checkCircle, color: palette.accent, size: 16)
                                    }
                                }
                            }
                        }
                    }
                }
                Section("画质偏好") {
                    ForEach(QualityOption.allCases) { opt in
                        Button {
                            state.updateViewerQuality(opt.rawValue, fps: viewer.targetFps)
                        } label: {
                            HStack {
                                Text(opt.label)
                                Spacer()
                                if viewer.qualityKey == opt.rawValue {
                                    PhosphorIconView(icon: .checkCircle, color: palette.accent, size: 16)
                                }
                            }
                        }
                    }
                }
                Section("浮窗与安全") {
                    Toggle("实时数据面板", isOn: Binding(
                        get: { viewer.showStatsOverlay },
                        set: { state.activeViewer?.showStatsOverlay = $0 }
                    ))
                    Toggle("快捷操作栏", isOn: Binding(
                        get: { viewer.showShortcutBar },
                        set: { state.activeViewer?.showShortcutBar = $0 }
                    ))
                    Toggle("只读观摩模式", isOn: Binding(
                        get: { viewer.viewOnly },
                        set: { _ in state.toggleViewerViewOnly() }
                    ))
                    Toggle("远端防窥屏", isOn: Binding(
                        get: { viewer.privacyActive },
                        set: { _ in state.toggleViewerPrivacy() }
                    ))
                }
                Section("系统操作") {
                    Button("锁屏") { state.sendRemotePower("lock"); dismiss() }
                    Button("发送 Ctrl+Alt+Del") { state.sendSystemShortcut("ctrl_alt_del"); dismiss() }
                    Button("断开远程控制", role: .destructive) {
                        dismiss()
                        state.disconnectRemoteDesktop()
                    }
                }
            }
            .navigationTitle("控制中心")
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("完成") { dismiss() } } }
        }
    }
}
