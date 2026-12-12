import Foundation
import AetherClientFFI

public enum AetherConnectionState: String, Sendable, Equatable {
    case idle
    case connecting
    case connected
    case disconnected
    case error
}

public enum AetherMouseButton: String, Sendable, Equatable {
    case left = "left"
    case right = "right"
    case middle = "middle"
}

public enum AetherClientError: Error, LocalizedError, Sendable {
    case blankHostId
    case invalidTargetFps(Int)
    case blankSlotId

    public var errorDescription: String? {
        switch self {
        case .blankHostId: return "hostId must not be blank"
        case .invalidTargetFps(let fps): return "targetFps (\(fps)) must be within 1...240"
        case .blankSlotId: return "slotId must not be blank"
        }
    }
}

/// Parameters required to connect a remote-desktop viewer stream to an AetherDesk Host.
/// Supports priority-ordered primary + backup relays (with shared or per-relay auth tokens).
public struct AetherConnectTarget: Sendable, Equatable {
    public let hostId: String
    public let directAddr: String
    public let relayUrl: String
    public let relayToken: String
    public let backupRelayUrls: [String]
    public let backupRelayTokens: [String]
    public let qualityPreset: String
    public let targetFps: Int
    public let viewOnly: Bool
    public let initialDisplayId: UInt32?
    public let privacyScreenOverride: Bool?

    public init(
        hostId: String,
        directAddr: String = "",
        relayUrl: String = "",
        relayToken: String = "",
        backupRelayUrls: [String] = [],
        backupRelayTokens: [String] = [],
        qualityPreset: String = "smooth",
        targetFps: Int = 60,
        viewOnly: Bool = false,
        initialDisplayId: UInt32? = nil,
        privacyScreenOverride: Bool? = nil
    ) throws {
        let cleanHost = hostId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanHost.isEmpty else { throw AetherClientError.blankHostId }
        guard (1...240).contains(targetFps) else { throw AetherClientError.invalidTargetFps(targetFps) }

        self.hostId = cleanHost
        self.directAddr = directAddr.trimmingCharacters(in: .whitespacesAndNewlines)
        self.relayUrl = relayUrl
        self.relayToken = relayToken
        self.backupRelayUrls = backupRelayUrls
        self.backupRelayTokens = backupRelayTokens
        self.qualityPreset = qualityPreset
        self.targetFps = targetFps
        self.viewOnly = viewOnly
        self.initialDisplayId = initialDisplayId
        self.privacyScreenOverride = privacyScreenOverride
    }

    /// Encode primary + backup relay URLs in strict priority order for the Rust transport engine.
    public func effectiveRelayUrlSpec() -> String {
        var seen = Set<String>()
        var ordered: [String] = []
        let separators = CharacterSet(charactersIn: ",;\n\r")
        for raw in relayUrl.components(separatedBy: separators) + backupRelayUrls {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            let key = trimmed.lowercased()
            if seen.insert(key).inserted {
                ordered.append(trimmed)
            }
        }
        return ordered.joined(separator: ",")
    }

    /// Encode shared or per-relay auth tokens aligned with `effectiveRelayUrlSpec()`.
    public func effectiveRelayTokenSpec() -> String {
        let primaryTok = relayToken.trimmingCharacters(in: .whitespacesAndNewlines)
        let hasDistinctBackup = backupRelayTokens.contains {
            !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        if !hasDistinctBackup {
            return primaryTok
        }
        var tokens = [primaryTok]
        for idx in backupRelayUrls.indices {
            let candidate = idx < backupRelayTokens.count
                ? backupRelayTokens[idx].trimmingCharacters(in: .whitespacesAndNewlines)
                : ""
            tokens.append(candidate.isEmpty ? primaryTok : candidate)
        }
        return tokens.joined(separator: ",")
    }
}

/// Pure-Swift immutable snapshot of a single remote-desktop stream slot (works identically in
/// SwiftUI, UIKit, AppKit, and visionOS RealityKit windows).
public struct AetherStreamState: Sendable, Equatable {
    public let slotId: String
    public var hostId: String
    public var connectionState: AetherConnectionState
    public var hostName: String
    public var hostOs: String
    public var codec: String
    public var displayWidth: Int
    public var displayHeight: Int
    public var activeDisplayId: UInt32
    public var displays: [MobileDisplayInfo]
    public var telemetry: MobileTelemetry?
    public var qualityPreset: String
    public var targetFps: Int
    public var viewOnly: Bool
    public var privacyActive: Bool
    public var hostNotice: String?
    public var lastError: String?
    public var cursorNormX: Float
    public var cursorNormY: Float
    public var connectedAtMs: Int64

    public init(
        slotId: String,
        hostId: String = "",
        connectionState: AetherConnectionState = .idle,
        hostName: String = "",
        hostOs: String = "",
        codec: String = "h264",
        displayWidth: Int = 1920,
        displayHeight: Int = 1080,
        activeDisplayId: UInt32 = 0,
        displays: [MobileDisplayInfo] = [],
        telemetry: MobileTelemetry? = nil,
        qualityPreset: String = "smooth",
        targetFps: Int = 60,
        viewOnly: Bool = false,
        privacyActive: Bool = false,
        hostNotice: String? = nil,
        lastError: String? = nil,
        cursorNormX: Float = 0.5,
        cursorNormY: Float = 0.5,
        connectedAtMs: Int64 = 0
    ) {
        self.slotId = slotId
        self.hostId = hostId
        self.connectionState = connectionState
        self.hostName = hostName
        self.hostOs = hostOs
        self.codec = codec
        self.displayWidth = displayWidth
        self.displayHeight = displayHeight
        self.activeDisplayId = activeDisplayId
        self.displays = displays
        self.telemetry = telemetry
        self.qualityPreset = qualityPreset
        self.targetFps = targetFps
        self.viewOnly = viewOnly
        self.privacyActive = privacyActive
        self.hostNotice = hostNotice
        self.lastError = lastError
        self.cursorNormX = cursorNormX
        self.cursorNormY = cursorNormY
        self.connectedAtMs = connectedAtMs
    }

    public var isConnected: Bool {
        connectionState == .connected
    }

    public var aspectRatio: Double {
        Double(max(displayWidth, 1)) / Double(max(displayHeight, 1))
    }
}
