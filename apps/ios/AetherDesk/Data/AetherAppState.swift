import Foundation
import SwiftUI
import UIKit

struct SavedDevice: Identifiable, Codable, Equatable {
    let id: String
    var name: String
    var directAddr: String = ""
    var relayUrl: String = ""
    var relayToken: String = ""
    var osHint: String = "Desktop"
    var lastConnectedAtMs: Int64 = 0

    private enum CodingKeys: String, CodingKey {
        case id, name, directAddr, relayUrl, osHint, lastConnectedAtMs
    }
}

struct DeviceProbeSnapshot: Equatable {
    var probing: Bool = false
    var online: Bool = false
    var deviceName: String = ""
    var os: String = ""
    var rttMs: Float = 0
    var pathMode: String = ""
    var privacyActive: Bool = false
    var lastError: String? = nil
}

enum DeviceFilter: String, CaseIterable, Identifiable {
    case all = "全部"
    case connected = "连接中"
    case online = "在线"
    case history = "历史"
    var id: String { rawValue }
}

enum TouchInputMode: String, CaseIterable, Codable, Identifiable {
    case trackpad = "trackpad"
    case direct = "direct"
    var id: String { rawValue }
    var label: String { self == .trackpad ? "触控板" : "直触" }
}

enum QualityOption: String, CaseIterable, Identifiable {
    case codingSharp = "coding_sharp"
    case smooth = "smooth"
    case bandwidthSaver = "bandwidth_saver"
    var id: String { rawValue }
    var label: String {
        switch self {
        case .codingSharp: return "清晰文字"
        case .smooth: return "流畅平衡"
        case .bandwidthSaver: return "省流模式"
        }
    }
}

struct AppPrefs: Codable {
    var deviceName: String = UIDevice.current.name
    var defaultRelayUrl: String = ""
    var defaultRelayToken: String = ""
    var defaultQuality: String = "smooth"
    var defaultFps: Int = 60
    var touchMode: TouchInputMode = .trackpad
    var showTelemetryOverlay: Bool = true
    var themeMode: AetherThemeMode = .dark

    private enum CodingKeys: String, CodingKey {
        case deviceName, defaultRelayUrl, defaultQuality, defaultFps, touchMode, showTelemetryOverlay, themeMode
    }
}

struct PersistedStore: Codable {
    var devices: [SavedDevice] = []
    var prefs: AppPrefs = AppPrefs()
}

enum ToastTone { case info, success, warning, error }

struct ToastMessage: Identifiable, Equatable {
    let id = UUID()
    let text: String
    let tone: ToastTone
}

enum MainTab: String, CaseIterable, Identifiable {
    case devices = "设备"
    case workspace = "工作台"
    case settings = "设置"
    var id: String { rawValue }
}

enum WorkspaceSubTab: String, CaseIterable, Identifiable {
    case terminals = "远程终端"
    case forwards = "端口映射"
    case files = "文件管理"
    var id: String { rawValue }
}

struct ActiveViewerState {
    var device: SavedDevice
    var connecting: Bool = true
    var hostName: String = ""
    var hostOs: String = ""
    var codec: String = "h264"
    var displayWidth: Int = 1920
    var displayHeight: Int = 1080
    var activeDisplayId: UInt32 = 0
    var displays: [MobileDisplayInfo] = []
    var telemetry: MobileTelemetry? = nil
    var connectedAt: Date = Date()
    var viewOnly: Bool = false
    var privacyActive: Bool = false
    var touchMode: TouchInputMode = .trackpad
    var showStatsOverlay: Bool = true
    var showShortcutBar: Bool = true
    var qualityKey: String = "smooth"
    var targetFps: Int = 60
    var hostNotice: String? = nil
    var cursorNormX: Float = 0.5
    var cursorNormY: Float = 0.5
}

struct TerminalSessionUi: Identifiable {
    let id: UInt64
    var title: String
    var output: String = ""
    var closed: Bool = false
    var exitMessage: String? = nil
}

