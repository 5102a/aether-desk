import XCTest
import AetherClientFFI
@testable import AetherClientSDK

final class AetherClientSDKTests: XCTestCase {
    func testConnectTargetEncodesPriorityRelaysAndTokenInheritance() throws {
        let shared = try AetherConnectTarget(
            hostId: "peer-123",
            relayUrl: "https://primary.example.com",
            relayToken: "shared-tok",
            backupRelayUrls: ["https://backup.example.com", "https://primary.example.com"]
        )
        XCTAssertEqual(shared.effectiveRelayUrlSpec(), "https://primary.example.com,https://backup.example.com")
        XCTAssertEqual(shared.effectiveRelayTokenSpec(), "shared-tok")

        let distinct = try AetherConnectTarget(
            hostId: "peer-123",
            relayUrl: "https://primary.example.com",
            relayToken: "tok-primary",
            backupRelayUrls: ["https://backup1.example.com", "https://backup2.example.com"],
            backupRelayTokens: ["tok-backup1", ""]
        )
        XCTAssertEqual(distinct.effectiveRelayTokenSpec(), "tok-primary,tok-backup1,")

        // Duplicate, case-variant, blank, blank-primary, and multi-URL primary alignment.
        let dupAndBlank = try AetherConnectTarget(
            hostId: "peer-123",
            relayUrl: "https://primary.example.com",
            relayToken: "tok-p",
            backupRelayUrls: ["https://PRIMARY.example.com", "", "https://backup.example.com"],
            backupRelayTokens: ["tok-dup", "tok-empty", "tok-b"]
        )
        XCTAssertEqual(dupAndBlank.effectiveRelayUrlSpec(), "https://primary.example.com,https://backup.example.com")
        XCTAssertEqual(dupAndBlank.effectiveRelayTokenSpec(), "tok-p,tok-b")

        let blankPrimary = try AetherConnectTarget(
            hostId: "peer-123",
            relayUrl: "",
            relayToken: "",
            backupRelayUrls: ["https://b1.example.com", "https://b2.example.com"],
            backupRelayTokens: ["t1", "t2"]
        )
        XCTAssertEqual(blankPrimary.effectiveRelayUrlSpec(), "https://b1.example.com,https://b2.example.com")
        XCTAssertEqual(blankPrimary.effectiveRelayTokenSpec(), "t1,t2")

        let multiPrimary = try AetherConnectTarget(
            hostId: "peer-123",
            relayUrl: "https://p.example.com,https://b1.example.com",
            relayToken: "tok-p",
            backupRelayUrls: ["https://b2.example.com"],
            backupRelayTokens: ["tok-b2"]
        )
        XCTAssertEqual(
            multiPrimary.effectiveRelayUrlSpec(),
            "https://p.example.com,https://b1.example.com,https://b2.example.com"
        )
        XCTAssertEqual(multiPrimary.effectiveRelayTokenSpec(), "tok-p,tok-p,tok-b2")
    }

    func testEmptyRelaySlotsAndCRLFDoNotShiftTokens() throws {
        let target = try AetherConnectTarget(
            hostId: "peer",
            relayUrl: "https://first.example.com,,https://second.example.com\r\nhttps://third.example.com",
            relayToken: "one,unused,two;three"
        )
        XCTAssertEqual(target.effectiveRelayUrlSpec(),
                       "https://first.example.com,https://second.example.com,https://third.example.com")
        XCTAssertEqual(target.effectiveRelayTokenSpec(), "one,two,three")
    }

