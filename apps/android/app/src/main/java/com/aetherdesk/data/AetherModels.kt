package com.aetherdesk.data

import com.aetherdesk.ffi.MobileDisplayInfo
import com.aetherdesk.ffi.MobileForwardStats
import com.aetherdesk.ffi.MobileFsEntry
import com.aetherdesk.ffi.MobileTelemetry
import com.aetherdesk.theme.ThemeMode
import kotlinx.serialization.Serializable
import kotlinx.serialization.Transient

/**
 * Per-device Viewer-side session overrides saved locally on this mobile controller.
 * - First connection (`null` fields): inherits Host defaults (e.g. Host auto privacy screen).
 * - Adjusting a control during a session saves it ONLY on this controller for this device.
 * - Subsequent connections apply saved overrides without mutating the Host's own settings.
 */
@Serializable
data class PerDeviceViewerOverrides(
    val qualityKey: String? = null,
    val targetFps: Int? = null,
    val touchMode: String? = null,
    val privacyScreen: Boolean? = null,
    val viewOnly: Boolean? = null,
) {
    fun hasAny(): Boolean =
        qualityKey != null || targetFps != null || touchMode != null || privacyScreen != null || viewOnly != null
}

@Serializable
data class SavedDevice(
    val id: String,
    val name: String,
    val directAddr: String = "",
    val macAddress: String = "",
    val relayUrl: String = "",
    @Transient val relayToken: String = "",
    val osHint: String = "Desktop",
    val lastConnectedAtMs: Long = 0L,
    val viewerOverrides: PerDeviceViewerOverrides = PerDeviceViewerOverrides(),
)

data class DeviceProbeSnapshot(
    val probing: Boolean = false,
    val online: Boolean = false,
    val deviceName: String = "",
    val os: String = "",
    val rttMs: Float = 0f,
    val pathMode: String = "",
    val privacyActive: Boolean = false,
    val lastError: String? = null,
)

enum class DeviceFilter(val label: String) {
    ALL("全部"),
    CONNECTED("连接中"),
    ONLINE("在线"),
    HISTORY("历史"),
}

enum class TouchInputMode(val label: String) {
    TRACKPAD("触控板"),
    DIRECT("直触"),
}

enum class QualityOption(val key: String, val label: String) {
    CODING_SHARP("coding_sharp", "清晰文字"),
    SMOOTH("smooth", "流畅平衡"),
    BANDWIDTH_SAVER("bandwidth_saver", "省流模式"),
}

@Serializable
data class AppPrefs(
    val deviceName: String = "Android 手机",
    val defaultRelayUrl: String = "",
    @Transient val defaultRelayToken: String = "",
    val defaultQuality: String = "smooth",
    val defaultFps: Int = 60,
    val touchMode: String = "trackpad",
    val showTelemetryOverlay: Boolean = true,
    val themeMode: String = "DARK",
    val autoStartHost: Boolean = true,
    val showHostFloatingOrb: Boolean = true,
    val extraAllowedPeerIds: List<String> = emptyList(),
) {
    // Saving or importing an outgoing address must never allow incoming connections.
    fun inboundPeerIds(): List<String> = extraAllowedPeerIds
        .map { it.trim().lowercase() }.filter { it.isNotEmpty() }.distinct()

    fun tokenFor(device: SavedDevice): String =
        device.relayToken.ifBlank {
            if (device.relayUrl.isBlank() || device.relayUrl == defaultRelayUrl) defaultRelayToken else ""
        }

    fun resolvedTheme(): ThemeMode = when (themeMode.uppercase()) {
        "LIGHT" -> ThemeMode.LIGHT
        "SYSTEM" -> ThemeMode.SYSTEM
        else -> ThemeMode.DARK
    }

    fun resolvedTouchMode(): TouchInputMode =
        if (touchMode.equals("direct", ignoreCase = true)) TouchInputMode.DIRECT else TouchInputMode.TRACKPAD
}

data class MobileHostUiState(
    val running: Boolean = false,
    val relayOnline: Boolean = false,
    val connectedPeerName: String? = null,
    val statusMessage: String = "未启动",
    val projectionActive: Boolean = false,
    val accessibilityActive: Boolean = false,
    val inputAllowed: Boolean = true,
    val previewOrb: Boolean = false,
)

@Serializable
data class PersistedStore(
    val devices: List<SavedDevice> = emptyList(),
    val prefs: AppPrefs = AppPrefs(),
)

enum class ToastTone { INFO, SUCCESS, WARNING, ERROR }

data class ToastMessage(
    val id: Long,
    val text: String,
    val tone: ToastTone = ToastTone.INFO,
)

enum class MainTab(val label: String) {
    DEVICES("设备"),
    WORKSPACE("工作台"),
    SETTINGS("设置"),
}

enum class WorkspaceSubTab(val label: String) {
    TERMINALS("远程终端"),
    FORWARDS("端口映射"),
    FILES("文件管理"),
}

data class ActiveViewerState(
    val device: SavedDevice,
    val connecting: Boolean = true,
    val hostName: String = "",
    val hostOs: String = "",
    val codec: String = "h264",
    val displayWidth: Int = 1920,
    val displayHeight: Int = 1080,
    val activeDisplayId: UInt = 0u,
    val displays: List<MobileDisplayInfo> = emptyList(),
    val telemetry: MobileTelemetry? = null,
    val connectedAtMs: Long = System.currentTimeMillis(),
    val viewOnly: Boolean = false,
    val privacyActive: Boolean = false,
    val touchMode: TouchInputMode = TouchInputMode.TRACKPAD,
    val showStatsOverlay: Boolean = true,
    val showShortcutBar: Boolean = true,
    val qualityKey: String = "smooth",
    val targetFps: Int = 60,
    val hostNotice: String? = null,
    val cursorNormX: Float = 0.5f,
    val cursorNormY: Float = 0.5f,
)

data class TerminalSessionUi(
    val ptyId: ULong,
    val title: String,
    val output: String = "",
    val closed: Boolean = false,
    val exitMessage: String? = null,
)

data class TunnelWorkspaceState(
    val device: SavedDevice? = null,
    val connecting: Boolean = false,
    val connected: Boolean = false,
    val hostName: String = "",
    val hostOs: String = "",
    val pathMode: String = "",
    val rttMs: Float = 0f,
    val homeDir: String = "",
    val terminals: List<TerminalSessionUi> = emptyList(),
    val activeTerminalId: ULong? = null,
    val forwards: List<MobileForwardStats> = emptyList(),
    val selectedForwardId: ULong? = null,
    val remotePath: String = "",
    val remoteParentPath: String? = null,
    val remoteEntries: List<MobileFsEntry> = emptyList(),
    val fsLoading: Boolean = false,
    val transferProgress: Pair<Long, Long>? = null,
    val transferLabel: String = "",
)

fun shortDeviceId(id: String): String {
    val clean = id.trim()
    return if (clean.length > 14) "${clean.take(6)}…${clean.takeLast(4)}" else clean
}

fun formatBytes(bytes: Long): String {
    if (bytes < 1024L) return "$bytes B"
    val kb = bytes / 1024.0
    if (kb < 1024.0) return String.format("%.1f KB", kb)
    val mb = kb / 1024.0
    if (mb < 1024.0) return String.format("%.1f MB", mb)
    return String.format("%.2f GB", mb / 1024.0)
}

fun formatDurationSec(totalSec: Long): String {
    val s = totalSec.coerceAtLeast(0L)
    val h = s / 3600
    val m = (s % 3600) / 60
    val sec = s % 60
    return String.format("%02d:%02d:%02d", h, m, sec)
}