struct TunnelWorkspaceState {
    var device: SavedDevice? = nil
    var connecting: Bool = false
    var connected: Bool = false
    var hostName: String = ""
    var hostOs: String = ""
    var pathMode: String = ""
    var rttMs: Float = 0
    var homeDir: String = ""
    var terminals: [TerminalSessionUi] = []
    var activeTerminalId: UInt64? = nil
    var forwards: [MobileForwardStats] = []
    var selectedForwardId: UInt64? = nil
    var remotePath: String = ""
    var remoteParentPath: String? = nil
    var remoteEntries: [MobileFsEntry] = []
    var fsLoading: Bool = false
    var transferLabel: String = ""
    var transferDone: UInt64 = 0
    var transferTotal: UInt64 = 0
}

func shortDeviceId(_ id: String) -> String {
    let clean = id.trimmingCharacters(in: .whitespacesAndNewlines)
    guard clean.count > 14 else { return clean }
    return "\(clean.prefix(6))…\(clean.suffix(4))"
}

func formatBytes(_ bytes: UInt64) -> String {
    if bytes < 1024 { return "\(bytes) B" }
    let kb = Double(bytes) / 1024.0
    if kb < 1024.0 { return String(format: "%.1f KB", kb) }
    let mb = kb / 1024.0
    if mb < 1024.0 { return String(format: "%.1f MB", mb) }
    return String(format: "%.2f GB", mb / 1024.0)
}

func formatDuration(_ seconds: Int) -> String {
    let s = max(0, seconds)
    return String(format: "%02d:%02d:%02d", s / 3600, (s % 3600) / 60, s % 60)
}

@MainActor
final class AetherAppState: ObservableObject {
    let core: AetherMobileCore
    nonisolated let videoRenderer = VideoToolboxStreamRenderer()

    @Published var localEndpointId: String = ""
    @Published var shortLocalId: String = ""
    @Published var activeTab: MainTab = .devices
    @Published var workspaceSubTab: WorkspaceSubTab = .terminals
    @Published var deviceFilter: DeviceFilter = .all
    @Published var selectedDeviceDetailId: String? = nil

    @Published var prefs: AppPrefs
    @Published var devices: [SavedDevice] = []
    @Published var probeStates: [String: DeviceProbeSnapshot] = [:]
    @Published var activeViewer: ActiveViewerState? = nil
    @Published var tunnelState: TunnelWorkspaceState = TunnelWorkspaceState()
    @Published var toasts: [ToastMessage] = []

    private var viewerSession: MobileViewerSession?
    private var tunnelSession: MobileTunnelSession?
    private var ptySeq: UInt64 = 1
    private var forwardSeq: UInt64 = 1
    private let storeURL: URL

    init() {
        let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first!
        storeURL = docs.appendingPathComponent("aether_mobile_store.json")
        let coreDir = docs.appendingPathComponent("core", isDirectory: true)
        try? FileManager.default.createDirectory(at: coreDir, withIntermediateDirectories: true)

        Self.excludeFromBackup(coreDir)
        Self.excludeFromBackup(storeURL)
        let loadedStore = (try? Data(contentsOf: storeURL)).flatMap {
            try? JSONDecoder().decode(PersistedStore.self, from: $0)
        }
        let initialPrefs = loadedStore?.prefs ?? AppPrefs()
        core = try! AetherMobileCore(dataDir: coreDir.path, deviceName: initialPrefs.deviceName)
        prefs = initialPrefs
        devices = loadedStore?.devices ?? []
        localEndpointId = core.localEndpointId()
        shortLocalId = core.shortLocalId()
    }

    // MARK: - Toasts & Clipboard

    func showToast(_ text: String, tone: ToastTone = .info) {
        let msg = ToastMessage(text: text, tone: tone)
        toasts.append(msg)
        if toasts.count > 3 { toasts.removeFirst() }
        Task {
            try? await Task.sleep(nanoseconds: 2_800_000_000)
            toasts.removeAll { $0.id == msg.id }
        }
    }

    func copyToClipboard(label: String, text: String) {
        UIPasteboard.general.string = text
        showToast("已复制\(label)", tone: .success)
    }

    // MARK: - Store & Devices

    private static func excludeFromBackup(_ location: URL) {
        var url = location
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? url.setResourceValues(values)
    }