    func testRelayListsPreserveEmptyAndMissingTokens() throws {
        let urls = "https://a,https://b,https://c,https://d"
        for (input, expected) in [
            ("first,,third", "first,,third,"),
            ("\r\nsecond\r\n\r\nfourth", ",second,,fourth"),
            ("first;\r\nthird;", "first,,third,"),
            ("first,", "first,,,"),
            ("first", "first"),
            ("same,same,same,same", "same,same,same,same")
        ] {
            let target = try AetherConnectTarget(hostId: "peer", relayUrl: urls, relayToken: input)
            XCTAssertEqual(target.effectiveRelayTokenSpec(), expected)
        }

        let explicit = try AetherConnectTarget(
            hostId: "peer", relayUrl: "https://a", relayToken: "primary",
            backupRelayUrls: ["https://b", "https://c", "https://d"],
            backupRelayTokens: ["backup", ""]
        )
        XCTAssertEqual(explicit.effectiveRelayTokenSpec(), "primary,backup,,")

        let list = try AetherConnectTarget(
            hostId: "peer", relayUrl: "https://a,https://b", relayToken: "first,second",
            backupRelayUrls: ["https://c"]
        )
        XCTAssertEqual(list.effectiveRelayTokenSpec(), "first,second,")

        let noPrimary = try AetherConnectTarget(
            hostId: "peer", relayToken: "unbound",
            backupRelayUrls: ["https://b", "https://c"], backupRelayTokens: ["backup"]
        )
        XCTAssertEqual(noPrimary.effectiveRelayTokenSpec(), "backup,")
        let unbound = try AetherConnectTarget(
            hostId: "peer", relayToken: "unbound", backupRelayUrls: ["https://b"]
        )
        XCTAssertEqual(unbound.effectiveRelayTokenSpec(), "")
        XCTAssertEqual(try AetherConnectTarget(hostId: "peer", relayToken: "unbound").effectiveRelayTokenSpec(), "")
    }

    func testBackupFieldsCannotInsertAnotherRelaySlot() {
        for value in ["a,b", "a;b", "\r\nb", "a\n", "a\rb"] {
            XCTAssertThrowsError(try AetherConnectTarget(hostId: "peer", backupRelayUrls: [value]))
            XCTAssertThrowsError(try AetherConnectTarget(hostId: "peer", backupRelayTokens: [value]))
        }
    }

    func testViewerReceivesPairedRelayFields() throws {
        let target = try AetherConnectTarget(
            hostId: "peer", relayUrl: "\r\nhttps://a/Path,https://A/Path,https://a/path,https://b",
            relayToken: "skip,first,duplicate,,last", backupRelayUrls: ["https://c"]
        )
        let core = FakeCore()
        let slot = AetherStreamSlot(slotId: "relay", core: core, videoSink: FakeVideoSink(), dialSyncForTests: true)
        slot.connect(target: target)
        XCTAssertEqual(core.lastRelayURLs, "https://a/Path,https://a/path,https://b,https://c")
        XCTAssertEqual(core.lastRelayTokens, "first,,last,")
    }

    func testConnectTargetRejectsBlankHostOrInvalidFps() {
        XCTAssertThrowsError(try AetherConnectTarget(hostId: "   "))
        XCTAssertThrowsError(try AetherConnectTarget(hostId: "peer-123", targetFps: 0))
    }

    func testAppleKeyToHidMapperCoversMacKeyCodesAndAscii() {
        XCTAssertEqual(AppleKeyToHidMapper.fromMacKeyCode(0x00), 0x04) // A
        XCTAssertEqual(AppleKeyToHidMapper.fromMacKeyCode(0x24), 0x28) // Return
        XCTAssertEqual(AppleKeyToHidMapper.fromMacKeyCode(0x35), 0x29) // Escape
        XCTAssertEqual(AppleKeyToHidMapper.fromMacKeyCode(0x37), AppleKeyToHidMapper.hidLeftMeta)
        XCTAssertNil(AppleKeyToHidMapper.fromMacKeyCode(0xFFFF))

        let lower = AppleKeyToHidMapper.fromAsciiChar("a")
        XCTAssertEqual(lower?.hidUsage, 0x04)
        XCTAssertEqual(lower?.shift, false)

        let upper = AppleKeyToHidMapper.fromAsciiChar("A")
        XCTAssertEqual(upper?.hidUsage, 0x04)
        XCTAssertEqual(upper?.shift, true)

        let atSign = AppleKeyToHidMapper.fromAsciiChar("@")
        XCTAssertEqual(atSign?.hidUsage, 0x1F)
        XCTAssertEqual(atSign?.shift, true)

        let crlf = AppleKeyToHidMapper.fromAsciiChar("\r\n")
        XCTAssertEqual(crlf?.hidUsage, 0x28)
        XCTAssertEqual(crlf?.shift, false)

        XCTAssertNil(AppleKeyToHidMapper.fromAsciiChar("中"))
    }

    func testStreamStateComputesAspectRatioAndConnectionFlag() {
        var state = AetherStreamState(slotId: "win-1", displayWidth: 2560, displayHeight: 1440)
        XCTAssertFalse(state.isConnected)
        XCTAssertEqual(state.aspectRatio, 2560.0 / 1440.0, accuracy: 0.0001)
        state.connectionState = .connected
        XCTAssertTrue(state.isConnected)
    }

