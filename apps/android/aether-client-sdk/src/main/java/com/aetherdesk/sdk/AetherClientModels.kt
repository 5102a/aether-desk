package com.aetherdesk.sdk

import com.aetherdesk.ffi.MobileDisplayInfo
import com.aetherdesk.ffi.MobileTelemetry
import java.net.URI
import java.net.URISyntaxException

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
    /** Positional backup credentials. Only an omitted list can inherit a single bound primary token. */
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

    // Keep credentials out of logs, including URLs that might contain user info.
    override fun toString() = "AetherConnectTarget(qualityPreset=$qualityPreset, targetFps=$targetFps, viewOnly=$viewOnly)"

    private fun fields(spec: String) = spec.replace("\r\n", "\n")
        .split(',', ';', '\n', '\r').map { field ->
            // Match Rust str::trim: include NEL but exclude the JVM's four extra separators.
            field.trim { it == '\u0085' || (it.isWhitespace() && it !in '\u001c'..'\u001f') }
        }

    private fun relayKey(url: String): String {
        val uri = try {
            URI(url)
        } catch (_: URISyntaxException) {
            return url
        }
        // Leave ambiguous authorities and further URL normalization to Rust's RelayUrl.
        val scheme = uri.scheme?.lowercase()
        if (scheme != "http" && scheme != "https") return url
        val authority = uri.rawAuthority ?: return url
        if (uri.host == null || uri.rawUserInfo != null || '%' in authority) return url
        val end = scheme.length + 3 + authority.length
        return url.take(end).lowercase() + url.drop(end)
    }

    internal fun relaySpecs(): Pair<String, String> {
        val primaryUrls = fields(relayUrl)
        val primaryTokens = fields(relayToken)
        require(primaryTokens.size <= primaryUrls.size && backupRelayTokens.size <= backupRelayUrls.size) {
            "More token slots than relay URLs"
        }
        val sharedPrimary = primaryTokens.singleOrNull()
        val relays = linkedMapOf<String, Pair<String, String>>()

        fun add(url: String, token: String) {
            if (url.isEmpty()) return
            relays.putIfAbsent(relayKey(url), url to token)
        }
        primaryUrls.forEachIndexed { i, url ->
            add(url, sharedPrimary ?: primaryTokens.getOrNull(i).orEmpty())
        }
        val shared = sharedPrimary?.takeIf { relays.isNotEmpty() && backupRelayTokens.isEmpty() }
        backupRelayUrls.forEachIndexed { i, raw ->
            val urls = fields(raw)
            val tokens = fields(backupRelayTokens.getOrNull(i).orEmpty())
            require(urls.size == 1 && tokens.size == 1) {
                "Each backup entry must contain a single URL or token"
            }
            add(urls.single(), shared ?: tokens.single())
        }

        // Only a bare primary value can be shared. Preserve empty positions in explicit lists.
        val tokenSpec = shared ?: relays.values.joinToString(",") { it.second }
        return relays.values.joinToString(",") { it.first } to tokenSpec
    }

    /** Encode primary + backup relay URLs in strict priority order for the Rust transport layer. */
    fun effectiveRelayUrlSpec(): String = relaySpecs().first

    /** Encode shared or per-relay auth tokens aligned with [effectiveRelayUrlSpec]. */
    fun effectiveRelayTokenSpec(): String = relaySpecs().second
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