    @discardableResult
    func saveStore(nextDevices: [SavedDevice]? = nil, nextPrefs: AppPrefs? = nil) -> Bool {
        let payload = PersistedStore(devices: nextDevices ?? devices, prefs: nextPrefs ?? prefs)
        do {
            let data = try JSONEncoder().encode(payload)
            try data.write(to: storeURL, options: .atomic)
            Self.excludeFromBackup(storeURL)
            return true
        } catch {
            showToast("设备设置保存失败", tone: .error)
            return false
        }
    }

    func updatePrefs(_ mutate: (inout AppPrefs) -> Void) {
        let previousURL = prefs.defaultRelayUrl
        var next = prefs
        mutate(&next)
        guard saveStore(nextPrefs: next) else { return }
        prefs = next
        if previousURL != prefs.defaultRelayUrl {
            for index in devices.indices where devices[index].relayUrl.isEmpty {
                devices[index].relayToken = ""
            }
        }
        core.setDeviceName(name: prefs.deviceName)
    }

    @discardableResult
    func importPairUri(_ uri: String) -> Bool {
        guard let inv = parsePairUri(uri: uri.trimmingCharacters(in: .whitespacesAndNewlines)) else {
            return false
        }
        guard upsertDevice(SavedDevice(
            id: inv.endpointId,
            name: inv.deviceName.isEmpty ? shortDeviceId(inv.endpointId) : inv.deviceName,
            relayUrl: inv.relayUrl
        )) else { return false }
        showToast("已导入设备 \(inv.deviceName)", tone: .success)
        return true
    }

    func upsertDevice(_ device: SavedDevice) -> Bool {
        let cleanId = device.id.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanId.isEmpty else { return false }
        var dev = device
        dev.name = dev.name.trimmingCharacters(in: .whitespacesAndNewlines)
        if dev.name.isEmpty { dev.name = shortDeviceId(cleanId) }
        var next = devices
        if let idx = devices.firstIndex(where: { $0.id.caseInsensitiveCompare(cleanId) == .orderedSame }) {
            next[idx] = dev
        } else {
            next.insert(dev, at: 0)
        }
        guard saveStore(nextDevices: next) else { return false }
        devices = next
        probeDevice(dev)
        return true
    }

    func removeDevice(_ id: String) {
        let next = devices.filter { $0.id.caseInsensitiveCompare(id) != .orderedSame }
        guard saveStore(nextDevices: next) else { return }
        devices = next
        if selectedDeviceDetailId?.caseInsensitiveCompare(id) == .orderedSame {
            selectedDeviceDetailId = nil
        }
        showToast("已移除设备", tone: .info)
    }

    func effectiveRelayUrl(_ dev: SavedDevice) -> String {
        dev.relayUrl.isEmpty ? prefs.defaultRelayUrl : dev.relayUrl
    }

    func effectiveRelayToken(_ dev: SavedDevice) -> String {
        if !dev.relayToken.isEmpty { return dev.relayToken }
        return effectiveRelayUrl(dev) == prefs.defaultRelayUrl ? prefs.defaultRelayToken : ""
    }

    func setSessionToken(_ token: String, for id: String) {
        guard let index = devices.firstIndex(where: { $0.id == id }) else { return }
        devices[index].relayToken = token.trimmingCharacters(in: .whitespacesAndNewlines)
        probeDevice(devices[index])
    }

    func isDeviceConnected(_ id: String) -> Bool {
        if activeViewer?.device.id.caseInsensitiveCompare(id) == .orderedSame { return true }
        if tunnelState.connected && tunnelState.device?.id.caseInsensitiveCompare(id) == .orderedSame { return true }
        return false
    }

    func probeAllDevices() {
        for d in devices { probeDevice(d) }
    }