    private final class FakeSession: SlotViewerSessionProtocol, @unchecked Sendable {
        var disconnected = false
        var keys: [(UInt16, Bool)] = []
        var clipboard: [String] = []
        var power: [String] = []
        var selectedDisplays: [UInt32] = []
        var keyframes: [UInt32] = []
        var privacyCalls: [Bool] = []

        func disconnect() { disconnected = true }
        func sendPointerMove(displayId: UInt32, x: Float, y: Float, dx: Int16, dy: Int16) {}
        func sendMouseButton(displayId: UInt32, x: Float, y: Float, button: String, pressed: Bool) {}
        func sendMouseWheel(displayId: UInt32, x: Float, y: Float, deltaX: Float, deltaY: Float) {}
        func sendKey(hidUsage: UInt16, pressed: Bool) { keys.append((hidUsage, pressed)) }
        func sendShortcutSequence(hidUsages: [UInt16]) {}
        func sendSystemShortcut(name: String) {}
        func sendClipboardText(text: String) { clipboard.append(text) }
        func selectDisplay(displayId: UInt32) { selectedDisplays.append(displayId) }
        func updateQuality(qualityPreset: String, targetFps: UInt16) {}
        func setViewOnly(viewOnly: Bool) {}
        func setPrivacyScreen(enabled: Bool) { privacyCalls.append(enabled) }
        func requestKeyframe(displayId: UInt32) { keyframes.append(displayId) }
        func sendPowerAction(action: String) { power.append(action) }
    }

    private final class FakeVideoSink: SlotVideoSinkProtocol, @unchecked Sendable {
        var frameCount = 0
        var resetCount = 0
        func reset() { resetCount += 1 }
        func enqueueAnnexBFrame(codec: String, isKeyframe: Bool, timestampUs: UInt64, data: Data) {
            frameCount += 1
        }
    }

    private final class FakeCore: SlotViewerCoreProtocol, @unchecked Sendable {
        var callbacks: [MobileViewerCallback] = []
        var sessions: [FakeSession] = []
        var lastRelayURLs: String?
        var lastRelayTokens: String?
        let onDial: ((MobileViewerCallback, FakeSession) -> Void)?

