import Foundation
import AetherClientFFI

/// Multi-window AetherDesk client facade for iOS, iPadOS, and macOS.
///
/// Shares a single persistent Ed25519 identity and QUIC runtime while managing multiple named
/// `AetherStreamSlot` instances (one per window, scene, or spatial panel).
public final class AetherMultiWindowClient: @unchecked Sendable {
    public let core: AetherMobileCore
    public let localEndpointId: String
    public let shortLocalId: String

    private let lock = NSLock()
    private var slotMap: [String: AetherStreamSlot] = [:]

    public init(dataDirectory: URL, deviceName: String) throws {
        try FileManager.default.createDirectory(at: dataDirectory, withIntermediateDirectories: true)
        self.core = try AetherMobileCore(dataDir: dataDirectory.path, deviceName: deviceName)
        self.localEndpointId = core.localEndpointId()
        self.shortLocalId = core.shortLocalId()
    }

    deinit {
        closeAll()
    }

    public func setDeviceName(_ name: String) {
        core.setDeviceName(name: name)
    }

    public func protocolVersion() -> UInt16 {
        AetherClientFFI.protocolVersion()
    }

    public func sdkVersion() -> String {
        AetherClientFFI.sdkVersion()
    }

    public func parseInviteUri(_ uri: String) -> MobilePairInvite? {
        parsePairUri(uri: uri.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    public func probeHost(
        hostId: String,
        directAddr: String = "",
        relayUrl: String = "",
        relayToken: String = ""
    ) async -> MobileProbeResult {
        await withCheckedContinuation { continuation in
            let coreRef = core
            DispatchQueue.global(qos: .utility).async {
                let res = coreRef.probeHost(
                    hostId: hostId.trimmingCharacters(in: .whitespacesAndNewlines),
                    directAddr: directAddr.trimmingCharacters(in: .whitespacesAndNewlines),
                    // The transport trims individual fields after splitting, including leading CRLF slots.
                    relayUrl: relayUrl,
                    relayToken: relayToken
                )
                continuation.resume(returning: res)
            }
        }
    }

    public func getOrCreateSlot(slotId: String) throws -> AetherStreamSlot {
        let key = slotId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { throw AetherClientError.blankSlotId }
        lock.lock()
        defer { lock.unlock() }
        if let existing = slotMap[key] {
            return existing
        }
        let created = AetherStreamSlot(slotId: key, core: core)
        slotMap[key] = created
        return created
    }

    public func findSlot(slotId: String) -> AetherStreamSlot? {
        lock.lock()
        defer { lock.unlock() }
        return slotMap[slotId.trimmingCharacters(in: .whitespacesAndNewlines)]
    }

    public var activeSlotIds: [String] {
        lock.lock()
        defer { lock.unlock() }
        return Array(slotMap.keys)
    }

    public func connectSlot(slotId: String, target: AetherConnectTarget) throws -> AetherStreamSlot {
        let slot = try getOrCreateSlot(slotId: slotId)
        slot.connect(target: target)
        return slot
    }

    public func disconnectSlot(slotId: String) {
        findSlot(slotId: slotId)?.disconnect()
    }

    public func closeSlot(slotId: String) {
        let key = slotId.trimmingCharacters(in: .whitespacesAndNewlines)
        lock.lock()
        let removed = slotMap.removeValue(forKey: key)
        lock.unlock()
        removed?.release()
    }

    public func closeAll() {
        lock.lock()
        let all = Array(slotMap.values)
        slotMap.removeAll()
        lock.unlock()
        all.forEach { $0.release() }
    }
}