    func probeDevice(_ dev: SavedDevice) {
        let key = dev.id.lowercased()
        var cur = probeStates[key] ?? DeviceProbeSnapshot()
        cur.probing = true
        probeStates[key] = cur
        let relayUrl = effectiveRelayUrl(dev)
        let relayToken = effectiveRelayToken(dev)
        let coreRef = core

        Task.detached { [weak self] in
            let res = coreRef.probeHost(
                hostId: dev.id,
                directAddr: dev.directAddr,
                relayUrl: relayUrl,
                relayToken: relayToken
            )
            let state = self
            await MainActor.run {
                guard let state else { return }
                state.probeStates[key] = DeviceProbeSnapshot(
                    probing: false,
                    online: res.online,
                    deviceName: res.deviceName,
                    os: res.os,
                    rttMs: res.rttMs,
                    pathMode: res.pathMode,
                    privacyActive: res.privacyActive,
                    lastError: res.error
                )
                if res.online && !res.os.isEmpty,
                   let idx = state.devices.firstIndex(where: { $0.id.caseInsensitiveCompare(dev.id) == .orderedSame }) {
                    var next = state.devices
                    next[idx].osHint = res.os
                    if state.saveStore(nextDevices: next) { state.devices = next }
                }
            }
        }
    }

    // MARK: - Remote Desktop Viewer

    func connectRemoteDesktop(_ device: SavedDevice) {
        disconnectRemoteDesktop(silent: true)
        markLastConnected(device.id)
        videoRenderer.reset()
        activeViewer = ActiveViewerState(
            device: device,
            connecting: true,
            hostName: device.name,
            touchMode: prefs.touchMode,
            showStatsOverlay: prefs.showTelemetryOverlay,
            qualityKey: prefs.defaultQuality,
            targetFps: prefs.defaultFps
        )

        let bridge = ViewerCallbackBridge(state: self)
        let coreRef = core
        let relayUrl = effectiveRelayUrl(device)
        let relayToken = effectiveRelayToken(device)
        let quality = prefs.defaultQuality
        let fps = UInt16(prefs.defaultFps)

        Task.detached { [weak self] in
            do {
                let sess = try coreRef.connectViewer(
                    hostId: device.id,
                    directAddr: device.directAddr,
                    relayUrl: relayUrl,
                    relayToken: relayToken,
                    qualityPreset: quality,
                    targetFps: fps,
                    viewOnly: false,
                    callback: bridge
                )
                let state = self
                await MainActor.run { state?.viewerSession = sess }
            } catch {
                let state = self
                await MainActor.run {
                    state?.activeViewer = nil
                    state?.showToast("连接失败：\(error.localizedDescription)", tone: .error)
                }
            }
        }
    }

    func disconnectRemoteDesktop(silent: Bool = false) {
        viewerSession?.disconnect()
        viewerSession = nil
        videoRenderer.reset()
        activeViewer = nil
        if !silent { showToast("已断开远程桌面", tone: .info) }
    }

    func sendPointerMove(normX: Float, normY: Float, dx: Int16 = 0, dy: Int16 = 0) {
        guard var v = activeViewer else { return }
        v.cursorNormX = min(max(normX, 0), 1)
        v.cursorNormY = min(max(normY, 0), 1)
        activeViewer = v
        viewerSession?.sendPointerMove(displayId: v.activeDisplayId, x: v.cursorNormX, y: v.cursorNormY, dx: dx, dy: dy)
    }

    func sendMouseClick(normX: Float, normY: Float, button: String = "left") {
        guard var v = activeViewer else { return }
        let x = min(max(normX, 0), 1)
        let y = min(max(normY, 0), 1)
        v.cursorNormX = x
        v.cursorNormY = y
        activeViewer = v
        viewerSession?.sendMouseButton(displayId: v.activeDisplayId, x: x, y: y, button: button, pressed: true)
        viewerSession?.sendMouseButton(displayId: v.activeDisplayId, x: x, y: y, button: button, pressed: false)
    }

    func sendMouseScroll(dx: Float, dy: Float) {
        guard let v = activeViewer else { return }
        viewerSession?.sendMouseWheel(displayId: v.activeDisplayId, x: v.cursorNormX, y: v.cursorNormY, deltaX: dx, deltaY: dy)
    }

    func sendVirtualShortcut(_ name: String) {
        let seq = virtualShortcutHidSequence(shortcutName: name)
        if !seq.isEmpty { viewerSession?.sendShortcutSequence(hidUsages: seq) }
    }

    func sendSystemShortcut(_ name: String) {
        viewerSession?.sendSystemShortcut(name: name)
        showToast("已发送快捷指令", tone: .info)
    }

