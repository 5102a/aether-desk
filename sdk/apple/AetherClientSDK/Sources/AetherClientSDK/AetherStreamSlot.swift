import AVFoundation
import Foundation
import AetherClientFFI

/// Independent remote-desktop stream bound to one window/slot on iOS, iPadOS, macOS, or visionOS.
///
/// Owns its own `VideoToolboxStreamRenderer` and `MobileViewerSession`, allowing multiple PC/Mac
/// displays to stream concurrently into distinct windows and hot-swapping output layers cleanly.
public final class AetherStreamSlot: @unchecked Sendable {
    public let slotId: String
    public let renderer = VideoToolboxStreamRenderer()

    private let core: AetherMobileCore
    private let lock = NSLock()
    private var session: MobileViewerSession?
    private var connectGen: UInt64 = 0
    private var currentState: AetherStreamState
    private var stateContinuations: [UUID: AsyncStream<AetherStreamState>.Continuation] = [:]
    private var clipboardContinuations: [UUID: AsyncStream<String>.Continuation] = [:]

    public init(slotId: String, core: AetherMobileCore) {
        self.slotId = slotId
        self.core = core
        self.currentState = AetherStreamState(slotId: slotId)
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
            stateContinuations[id] = continuation
            lock.unlock()

            continuation.yield(initial)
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
            clipboardContinuations[id] = continuation
            lock.unlock()

            continuation.onTermination = { [weak self] _ in
                self?.removeClipboardContinuation(id)
            }
        }
    }

    public func connect(target: AetherConnectTarget) {
        disconnectInternal(nextState: .connecting)
        lock.lock()
        connectGen &+= 1
        let gen = connectGen
        lock.unlock()

        updateState { st in
            st.hostId = target.hostId
            st.connectionState = .connecting
            st.qualityPreset = target.qualityPreset
            st.targetFps = target.targetFps
            st.viewOnly = target.viewOnly
            st.lastError = nil
            st.hostNotice = nil
        }

        let bridge = CallbackBridge(slot: self, gen: gen, target: target)
        let coreRef = core
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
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
                guard let self else {
                    opened.disconnect()
                    return
                }
                self.lock.lock()
                let stillCurrent = (self.connectGen == gen)
                if stillCurrent {
                    self.session = opened
                }
                self.lock.unlock()
                if !stillCurrent {
                    opened.disconnect()
                }
            } catch {
                self?.handleConnectError(gen: gen, message: error.localizedDescription)
            }
        }
    }

    public func disconnect() {
        disconnectInternal(nextState: .disconnected)
    }

    public func release() {
        disconnectInternal(nextState: .disconnected)
        renderer.reset()
        lock.lock()
        let stateConts = Array(stateContinuations.values)
        let clipConts = Array(clipboardContinuations.values)
        stateContinuations.removeAll()
        clipboardContinuations.removeAll()
        lock.unlock()
        stateConts.forEach { $0.finish() }
        clipConts.forEach { $0.finish() }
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
        updateState {
            $0.cursorNormX = clampedX
            $0.cursorNormY = clampedY
        }
        let st = stateSnapshot
        activeSession()?.sendPointerMove(displayId: st.activeDisplayId, x: clampedX, y: clampedY, dx: dx, dy: dy)
    }

    public func sendMouseButton(normX: Float, normY: Float, button: AetherMouseButton, pressed: Bool) {
        let clampedX = min(max(normX, 0), 1)
        let clampedY = min(max(normY, 0), 1)
        updateState {
            $0.cursorNormX = clampedX
            $0.cursorNormY = clampedY
        }
        let st = stateSnapshot
        activeSession()?.sendMouseButton(
            displayId: st.activeDisplayId,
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
        let st = stateSnapshot
        let x = min(max(normX ?? st.cursorNormX, 0), 1)
        let y = min(max(normY ?? st.cursorNormY, 0), 1)
        activeSession()?.sendMouseWheel(displayId: st.activeDisplayId, x: x, y: y, deltaX: deltaX, deltaY: deltaY)
    }

    public func sendHidKey(hidUsage: UInt16, pressed: Bool) {
        activeSession()?.sendKey(hidUsage: hidUsage, pressed: pressed)
    }

    @discardableResult
    public func sendMacKeyCode(_ keyCode: UInt16, pressed: Bool) -> Bool {
        guard let hid = AppleKeyToHidMapper.fromMacKeyCode(keyCode) else { return false }
        activeSession()?.sendKey(hidUsage: hid, pressed: pressed)
        return true
    }

    /// Type ASCII text as HID keystrokes, or sync via remote clipboard if non-ASCII characters exist.
    @discardableResult
    public func sendText(_ text: String) -> Bool {
        guard let sess = activeSession() else { return false }
        guard !text.isEmpty else { return true }
        var mapped: [(UInt16, Bool)] = []
        mapped.reserveCapacity(text.count)
        for ch in text {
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
        let seq = virtualShortcutHidSequence(shortcutName: name)
        if !seq.isEmpty {
            activeSession()?.sendShortcutSequence(hidUsages: seq)
        }
    }

    public func sendSystemShortcut(_ name: String) {
        activeSession()?.sendSystemShortcut(name: name)
    }

    public func sendClipboardText(_ text: String) {
        guard !text.isEmpty else { return }
        activeSession()?.sendClipboardText(text: text)
    }

    // MARK: - Session Controls

    public func selectDisplay(_ displayId: UInt32) {
        updateState { st in
            st.activeDisplayId = displayId
            if let d = st.displays.first(where: { $0.displayId == displayId }) {
                st.displayWidth = max(Int(d.width), 320)
                st.displayHeight = max(Int(d.height), 240)
            }
        }
        activeSession()?.selectDisplay(displayId: displayId)
    }

    public func updateQuality(qualityPreset: String, targetFps: Int) {
        let clamped = min(max(targetFps, 1), 240)
        updateState {
            $0.qualityPreset = qualityPreset
            $0.targetFps = clamped
        }
        activeSession()?.updateQuality(qualityPreset: qualityPreset, targetFps: UInt16(clamped))
    }

    public func setViewOnly(_ viewOnly: Bool) {
        updateState { $0.viewOnly = viewOnly }
        activeSession()?.setViewOnly(viewOnly: viewOnly)
    }

    public func setPrivacyScreen(_ enabled: Bool) {
        activeSession()?.setPrivacyScreen(enabled: enabled)
    }

    public func requestKeyframe() {
        activeSession()?.requestKeyframe(displayId: stateSnapshot.activeDisplayId)
    }

    public func sendPowerAction(_ action: String) {
        activeSession()?.sendPowerAction(action: action)
    }

    // MARK: - Internal Helpers

    private func activeSession() -> MobileViewerSession? {
        lock.lock()
        defer { lock.unlock() }
        return session
    }

    private func isCurrentGen(_ gen: UInt64) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return connectGen == gen
    }

    private func updateState(_ mutate: (inout AetherStreamState) -> Void) {
        lock.lock()
        mutate(&currentState)
        let snapshot = currentState
        let conts = Array(stateContinuations.values)
        lock.unlock()
        conts.forEach { $0.yield(snapshot) }
    }

    private func emitClipboard(_ text: String) {
        lock.lock()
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
        guard isCurrentGen(gen) else { return }
        updateState {
            $0.connectionState = .error
            $0.lastError = message
        }
    }

    private func disconnectInternal(nextState: AetherConnectionState) {
        lock.lock()
        connectGen &+= 1
        let old = session
        session = nil
        lock.unlock()
        old?.disconnect()
        renderer.reset()
        updateState {
            $0.connectionState = nextState
            $0.telemetry = nil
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
            guard let slot, slot.isCurrentGen(gen) else { return }
            let initialId: UInt32
            if let wanted = target.initialDisplayId, info.displays.contains(where: { $0.displayId == wanted }) {
                initialId = wanted
            } else {
                initialId = info.displays.first(where: { $0.isPrimary })?.displayId
                    ?? info.displays.first?.displayId
                    ?? 0
            }
            let activeDisp = info.displays.first(where: { $0.displayId == initialId })
            let width = max(Int(activeDisp?.width ?? info.displayWidth), 320)
            let height = max(Int(activeDisp?.height ?? info.displayHeight), 240)

            slot.updateState { st in
                st.connectionState = .connected
                st.hostName = info.hostName
                st.hostOs = info.hostOs
                st.codec = info.codec
                st.displayWidth = width
                st.displayHeight = height
                st.activeDisplayId = initialId
                st.displays = info.displays
                st.connectedAtMs = Int64(Date().timeIntervalSince1970 * 1000)
                st.lastError = nil
            }
            if target.initialDisplayId != nil && activeDisp != nil {
                slot.activeSession()?.selectDisplay(displayId: initialId)
            }
            if let privacy = target.privacyScreenOverride {
                slot.activeSession()?.setPrivacyScreen(enabled: privacy)
            }
            slot.activeSession()?.requestKeyframe(displayId: initialId)
        }

        func onVideoFrame(frame: MobileEncodedFrame) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.renderer.enqueueAnnexBFrame(
                codec: frame.codec,
                isKeyframe: frame.isKeyframe,
                timestampUs: frame.timestampUs,
                data: frame.payload
            )
        }

        func onDisplaysUpdated(displays: [MobileDisplayInfo]) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.updateState { st in
                st.displays = displays
                if let active = displays.first(where: { $0.displayId == st.activeDisplayId }) ?? displays.first {
                    st.displayWidth = max(Int(active.width), 320)
                    st.displayHeight = max(Int(active.height), 240)
                }
            }
        }

        func onTelemetry(telemetry: MobileTelemetry) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.updateState { $0.telemetry = telemetry }
        }

        func onClipboardText(text: String) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.emitClipboard(text)
        }

        func onPrivacyState(active: Bool) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.updateState { $0.privacyActive = active }
        }

        func onHostNotice(level: UInt8, message: String) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.updateState { $0.hostNotice = message.isEmpty ? nil : message }
        }

        func onDisconnected(reason: String) {
            guard let slot, slot.isCurrentGen(gen) else { return }
            slot.lock.lock()
            slot.session = nil
            slot.lock.unlock()
            slot.updateState {
                $0.connectionState = .disconnected
                $0.lastError = reason.isEmpty ? nil : reason
            }
        }
    }
}
