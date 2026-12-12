package com.aetherdesk.sdk

import com.aetherdesk.ffi.MobileDisplayInfo
import com.aetherdesk.ffi.MobileTelemetry

enum class AetherConnectionState {
    IDLE,
    CONNECTING,
    CONNECTED,
    DISCONNECTED,
    ERROR,
}

enum class AetherMouseButton(val wireValue: String) {
    LEFT("left"),
    RIGHT("right"),
    MIDDLE("middle"),
}

/**
 * Parameters needed to open a remote-desktop viewer stream to an AetherDesk Host.
 */
data class AetherConnectTarget(
    val hostId: String,
    val directAddr: String = "",
    val relayUrl: String = "",
    val relayToken: String = "",
    /** Optional priority-ordered backup relay URLs (used for automatic failover & auto-failback). */
    val backupRelayUrls: List<String> = emptyList(),
    /** Optional per-backup relay tokens aligned with [backupRelayUrls] (empty entries inherit [relayToken]). */
    val backupRelayTokens: List<String> = emptyList(),
    val qualityPreset: String = "smooth",
    val targetFps: Int = 60,
    val viewOnly: Boolean = false,
    val initialDisplayId: UInt? = null,
    val privacyScreenOverride: Boolean? = null,
) {
    init {
        require(hostId.isNotBlank()) { "hostId must not be blank" }
        require(targetFps in 1..240) { "targetFps must be within 1..240" }
    }

    /** Encode primary + backup relay URLs in strict priority order for the Rust transport layer. */
    fun effectiveRelayUrlSpec(): String {
        val all = linkedSetOf<String>()
        relayUrl.split(',', ';', '\n', '\r')
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .forEach { all.add(it) }
        backupRelayUrls
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .forEach { all.add(it) }
        return all.joinToString(",")
    }

    /** Encode shared or per-relay auth tokens aligned with [effectiveRelayUrlSpec]. */
    fun effectiveRelayTokenSpec(): String {
        val primaryTok = relayToken.trim()
        val hasDistinctBackupTok = backupRelayTokens.any { it.trim().isNotEmpty() }
        if (!hasDistinctBackupTok) {
            return primaryTok
        }
        val tokens = mutableListOf(primaryTok)
        backupRelayUrls.indices.forEach { idx ->
            val t = backupRelayTokens.getOrNull(idx)?.trim().orEmpty()
            tokens.add(t.ifEmpty { primaryTok })
        }
        return tokens.joinToString(",")
    }
}

/**
 * Pure-Kotlin immutable snapshot of a single remote-desktop stream slot.
 * Exposed via `StateFlow<AetherStreamState>` so any UI toolkit (PICO Spatial SDK, Jetpack Compose,
 * or Android Views) can observe it without taking a Compose dependency in the SDK.
 */
data class AetherStreamState(
    val slotId: String,
    val hostId: String = "",
    val connectionState: AetherConnectionState = AetherConnectionState.IDLE,
    val hostName: String = "",
    val hostOs: String = "",
    val codec: String = "h264",
    val displayWidth: Int = 1920,
    val displayHeight: Int = 1080,
    val activeDisplayId: UInt = 0u,
    val displays: List<MobileDisplayInfo> = emptyList(),
    val telemetry: MobileTelemetry? = null,
    val qualityPreset: String = "smooth",
    val targetFps: Int = 60,
    val viewOnly: Boolean = false,
    val privacyActive: Boolean = false,
    val hostNotice: String? = null,
    val lastError: String? = null,
    val cursorNormX: Float = 0.5f,
    val cursorNormY: Float = 0.5f,
    val hasAttachedSurface: Boolean = false,
    val connectedAtMs: Long = 0L,
) {
    val isConnected: Boolean
        get() = connectionState == AetherConnectionState.CONNECTED

    val aspectRatio: Float
        get() = displayWidth.coerceAtLeast(1).toFloat() / displayHeight.coerceAtLeast(1).toFloat()
}
