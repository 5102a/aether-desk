import AVFoundation
import Foundation
import AetherClientFFI

internal protocol SlotViewerSessionProtocol: AnyObject, Sendable {
    func disconnect()
    func sendPointerMove(displayId: UInt32, x: Float, y: Float, dx: Int16, dy: Int16)
    func sendMouseButton(displayId: UInt32, x: Float, y: Float, button: String, pressed: Bool)
    func sendMouseWheel(displayId: UInt32, x: Float, y: Float, deltaX: Float, deltaY: Float)
    func sendKey(hidUsage: UInt16, pressed: Bool)
    func sendShortcutSequence(hidUsages: [UInt16])
    func sendSystemShortcut(name: String)
    func sendClipboardText(text: String)
    func selectDisplay(displayId: UInt32)
    func updateQuality(qualityPreset: String, targetFps: UInt16)
    func setViewOnly(viewOnly: Bool)
    func setPrivacyScreen(enabled: Bool)
    func requestKeyframe(displayId: UInt32)
    func sendPowerAction(action: String)
}

internal protocol SlotViewerCoreProtocol: Sendable {
    func connectViewer(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        qualityPreset: String,
        targetFps: UInt16,
        viewOnly: Bool,
        callback: MobileViewerCallback
    ) throws -> SlotViewerSessionProtocol
}

internal protocol SlotVideoSinkProtocol: AnyObject, Sendable {
    func reset()
    func enqueueAnnexBFrame(codec: String, isKeyframe: Bool, timestampUs: UInt64, data: Data)
}

private final class RealSlotViewerSession: SlotViewerSessionProtocol, @unchecked Sendable {
    private let inner: MobileViewerSession
    init(_ inner: MobileViewerSession) { self.inner = inner }
    func disconnect() { inner.disconnect() }
    func sendPointerMove(displayId: UInt32, x: Float, y: Float, dx: Int16, dy: Int16) {
        inner.sendPointerMove(displayId: displayId, x: x, y: y, dx: dx, dy: dy)
    }
    func sendMouseButton(displayId: UInt32, x: Float, y: Float, button: String, pressed: Bool) {
        inner.sendMouseButton(displayId: displayId, x: x, y: y, button: button, pressed: pressed)
    }
    func sendMouseWheel(displayId: UInt32, x: Float, y: Float, deltaX: Float, deltaY: Float) {
        inner.sendMouseWheel(displayId: displayId, x: x, y: y, deltaX: deltaX, deltaY: deltaY)
    }
    func sendKey(hidUsage: UInt16, pressed: Bool) { inner.sendKey(hidUsage: hidUsage, pressed: pressed) }
    func sendShortcutSequence(hidUsages: [UInt16]) { inner.sendShortcutSequence(hidUsages: hidUsages) }
    func sendSystemShortcut(name: String) { inner.sendSystemShortcut(name: name) }
    func sendClipboardText(text: String) { inner.sendClipboardText(text: text) }
    func selectDisplay(displayId: UInt32) { inner.selectDisplay(displayId: displayId) }
    func updateQuality(qualityPreset: String, targetFps: UInt16) {
        inner.updateQuality(qualityPreset: qualityPreset, targetFps: targetFps)
    }
    func setViewOnly(viewOnly: Bool) { inner.setViewOnly(viewOnly: viewOnly) }
    func setPrivacyScreen(enabled: Bool) { inner.setPrivacyScreen(enabled: enabled) }
    func requestKeyframe(displayId: UInt32) { inner.requestKeyframe(displayId: displayId) }
    func sendPowerAction(action: String) { inner.sendPowerAction(action: action) }
}

private final class RealSlotViewerCore: SlotViewerCoreProtocol, @unchecked Sendable {
    private let core: AetherMobileCore
    init(_ core: AetherMobileCore) { self.core = core }
    func connectViewer(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        qualityPreset: String,
        targetFps: UInt16,
        viewOnly: Bool,
        callback: MobileViewerCallback
    ) throws -> SlotViewerSessionProtocol {
        let sess = try core.connectViewer(
            hostId: hostId,
            directAddr: directAddr,
            relayUrl: relayUrl,
            relayToken: relayToken,
            qualityPreset: qualityPreset,
            targetFps: targetFps,
            viewOnly: viewOnly,
            callback: callback
        )
        return RealSlotViewerSession(sess)
    }
}