        init(onDial: ((MobileViewerCallback, FakeSession) -> Void)? = nil) {
            self.onDial = onDial
        }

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
            lastRelayURLs = relayUrl
            lastRelayTokens = relayToken
            let s = FakeSession()
            callbacks.append(callback)
            sessions.append(s)
            onDial?(callback, s)
            return s
        }
    }

    private func fakeFrame(id: UInt32 = 1) -> MobileEncodedFrame {
        MobileEncodedFrame(
            frameId: id,
            displayId: 0,
            codec: "h264",
            isKeyframe: true,
            timestampUs: 1000,
            payload: Data([0, 0, 0, 1, 0x65])
        )
    }

    func testReconnectSuppressesStaleCallbacksInBothOrders() throws {
        let core = FakeCore()
        let sink = FakeVideoSink()
        let slot = AetherStreamSlot(slotId: "win-1", core: core, videoSink: sink, dialSyncForTests: true)

        // Order 1: B, B, A -> counts reach 1, 2 and stay 2 after stale A callback.
        slot.connect(target: try AetherConnectTarget(hostId: "host-A"))
        let cbA = core.callbacks[0]
        slot.connect(target: try AetherConnectTarget(hostId: "host-B"))
        let cbB = core.callbacks[1]

        cbB.onVideoFrame(frame: fakeFrame(id: 1))
        XCTAssertEqual(sink.frameCount, 1)
        cbB.onVideoFrame(frame: fakeFrame(id: 2))
        XCTAssertEqual(sink.frameCount, 2)
        cbA.onVideoFrame(frame: fakeFrame(id: 99))
        cbA.onDisconnected(reason: "stale A")
        XCTAssertEqual(sink.frameCount, 2)
        XCTAssertEqual(slot.stateSnapshot.hostId, "host-B")

        // Order 2: A, B, B -> counts stay 0 on stale A, then reach 1 and 2 on B.
        sink.frameCount = 0
        slot.connect(target: try AetherConnectTarget(hostId: "host-A2"))
        let cbA2 = core.callbacks[2]
        slot.connect(target: try AetherConnectTarget(hostId: "host-B2"))
        let cbB2 = core.callbacks[3]

        cbA2.onVideoFrame(frame: fakeFrame(id: 88))
        XCTAssertEqual(sink.frameCount, 0)
        cbB2.onVideoFrame(frame: fakeFrame(id: 3))
        XCTAssertEqual(sink.frameCount, 1)
        cbB2.onVideoFrame(frame: fakeFrame(id: 4))
        XCTAssertEqual(sink.frameCount, 2)
    }

    func testStartupSyncCallbacksDisconnectStopsInputAndCrlfHandling() throws {
        let displays = [
            MobileDisplayInfo(displayId: 0, name: "Main", width: 1920, height: 1080, refreshHz: 60, isPrimary: true, isVirtual: false),
            MobileDisplayInfo(displayId: 1, name: "Side", width: 2560, height: 1440, refreshHz: 60, isPrimary: false, isVirtual: false),
        ]
        let info = MobileViewerConnectInfo(
            hostName: "HostSync",
            hostId: "host-sync",
            hostOs: "windows",
            codec: "h264",
            bitDepth: 8,
            displayWidth: 1920,
            displayHeight: 1080,
            displays: displays
        )

        // 1. Synchronous onConnected before connectViewer returns replays selectDisplay/privacy/keyframe.
        let coreSync = FakeCore { cb, _ in cb.onConnected(info: info) }
        let sink = FakeVideoSink()
        let slot = AetherStreamSlot(slotId: "win-sync", core: coreSync, videoSink: sink, dialSyncForTests: true)
        slot.connect(
            target: try AetherConnectTarget(
                hostId: "host-sync",
                initialDisplayId: 1,
                privacyScreenOverride: true
            )
        )
        let sess = coreSync.sessions[0]
        XCTAssertEqual(sess.selectedDisplays, [1])
        XCTAssertEqual(sess.privacyCalls, [true])
        XCTAssertEqual(sess.keyframes, [1])
        XCTAssertEqual(slot.stateSnapshot.displayWidth, 2560)

        // CRLF emits one Return keystroke (0x28).
        XCTAssertTrue(slot.sendText("a\r\nb"))
        XCTAssertEqual(sess.keys.filter { $0.0 == 0x28 && $0.1 }.count, 1)

        // Disconnect stops input immediately.
        slot.disconnect()
        let keysBefore = sess.keys.count
        slot.sendHidKey(hidUsage: 0x04, pressed: true)
        XCTAssertFalse(slot.sendText("x"))
        XCTAssertEqual(sess.keys.count, keysBefore)
        XCTAssertTrue(sess.disconnected)

        // 2. Synchronous onDisconnected before connectViewer returns immediately disconnects session.
        let coreDead = FakeCore { cb, _ in cb.onDisconnected(reason: "rejected") }
        let slotDead = AetherStreamSlot(slotId: "win-dead", core: coreDead, videoSink: FakeVideoSink(), dialSyncForTests: true)
        slotDead.connect(target: try AetherConnectTarget(hostId: "host-dead"))
        XCTAssertTrue(coreDead.sessions[0].disconnected)
        XCTAssertEqual(slotDead.stateSnapshot.connectionState, .disconnected)
        XCTAssertFalse(slotDead.sendText("blocked"))

        // 3. viewOnly blocks clipboard fallback in sendText.
        let coreVo = FakeCore()
        let slotVo = AetherStreamSlot(slotId: "win-vo", core: coreVo, videoSink: FakeVideoSink(), dialSyncForTests: true)
        slotVo.connect(target: try AetherConnectTarget(hostId: "host-vo", viewOnly: true))
        XCTAssertFalse(slotVo.sendText("中文"))
        slotVo.sendClipboardText("private")
        slotVo.sendPowerAction("lock")
        XCTAssertFalse(slotVo.sendMacKeyCode(0x00, pressed: true))
        XCTAssertTrue(coreVo.sessions[0].clipboard.isEmpty)
        XCTAssertTrue(coreVo.sessions[0].power.isEmpty)
        XCTAssertTrue(coreVo.sessions[0].keys.isEmpty)

        slotVo.setViewOnly(false)
        slotVo.sendClipboardText("allowed")
        XCTAssertEqual(coreVo.sessions[0].clipboard, ["allowed"])
        XCTAssertTrue(slotVo.sendMacKeyCode(0x00, pressed: true))
        XCTAssertEqual(coreVo.sessions[0].keys.count, 1)
    }
}
