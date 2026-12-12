import XCTest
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
        XCTAssertEqual(distinct.effectiveRelayTokenSpec(), "tok-primary,tok-backup1,tok-primary")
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

        XCTAssertNil(AppleKeyToHidMapper.fromAsciiChar("中"))
    }

    func testStreamStateComputesAspectRatioAndConnectionFlag() {
        var state = AetherStreamState(slotId: "win-1", displayWidth: 2560, displayHeight: 1440)
        XCTAssertFalse(state.isConnected)
        XCTAssertEqual(state.aspectRatio, 2560.0 / 1440.0, accuracy: 0.0001)
        state.connectionState = .connected
        XCTAssertTrue(state.isConnected)
    }
}
