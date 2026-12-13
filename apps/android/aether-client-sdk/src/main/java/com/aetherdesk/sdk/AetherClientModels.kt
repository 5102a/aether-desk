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

    private fun resolvedRelayPairs(): List<Pair<String, String>> {
        val rawPrimaryUrls = relayUrl.split(',', ';', '\n', '\r')
            .map { it.trim() }
            .filter { it.isNotEmpty() }
        val rawPrimaryTokens = relayToken.split(',', ';', '\n', '\r').map { it.trim() }
        val defaultPrimaryTok = rawPrimaryTokens.firstOrNull().orEmpty()

        val candidates = mutableListOf<Pair<String, String>>()
        rawPrimaryUrls.forEachIndexed { idx, url ->
            val tok = rawPrimaryTokens.getOrNull(idx)?.takeIf { it.isNotEmpty() } ?: defaultPrimaryTok
            candidates.add(url to tok)
        }
        backupRelayUrls.forEachIndexed { idx, rawUrl ->
            val url = rawUrl.trim()
            if (url.isEmpty()) return@forEachIndexed
            val tok = backupRelayTokens.getOrNull(idx)?.trim().orEmpty().ifEmpty { defaultPrimaryTok }
            candidates.add(url to tok)
        }

        val dedup = LinkedHashMap<String, Pair<String, String>>()
        for ((url, tok) in candidates) {
            val key = url.lowercase()
            if (!dedup.containsKey(key)) {
                dedup[key] = url to tok
            }
        }
        return dedup.values.toList()
    }

    /** Encode primary + backup relay URLs in strict priority order for the Rust transport layer. */
    fun effectiveRelayUrlSpec(): String = resolvedRelayPairs().joinToString(",") { it.first }

    /** Encode shared or per-relay auth tokens aligned with [effectiveRelayUrlSpec]. */
    fun effectiveRelayTokenSpec(): String {
        val pairs = resolvedRelayPairs()
        if (pairs.isEmpty()) return relayToken.trim()
        val tokens = pairs.map { it.second }
        return if (tokens.toSet().size <= 1) {
            tokens.first()
        } else {
            tokens.joinToString(",")
        }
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