extension VideoToolboxStreamRenderer: SlotVideoSinkProtocol {}

/// Independent remote-desktop stream bound to one window/slot on iOS, iPadOS, or macOS.
///
/// Owns its own `VideoToolboxStreamRenderer` and `MobileViewerSession`, allowing multiple PC/Mac
/// displays to stream concurrently into distinct windows and hot-swapping output layers cleanly.
public final class AetherStreamSlot: @unchecked Sendable {
    public let slotId: String
    public let renderer = VideoToolboxStreamRenderer()

    private let core: SlotViewerCoreProtocol
    private let videoSink: SlotVideoSinkProtocol
    private let dialSyncForTests: Bool
    private let lock = NSLock()
    private var session: SlotViewerSessionProtocol?
    private var connectGen: UInt64 = 0
    private var connectedGen: UInt64 = 0
    private var pendingInitialDisplayId: UInt32?
    private var pendingSelectDisplay: Bool = false
    private var pendingPrivacyOverride: Bool?
    private var released: Bool = false
    private var currentState: AetherStreamState
    private var stateContinuations: [UUID: AsyncStream<AetherStreamState>.Continuation] = [:]
    private var clipboardContinuations: [UUID: AsyncStream<String>.Continuation] = [:]

    public init(slotId: String, core: AetherMobileCore) {
        self.slotId = slotId
        self.core = RealSlotViewerCore(core)
        self.videoSink = self.renderer
        self.dialSyncForTests = false
        self.currentState = AetherStreamState(slotId: slotId)
    }

    internal init(
        slotId: String,
        core: SlotViewerCoreProtocol,
        videoSink: SlotVideoSinkProtocol,
        dialSyncForTests: Bool = true
    ) {
        self.slotId = slotId
        self.core = core
        self.videoSink = videoSink
        self.dialSyncForTests = dialSyncForTests
        self.currentState = AetherStreamState(slotId: slotId)
    }

    deinit {
        release()
    }

    public var stateSnapshot: AetherStreamState {
        lock.lock()
        defer { lock.unlock() }
        return currentState
    }

    public var displayLayer: AVSampleBufferDisplayLayer {
        renderer.displayLayer
    }

    /// Observe state transitions as a Swift `AsyncStream` (emits current snapshot immediately).
    public func stateStream() -> AsyncStream<AetherStreamState> {
        let id = UUID()
        return AsyncStream { continuation in
            lock.lock()
            let initial = currentState
            let isReleased = released
            if !isReleased {
                stateContinuations[id] = continuation
            }
            lock.unlock()

            continuation.yield(initial)
            if isReleased {
                continuation.finish()
                return
            }
            continuation.onTermination = { [weak self] _ in
                self?.removeStateContinuation(id)
            }
        }
    }

    /// Observe remote clipboard text pushes from the connected Host.
    public func clipboardStream() -> AsyncStream<String> {
        let id = UUID()
        return AsyncStream { continuation in
            lock.lock()
            let isReleased = released
            if !isReleased {
                clipboardContinuations[id] = continuation
            }
            lock.unlock()

            if isReleased {
                continuation.finish()
                return
            }
            continuation.onTermination = { [weak self] _ in
                self?.removeClipboardContinuation(id)
            }
        }
    }