    func sendClipboardToRemote(_ text: String) {
        guard !text.isEmpty else { return }
        viewerSession?.sendClipboardText(text: text)
        showToast("已发送到远端剪贴板", tone: .success)
    }

    func selectRemoteDisplay(_ displayId: UInt32) {
        guard var v = activeViewer else { return }
        v.activeDisplayId = displayId
        if let disp = v.displays.first(where: { $0.displayId == displayId }) {
            v.displayWidth = Int(disp.width)
            v.displayHeight = Int(disp.height)
        }
        activeViewer = v
        viewerSession?.selectDisplay(displayId: displayId)
    }

    func updateViewerQuality(_ qualityKey: String, fps: Int) {
        activeViewer?.qualityKey = qualityKey
        activeViewer?.targetFps = fps
        viewerSession?.updateQuality(qualityPreset: qualityKey, targetFps: UInt16(fps))
    }

    func toggleViewerViewOnly() {
        guard let v = activeViewer else { return }
        let next = !v.viewOnly
        activeViewer?.viewOnly = next
        viewerSession?.setViewOnly(viewOnly: next)
        showToast(next ? "已切换只读观摩" : "已恢复键鼠控制", tone: .info)
    }

    func toggleViewerPrivacy() {
        guard let v = activeViewer else { return }
        viewerSession?.setPrivacyScreen(enabled: !v.privacyActive)
    }

    func sendRemotePower(_ action: String) {
        viewerSession?.sendPowerAction(action: action)
        showToast("已发送电源指令", tone: .warning)
    }

    // MARK: - Headless Tunnel Workspace (Multi-Terminal, Multi-Port-Forward, Files)

    func openWorkspace(for device: SavedDevice, tab: WorkspaceSubTab) {
        workspaceSubTab = tab
        activeTab = .workspace
        selectedDeviceDetailId = nil
        if tunnelState.connected && tunnelState.device?.id.caseInsensitiveCompare(device.id) == .orderedSame {
            if tab == .files && tunnelState.remoteEntries.isEmpty { refreshRemoteFiles("") }
            return
        }
        connectTunnel(device, autoLoadFiles: tab == .files)
    }

    func connectTunnel(_ device: SavedDevice, autoLoadFiles: Bool = false) {
        disconnectTunnel(silent: true)
        markLastConnected(device.id)
        tunnelState = TunnelWorkspaceState(device: device, connecting: true)
        let coreRef = core
        let relayUrl = effectiveRelayUrl(device)
        let relayToken = effectiveRelayToken(device)

        Task.detached { [weak self] in
            do {
                let sess = try coreRef.connectTunnel(
                    hostId: device.id,
                    directAddr: device.directAddr,
                    relayUrl: relayUrl,
                    relayToken: relayToken
                )
                let info = sess.info()
                let state = self
                await MainActor.run {
                    guard let state else { return }
                    state.tunnelSession = sess
                    state.tunnelState = TunnelWorkspaceState(
                        device: device,
                        connecting: false,
                        connected: true,
                        hostName: info.deviceName,
                        hostOs: info.os,
                        pathMode: info.pathMode,
                        rttMs: info.rttMs,
                        homeDir: info.homeDir,
                        remotePath: info.homeDir
                    )
                    state.showToast("工作台已连接 \(info.deviceName)", tone: .success)
                    if autoLoadFiles { state.refreshRemoteFiles("") }
                }
            } catch {
                let state = self
                await MainActor.run {
                    state?.tunnelState = TunnelWorkspaceState(device: device)
                    state?.showToast("隧道连接失败：\(error.localizedDescription)", tone: .error)
                }
            }
        }
    }

    func disconnectTunnel(silent: Bool = false) {
        tunnelSession?.disconnect()
        tunnelSession = nil
        tunnelState = TunnelWorkspaceState()
        if !silent { showToast("已断开工作台隧道", tone: .info) }
    }

    func createNewTerminal() {
        guard let sess = tunnelSession else {
            showToast("请先连接工作台设备", tone: .warning)
            return
        }
        let id = ptySeq
        ptySeq += 1
        let ui = TerminalSessionUi(id: id, title: "终端 #\(tunnelState.terminals.count + 1)", output: "正在打开远端终端…\n")
        tunnelState.terminals.append(ui)
        tunnelState.activeTerminalId = id
        let cb = PtyCallbackBridge(state: self)

        Task.detached { [weak self] in
            do {
                try sess.openPty(ptyId: id, cols: 90, rows: 28, cwd: nil, callback: cb)
                let state = self
                await MainActor.run {
                    guard let state else { return }
                    if let idx = state.tunnelState.terminals.firstIndex(where: { $0.id == id }) {
                        if state.tunnelState.terminals[idx].output.hasPrefix("正在打开") {
                            state.tunnelState.terminals[idx].output = ""
                        }
                    }
                }
            } catch {
                let state = self
                await MainActor.run {
                    guard let state else { return }
                    if let idx = state.tunnelState.terminals.firstIndex(where: { $0.id == id }) {
                        state.tunnelState.terminals[idx].closed = true
                        state.tunnelState.terminals[idx].exitMessage = error.localizedDescription
                    }
                    state.showToast("打开终端失败：\(error.localizedDescription)", tone: .error)
                }
            }
        }
    }

    func sendTerminalInput(ptyId: UInt64, text: String) {
        guard let sess = tunnelSession else { return }
        Task.detached { try? sess.ptyWrite(ptyId: ptyId, text: text) }
    }

    func closeTerminal(ptyId: UInt64) {
        tunnelSession?.ptyClose(ptyId: ptyId)
        tunnelState.terminals.removeAll { $0.id == ptyId }
        if tunnelState.activeTerminalId == ptyId { tunnelState.activeTerminalId = nil }
    }

    func addLocalForward(listenPort: UInt16, targetHost: String, targetPort: UInt16) {
        guard let sess = tunnelSession else { return }
        let id = forwardSeq
        forwardSeq += 1
        Task.detached { [weak self] in
            do {
                let stats = try sess.addLocalForward(ruleId: id, listenPort: listenPort, targetHost: targetHost, targetPort: targetPort)
                let state = self
                await MainActor.run {
                    state?.tunnelState.forwards.append(stats)
                    state?.tunnelState.selectedForwardId = id
                    state?.showToast("已启动正向映射", tone: .success)
                }
            } catch {
                let state = self
                await MainActor.run { state?.showToast("添加失败：\(error.localizedDescription)", tone: .error) }
            }
        }
    }

    func addReverseForward(remotePort: UInt16, localHost: String, localPort: UInt16) {
        guard let sess = tunnelSession else { return }
        let id = forwardSeq
        forwardSeq += 1
        Task.detached { [weak self] in
            do {
                let stats = try sess.addReverseForward(ruleId: id, remotePort: remotePort, localHost: localHost, localPort: localPort)
                let state = self
                await MainActor.run {
                    state?.tunnelState.forwards.append(stats)
                    state?.tunnelState.selectedForwardId = id
                    state?.showToast("已启动反向映射", tone: .success)
                }
            } catch {
                let state = self
                await MainActor.run { state?.showToast("添加失败：\(error.localizedDescription)", tone: .error) }
            }
        }
    }

    func refreshForwards() {
        guard let sess = tunnelSession else { return }
        Task.detached { [weak self] in
            let list = sess.listForwards()
            let state = self
            await MainActor.run { state?.tunnelState.forwards = list }
        }
    }

    func removeForward(_ id: UInt64) {
        tunnelSession?.removeForward(ruleId: id)
        tunnelState.forwards.removeAll { $0.ruleId == id }
        if tunnelState.selectedForwardId == id { tunnelState.selectedForwardId = nil }
        showToast("已停止映射规则", tone: .info)
    }

    func refreshRemoteFiles(_ path: String) {
        guard let sess = tunnelSession else { return }
        tunnelState.fsLoading = true
        Task.detached { [weak self] in
            do {
                let res = try sess.fsList(path: path)
                let state = self
                await MainActor.run {
                    state?.tunnelState.remotePath = res.resolvedPath
                    state?.tunnelState.remoteParentPath = res.parentPath
                    state?.tunnelState.remoteEntries = res.entries
                    state?.tunnelState.fsLoading = false
                }
            } catch {
                let state = self
                await MainActor.run {
                    state?.tunnelState.fsLoading = false
                    state?.showToast("读取目录失败：\(error.localizedDescription)", tone: .error)
                }
            }
        }
    }