    public func connect(target: AetherConnectTarget) {
        let oldSession: SlotViewerSessionProtocol?
        let gen: UInt64
        let snapshot: AetherStreamState
        let conts: [AsyncStream<AetherStreamState>.Continuation]

        lock.lock()
        guard !released else {
            lock.unlock()
            return
        }
        oldSession = session
        session = nil
        connectGen &+= 1
        gen = connectGen
        connectedGen = 0
        pendingInitialDisplayId = nil
        pendingSelectDisplay = false
        pendingPrivacyOverride = target.privacyScreenOverride
        videoSink.reset()
        currentState = AetherStreamState(
            slotId: slotId,
            hostId: target.hostId,
            connectionState: .connecting,
            qualityPreset: target.qualityPreset,
            targetFps: target.targetFps,
            viewOnly: target.viewOnly
        )
        snapshot = currentState
        conts = Array(stateContinuations.values)
        lock.unlock()

        oldSession?.disconnect()
        conts.forEach { $0.yield(snapshot) }

        let bridge = CallbackBridge(slot: self, gen: gen, target: target)
        let coreRef = core
        let performDial: @Sendable () -> Void = { [weak self] in
            guard let self, self.isCurrentActiveGen(gen) else { return }
            do {
                let opened = try coreRef.connectViewer(
                    hostId: target.hostId,
                    directAddr: target.directAddr,
                    relayUrl: target.effectiveRelayUrlSpec(),
                    relayToken: target.effectiveRelayTokenSpec(),
                    qualityPreset: target.qualityPreset,
                    targetFps: UInt16(clamping: target.targetFps),
                    viewOnly: target.viewOnly,
                    callback: bridge
                )
                var stale = false
                var replayDisplayId: UInt32?
                var replaySelect = false
                var replayPrivacy: Bool?

                self.lock.lock()
                if self.released || self.connectGen != gen {
                    stale = true
                } else {
                    self.session = opened
                    if self.connectedGen == gen, let pendingDisp = self.pendingInitialDisplayId {
                        replayDisplayId = pendingDisp
                        replaySelect = self.pendingSelectDisplay
                        replayPrivacy = self.pendingPrivacyOverride
                    }
                }
                self.lock.unlock()

                if stale {
                    opened.disconnect()
                    return
                }
                if let dispId = replayDisplayId {
                    Self.applyInitialSessionCommands(
                        opened,
                        initialId: dispId,
                        shouldSelectDisplay: replaySelect,
                        privacyOverride: replayPrivacy
                    )
                }
            } catch {
                self.handleConnectError(gen: gen, message: error.localizedDescription)
            }
        }

        if dialSyncForTests {
            performDial()
        } else {
            DispatchQueue.global(qos: .userInitiated).async(execute: performDial)
        }
    }

    public func disconnect() {
        disconnectInternal(nextState: .disconnected, markReleased: false)
    }

    public func release() {
        disconnectInternal(nextState: .disconnected, markReleased: true)
    }

    // MARK: - Pointer, Mouse & Keyboard Input

    public func mapViewportPoint(x: Float, y: Float, viewportW: Float, viewportH: Float) -> (x: Float, y: Float) {
        let st = stateSnapshot
        let pt = mapTouchToRemotePoint(
            touchX: x,
            touchY: y,
            viewportW: max(viewportW, 1),
            viewportH: max(viewportH, 1),
            videoW: Float(max(st.displayWidth, 1)),
            videoH: Float(max(st.displayHeight, 1))
        )
        return (min(max(pt.x, 0), 1), min(max(pt.y, 0), 1))
    }

    public func sendPointerMove(normX: Float, normY: Float, dx: Int16 = 0, dy: Int16 = 0) {
        let clampedX = min(max(normX, 0), 1)
        let clampedY = min(max(normY, 0), 1)
        lock.lock()
        guard !currentState.viewOnly, let sess = session else {
            lock.unlock()
            return
        }
        currentState.cursorNormX = clampedX
        currentState.cursorNormY = clampedY
        let dispId = currentState.activeDisplayId
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
        sess.sendPointerMove(displayId: dispId, x: clampedX, y: clampedY, dx: dx, dy: dy)
    }

    public func sendMouseButton(normX: Float, normY: Float, button: AetherMouseButton, pressed: Bool) {
        let clampedX = min(max(normX, 0), 1)
        let clampedY = min(max(normY, 0), 1)
        lock.lock()
        guard !currentState.viewOnly, let sess = session else {
            lock.unlock()
            return
        }
        currentState.cursorNormX = clampedX
        currentState.cursorNormY = clampedY
        let dispId = currentState.activeDisplayId
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
        sess.sendMouseButton(
            displayId: dispId,
            x: clampedX,
            y: clampedY,
            button: button.rawValue,
            pressed: pressed
        )
    }

    public func sendMouseClick(normX: Float, normY: Float, button: AetherMouseButton = .left) {
        sendMouseButton(normX: normX, normY: normY, button: button, pressed: true)
        sendMouseButton(normX: normX, normY: normY, button: button, pressed: false)
    }