    func createRemoteFolder(_ name: String) {
        guard let sess = tunnelSession else { return }
        let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        let sep = tunnelState.remotePath.contains("\\") ? "\\" : "/"
        let target = tunnelState.remotePath.trimmingCharacters(in: CharacterSet(charactersIn: "/\\")) + sep + clean
        Task.detached { [weak self] in
            do {
                try sess.fsMkdir(path: target)
                let state = self
                await MainActor.run {
                    state?.showToast("已新建文件夹 \(clean)", tone: .success)
                    state?.refreshRemoteFiles(state?.tunnelState.remotePath ?? "")
                }
            } catch {
                let state = self
                await MainActor.run { state?.showToast("新建失败：\(error.localizedDescription)", tone: .error) }
            }
        }
    }

    func removeRemoteEntry(_ entry: MobileFsEntry) {
        guard let sess = tunnelSession else { return }
        Task.detached { [weak self] in
            do {
                try sess.fsRemove(path: entry.path, recursive: entry.isDir)
                let state = self
                await MainActor.run {
                    state?.showToast("已删除 \(entry.name)", tone: .info)
                    state?.refreshRemoteFiles(state?.tunnelState.remotePath ?? "")
                }
            } catch {
                let state = self
                await MainActor.run { state?.showToast("删除失败：\(error.localizedDescription)", tone: .error) }
            }
        }
    }

    func uploadLocalFile(_ fileURL: URL) {
        guard let sess = tunnelSession else { return }
        let access = fileURL.startAccessingSecurityScopedResource()
        let fileName = fileURL.lastPathComponent
        let sep = tunnelState.remotePath.contains("\\") ? "\\" : "/"
        let remoteTarget = tunnelState.remotePath.trimmingCharacters(in: CharacterSet(charactersIn: "/\\")) + sep + fileName
        tunnelState.transferLabel = "上传 \(fileName)"
        tunnelState.transferDone = 0
        tunnelState.transferTotal = 1
        let cb = TransferCallbackBridge(state: self)

        Task.detached { [weak self] in
            defer { if access { fileURL.stopAccessingSecurityScopedResource() } }
            do {
                _ = try sess.pushFile(localPath: fileURL.path, remotePath: remoteTarget, overwrite: true, callback: cb)
                let state = self
                await MainActor.run {
                    state?.tunnelState.transferLabel = ""
                    state?.tunnelState.transferTotal = 0
                    state?.showToast("已上传 \(fileName)", tone: .success)
                    state?.refreshRemoteFiles(state?.tunnelState.remotePath ?? "")
                }
            } catch {
                let state = self
                await MainActor.run {
                    state?.tunnelState.transferLabel = ""
                    state?.tunnelState.transferTotal = 0
                    state?.showToast("上传失败：\(error.localizedDescription)", tone: .error)
                }
            }
        }
    }

    func downloadRemoteEntry(_ entry: MobileFsEntry) {
        guard let sess = tunnelSession, !entry.isDir else { return }
        let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first!
        let dest = docs.appendingPathComponent("Downloads", isDirectory: true)
        try? FileManager.default.createDirectory(at: dest, withIntermediateDirectories: true)
        let localFile = dest.appendingPathComponent(entry.name)
        tunnelState.transferLabel = "下载 \(entry.name)"
        tunnelState.transferDone = 0
        tunnelState.transferTotal = max(entry.sizeBytes, 1)
        let cb = TransferCallbackBridge(state: self)

        Task.detached { [weak self] in
            do {
                _ = try sess.pullFile(remotePath: entry.path, localPath: localFile.path, callback: cb)
                let state = self
                await MainActor.run {
                    state?.tunnelState.transferLabel = ""
                    state?.tunnelState.transferTotal = 0
                    state?.showToast("已下载到「文件 / AetherDesk」", tone: .success)
                }
            } catch {
                let state = self
                await MainActor.run {
                    state?.tunnelState.transferLabel = ""
                    state?.tunnelState.transferTotal = 0
                    state?.showToast("下载失败：\(error.localizedDescription)", tone: .error)
                }
            }
        }
    }

    private func markLastConnected(_ id: String) {
        if let idx = devices.firstIndex(where: { $0.id.caseInsensitiveCompare(id) == .orderedSame }) {
            var next = devices
            next[idx].lastConnectedAtMs = Int64(Date().timeIntervalSince1970 * 1000)
            if saveStore(nextDevices: next) { devices = next }
        }
    }
}

// MARK: - UniFFI Callback Bridges

private final class ViewerCallbackBridge: MobileViewerCallback, @unchecked Sendable {
    weak var state: AetherAppState?
    init(state: AetherAppState) { self.state = state }

    func onConnected(info: MobileViewerConnectInfo) {
        Task { @MainActor [weak state] in
            guard let state else { return }
            let primaryId = info.displays.first(where: { $0.isPrimary })?.displayId
                ?? info.displays.first?.displayId ?? 0
            state.activeViewer?.connecting = false
            state.activeViewer?.hostName = info.hostName
            state.activeViewer?.hostOs = info.hostOs
            state.activeViewer?.codec = info.codec
            state.activeViewer?.displayWidth = max(Int(info.displayWidth), 320)
            state.activeViewer?.displayHeight = max(Int(info.displayHeight), 240)
            state.activeViewer?.activeDisplayId = primaryId
            state.activeViewer?.displays = info.displays
            state.activeViewer?.connectedAt = Date()
            state.showToast("已连接 \(info.hostName)", tone: .success)
        }
    }

    func onVideoFrame(frame: MobileEncodedFrame) {
        state?.videoRenderer.enqueueAnnexBFrame(
            codec: frame.codec,
            isKeyframe: frame.isKeyframe,
            timestampUs: frame.timestampUs,
            data: Data(frame.payload)
        )
    }

    func onDisplaysUpdated(displays: [MobileDisplayInfo]) {
        Task { @MainActor [weak state] in
            state?.activeViewer?.displays = displays
        }
    }

    func onTelemetry(telemetry: MobileTelemetry) {
        Task { @MainActor [weak state] in
            state?.activeViewer?.telemetry = telemetry
        }
    }

    func onClipboardText(text: String) {
        Task { @MainActor in UIPasteboard.general.string = text }
    }

    func onPrivacyState(active: Bool) {
        Task { @MainActor [weak state] in state?.activeViewer?.privacyActive = active }
    }

    func onHostNotice(level: UInt8, message: String) {
        Task { @MainActor [weak state] in
            state?.activeViewer?.hostNotice = message.isEmpty ? nil : message
        }
    }

    func onDisconnected(reason: String) {
        Task { @MainActor [weak state] in
            guard let state else { return }
            let wasActive = state.activeViewer != nil
            state.activeViewer = nil
            state.videoRenderer.reset()
            if wasActive && !reason.isEmpty {
                state.showToast(reason, tone: reason.contains("主动") ? .info : .warning)
            }
        }
    }
}

private final class PtyCallbackBridge: MobilePtyCallback, @unchecked Sendable {
    weak var state: AetherAppState?
    init(state: AetherAppState) { self.state = state }

    func onOutput(ptyId: UInt64, text: String) {
        Task { @MainActor [weak state] in
            guard let state,
                  let idx = state.tunnelState.terminals.firstIndex(where: { $0.id == ptyId }) else { return }
            let combined = state.tunnelState.terminals[idx].output + text
            state.tunnelState.terminals[idx].output = String(combined.suffix(32_000))
        }
    }

    func onExited(ptyId: UInt64, code: Int32, message: String) {
        Task { @MainActor [weak state] in
            guard let state,
                  let idx = state.tunnelState.terminals.firstIndex(where: { $0.id == ptyId }) else { return }
            state.tunnelState.terminals[idx].closed = true
            state.tunnelState.terminals[idx].exitMessage = message
        }
    }
}

private final class TransferCallbackBridge: MobileTransferCallback, @unchecked Sendable {
    weak var state: AetherAppState?
    init(state: AetherAppState) { self.state = state }

    func onProgress(doneBytes: UInt64, totalBytes: UInt64) {
        Task { @MainActor [weak state] in
            state?.tunnelState.transferDone = doneBytes
            state?.tunnelState.transferTotal = max(totalBytes, 1)
        }
    }
}