    public func sendMouseScroll(normX: Float? = nil, normY: Float? = nil, deltaX: Float = 0, deltaY: Float = 0) {
        lock.lock()
        guard !currentState.viewOnly, let sess = session else {
            lock.unlock()
            return
        }
        let dispId = currentState.activeDisplayId
        let x = min(max(normX ?? currentState.cursorNormX, 0), 1)
        let y = min(max(normY ?? currentState.cursorNormY, 0), 1)
        lock.unlock()
        sess.sendMouseWheel(displayId: dispId, x: x, y: y, deltaX: deltaX, deltaY: deltaY)
    }

    public func sendHidKey(hidUsage: UInt16, pressed: Bool) {
        inputSession()?.sendKey(hidUsage: hidUsage, pressed: pressed)
    }

    @discardableResult
    public func sendMacKeyCode(_ keyCode: UInt16, pressed: Bool) -> Bool {
        guard let hid = AppleKeyToHidMapper.fromMacKeyCode(keyCode) else { return false }
        guard let sess = inputSession() else { return false }
        sess.sendKey(hidUsage: hid, pressed: pressed)
        return true
    }

    /// Type ASCII text as HID keystrokes, or sync via remote clipboard if non-ASCII characters exist.
    @discardableResult
    public func sendText(_ text: String) -> Bool {
        guard let sess = inputSession() else { return false }
        guard !text.isEmpty else { return true }
        let normalized = text.replacingOccurrences(of: "\r\n", with: "\n")
        var mapped: [(UInt16, Bool)] = []
        mapped.reserveCapacity(normalized.count)
        for ch in normalized {
            guard let pair = AppleKeyToHidMapper.fromAsciiChar(ch) else {
                sess.sendClipboardText(text: text)
                return false
            }
            mapped.append(pair)
        }
        for (hid, shift) in mapped {
            if shift { sess.sendKey(hidUsage: AppleKeyToHidMapper.hidLeftShift, pressed: true) }
            sess.sendKey(hidUsage: hid, pressed: true)
            sess.sendKey(hidUsage: hid, pressed: false)
            if shift { sess.sendKey(hidUsage: AppleKeyToHidMapper.hidLeftShift, pressed: false) }
        }
        return true
    }

    public func sendVirtualShortcut(_ name: String) {
        guard let sess = inputSession() else { return }
        let seq = virtualShortcutHidSequence(shortcutName: name)
        if !seq.isEmpty {
            sess.sendShortcutSequence(hidUsages: seq)
        }
    }

    public func sendSystemShortcut(_ name: String) {
        inputSession()?.sendSystemShortcut(name: name)
    }

    public func sendClipboardText(_ text: String) {
        guard !text.isEmpty else { return }
        inputSession()?.sendClipboardText(text: text)
    }

    // MARK: - Session Controls

    public func selectDisplay(_ displayId: UInt32) {
        lock.lock()
        currentState.activeDisplayId = displayId
        if let d = currentState.displays.first(where: { $0.displayId == displayId }) {
            currentState.displayWidth = max(Int(d.width), 320)
            currentState.displayHeight = max(Int(d.height), 240)
        }
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        let sess = session
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
        sess?.selectDisplay(displayId: displayId)
    }

    public func updateQuality(qualityPreset: String, targetFps: Int) {
        let clamped = min(max(targetFps, 1), 240)
        lock.lock()
        currentState.qualityPreset = qualityPreset
        currentState.targetFps = clamped
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        let sess = session
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
        sess?.updateQuality(qualityPreset: qualityPreset, targetFps: UInt16(clamped))
    }

    public func setViewOnly(_ viewOnly: Bool) {
        lock.lock()
        currentState.viewOnly = viewOnly
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        let sess = session
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
        sess?.setViewOnly(viewOnly: viewOnly)
    }

    public func setPrivacyScreen(_ enabled: Bool) {
        activeSession()?.setPrivacyScreen(enabled: enabled)
    }

    public func requestKeyframe() {
        lock.lock()
        let sess = session
        let dispId = currentState.activeDisplayId
        lock.unlock()
        sess?.requestKeyframe(displayId: dispId)
    }

    public func sendPowerAction(_ action: String) {
        inputSession()?.sendPowerAction(action: action)
    }

    // MARK: - Internal Helpers

    private static func applyInitialSessionCommands(
        _ sess: SlotViewerSessionProtocol,
        initialId: UInt32,
        shouldSelectDisplay: Bool,
        privacyOverride: Bool?
    ) {
        if shouldSelectDisplay {
            sess.selectDisplay(displayId: initialId)
        }
        if let privacy = privacyOverride {
            sess.setPrivacyScreen(enabled: privacy)
        }
        sess.requestKeyframe(displayId: initialId)
    }

    private func inputSession() -> SlotViewerSessionProtocol? {
        lock.lock()
        defer { lock.unlock() }
        return currentState.viewOnly ? nil : session
    }

    private func activeSession() -> SlotViewerSessionProtocol? {
        lock.lock()
        defer { lock.unlock() }
        return session
    }

    private func isCurrentActiveGen(_ gen: UInt64) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return !released && connectGen == gen
    }

    private func updateStateIfCurrent(gen: UInt64, _ mutate: (inout AetherStreamState) -> Void) {
        lock.lock()
        guard !released, connectGen == gen else {
            lock.unlock()
            return
        }
        mutate(&currentState)
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
    }

    private func emitClipboardIfCurrent(gen: UInt64, text: String) {
        lock.lock()
        guard !released, connectGen == gen else {
            lock.unlock()
            return
        }
        let conts = Array(clipboardContinuations.values)
        lock.unlock()
        conts.forEach { $0.yield(text) }
    }

    private func removeStateContinuation(_ id: UUID) {
        lock.lock()
        stateContinuations.removeValue(forKey: id)
        lock.unlock()
    }

    private func removeClipboardContinuation(_ id: UUID) {
        lock.lock()
        clipboardContinuations.removeValue(forKey: id)
        lock.unlock()
    }

    private func handleConnectError(gen: UInt64, message: String) {
        lock.lock()
        guard !released, connectGen == gen else {
            lock.unlock()
            return
        }
        connectGen &+= 1
        session = nil
        connectedGen = 0
        pendingInitialDisplayId = nil
        currentState.connectionState = .error
        currentState.telemetry = nil
        currentState.lastError = message
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
    }

    private func disconnectInternal(nextState: AetherConnectionState, markReleased: Bool) {
        lock.lock()
        if markReleased {
            released = true
        }
        connectGen &+= 1
        connectedGen = 0
        pendingInitialDisplayId = nil
        let old = session
        session = nil
        videoSink.reset()
        currentState.connectionState = nextState
        currentState.telemetry = nil
        let snapshot = currentState
        let stateConts = Array(stateContinuations.values)
        let clipConts: [AsyncStream<String>.Continuation]
        if markReleased {
            clipConts = Array(clipboardContinuations.values)
            stateContinuations.removeAll()
            clipboardContinuations.removeAll()
        } else {
            clipConts = []
        }
        lock.unlock()

        old?.disconnect()
        if markReleased {
            stateConts.forEach { $0.finish() }
            clipConts.forEach { $0.finish() }
        } else {
            stateConts.forEach { $0.yield(snapshot) }
        }
    }

    private final class CallbackBridge: MobileViewerCallback, @unchecked Sendable {
        private weak var slot: AetherStreamSlot?
        private let gen: UInt64
        private let target: AetherConnectTarget

        init(slot: AetherStreamSlot, gen: UInt64, target: AetherConnectTarget) {
            self.slot = slot
            self.gen = gen
            self.target = target
        }

        func onConnected(info: MobileViewerConnectInfo) {
            guard let slot else { return }
            let initialId: UInt32
            if let wanted = target.initialDisplayId, info.displays.contains(where: { $0.displayId == wanted }) {
                initialId = wanted
            } else {
                initialId = info.displays.first(where: { $0.isPrimary })?.displayId
                    ?? info.displays.first?.displayId
                    ?? 0
            }
            let activeDisp = info.displays.first(where: { $0.displayId == initialId })
            let shouldSelect = (target.initialDisplayId != nil && activeDisp != nil)
            let width = max(Int(activeDisp?.width ?? info.displayWidth), 320)
            let height = max(Int(activeDisp?.height ?? info.displayHeight), 240)

            let activeSess: SlotViewerSessionProtocol?
            let snapshot: AetherStreamState
            let conts: [AsyncStream<AetherStreamState>.Continuation]

            slot.lock.lock()
            guard !slot.released, slot.connectGen == gen else {
                slot.lock.unlock()
                return
            }
            slot.currentState.connectionState = .connected
            slot.currentState.hostName = info.hostName
            slot.currentState.hostOs = info.hostOs
            slot.currentState.codec = info.codec
            slot.currentState.displayWidth = width
            slot.currentState.displayHeight = height
            slot.currentState.activeDisplayId = initialId
            slot.currentState.displays = info.displays
            slot.currentState.connectedAtMs = Int64(Date().timeIntervalSince1970 * 1000)
            slot.currentState.lastError = nil
            slot.connectedGen = gen
            slot.pendingInitialDisplayId = initialId
            slot.pendingSelectDisplay = shouldSelect
            activeSess = slot.session
            snapshot = slot.currentState
            conts = Array(slot.stateContinuations.values)
            slot.lock.unlock()

            if let activeSess {
                AetherStreamSlot.applyInitialSessionCommands(
                    activeSess,
                    initialId: initialId,
                    shouldSelectDisplay: shouldSelect,
                    privacyOverride: target.privacyScreenOverride
                )
            }
            conts.forEach { $0.yield(snapshot) }
        }

        func onVideoFrame(frame: MobileEncodedFrame) {
            guard let slot else { return }
            slot.lock.lock()
            guard !slot.released, slot.connectGen == gen else {
                slot.lock.unlock()
                return
            }
            slot.videoSink.enqueueAnnexBFrame(
                codec: frame.codec,
                isKeyframe: frame.isKeyframe,
                timestampUs: frame.timestampUs,
                data: frame.payload
            )
            slot.lock.unlock()
        }

        func onDisplaysUpdated(displays: [MobileDisplayInfo]) {
            guard let slot else { return }
            var keyframeSess: SlotViewerSessionProtocol?
            var keyframeDispId: UInt32 = 0
            let snapshot: AetherStreamState
            let conts: [AsyncStream<AetherStreamState>.Continuation]

            slot.lock.lock()
            guard !slot.released, slot.connectGen == gen else {
                slot.lock.unlock()
                return
            }
            let prevDispId = slot.currentState.activeDisplayId
            let prevW = slot.currentState.displayWidth
            let prevH = slot.currentState.displayHeight
            slot.currentState.displays = displays
            if let active = displays.first(where: { $0.displayId == prevDispId }) ?? displays.first {
                slot.currentState.activeDisplayId = active.displayId
                slot.currentState.displayWidth = max(Int(active.width), 320)
                slot.currentState.displayHeight = max(Int(active.height), 240)
                if active.displayId != prevDispId
                    || slot.currentState.displayWidth != prevW
                    || slot.currentState.displayHeight != prevH
                {
                    keyframeSess = slot.session
                    keyframeDispId = active.displayId
                }
            }
            snapshot = slot.currentState
            conts = Array(slot.stateContinuations.values)
            slot.lock.unlock()

            keyframeSess?.requestKeyframe(displayId: keyframeDispId)
            conts.forEach { $0.yield(snapshot) }
        }

        func onTelemetry(telemetry: MobileTelemetry) {
            slot?.updateStateIfCurrent(gen: gen) { $0.telemetry = telemetry }
        }

        func onClipboardText(text: String) {
            slot?.emitClipboardIfCurrent(gen: gen, text: text)
        }

        func onPrivacyState(active: Bool) {
            slot?.updateStateIfCurrent(gen: gen) { $0.privacyActive = active }
        }

        func onHostNotice(level: UInt8, message: String) {
            slot?.updateStateIfCurrent(gen: gen) { $0.hostNotice = message.isEmpty ? nil : message }
        }

        func onDisconnected(reason: String) {
            guard let slot else { return }
            let snapshot: AetherStreamState
            let conts: [AsyncStream<AetherStreamState>.Continuation]
            slot.lock.lock()
            guard !slot.released, slot.connectGen == gen else {
                slot.lock.unlock()
                return
            }
            slot.connectGen &+= 1
            slot.session = nil
            slot.connectedGen = 0
            slot.pendingInitialDisplayId = nil
            slot.videoSink.reset()
            slot.currentState.connectionState = .disconnected
            slot.currentState.telemetry = nil
            slot.currentState.lastError = reason.isEmpty ? nil : reason
            snapshot = slot.currentState
            conts = Array(slot.stateContinuations.values)
            slot.lock.unlock()
            conts.forEach { $0.yield(snapshot) }
        }
    }
}
