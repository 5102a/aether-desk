package com.aetherdesk.data

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import android.util.AtomicFile
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.aetherdesk.ffi.AetherMobileCore
import com.aetherdesk.ffi.MobileDisplayInfo
import com.aetherdesk.ffi.MobileEncodedFrame
import com.aetherdesk.ffi.MobileHostCallback
import com.aetherdesk.ffi.MobileHostSession
import com.aetherdesk.ffi.MobilePtyCallback
import com.aetherdesk.ffi.MobileTelemetry
import com.aetherdesk.ffi.MobileTransferCallback
import com.aetherdesk.ffi.MobileTunnelSession
import com.aetherdesk.ffi.MobileViewerCallback
import com.aetherdesk.ffi.MobileViewerConnectInfo
import com.aetherdesk.ffi.MobileViewerSession
import com.aetherdesk.ffi.parsePairUri
import com.aetherdesk.ffi.virtualShortcutHidSequence
import com.aetherdesk.host.AetherAccessibilityService
import com.aetherdesk.host.AetherHostProjectionService
import com.aetherdesk.host.CaptureGeometry
import com.aetherdesk.video.HardwareVideoDecoder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.atomic.AtomicLong

class AetherAppState(private val context: Context) {
    companion object {
        private const val TAG = "AetherAppState"
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val json = Json { ignoreUnknownKeys = true; prettyPrint = true; encodeDefaults = true }
    private val storeFile = AtomicFile(File(context.filesDir, "aether_mobile_store.json"))
    private val toastSeq = AtomicLong(1L)
    private val ptySeq = AtomicLong(1L)
    private val forwardSeq = AtomicLong(1L)

    val core: AetherMobileCore
    val videoDecoder = HardwareVideoDecoder()

    var localEndpointId by mutableStateOf("")
        private set
    var shortLocalId by mutableStateOf("")
        private set

    var activeTab by mutableStateOf(MainTab.DEVICES)
    var workspaceSubTab by mutableStateOf(WorkspaceSubTab.TERMINALS)
    var deviceFilter by mutableStateOf(DeviceFilter.ALL)
    var selectedDeviceDetailId by mutableStateOf<String?>(null)

    var prefs by mutableStateOf(AppPrefs(deviceName = Build.MODEL ?: "Android 手机"))
        private set

    val devices = mutableStateListOf<SavedDevice>()
    var probeStates by mutableStateOf<Map<String, DeviceProbeSnapshot>>(emptyMap())
        private set

    var activeViewer by mutableStateOf<ActiveViewerState?>(null)
        private set
    private var viewerSession: MobileViewerSession? = null

    var tunnelState by mutableStateOf(TunnelWorkspaceState())
        private set
    private var tunnelSession: MobileTunnelSession? = null

    var hostUiState by mutableStateOf(MobileHostUiState())
        private set
    private var hostSession: MobileHostSession? = null
    private var hostScreen: CaptureGeometry? = null

    val toasts = mutableStateListOf<ToastMessage>()

    init {
        loadStore()
        val dataDir = File(context.filesDir, "core").apply { mkdirs() }
        core = AetherMobileCore(dataDir.absolutePath, prefs.deviceName)
        localEndpointId = core.localEndpointId()
        shortLocalId = core.shortLocalId()
        Log.i(TAG, "AetherMobileCore initialized. localEndpointId=$localEndpointId")
        if (prefs.autoStartHost && allowedPeerIds().isNotEmpty()) {
            startMobileHost(silent = true)
        }
    }

    // ------------------------------------------------------------------------
    // Floating Toast Queue (zero layout shift)
    // ------------------------------------------------------------------------

    fun showToast(text: String, tone: ToastTone = ToastTone.INFO) {
        scope.launch {
            val id = toastSeq.getAndIncrement()
            toasts.add(ToastMessage(id, text, tone))
            if (toasts.size > 3) {
                toasts.removeAt(0)
            }
            delay(2800L)
            toasts.removeAll { it.id == id }
        }
    }

    fun copyToClipboard(label: String, text: String) {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        cm?.setPrimaryClip(ClipData.newPlainText(label, text))
        showToast("已复制$label", ToastTone.SUCCESS)
    }

    // ------------------------------------------------------------------------
    // Persistence & Device Management
    // ------------------------------------------------------------------------

    private fun loadStore() {
        try {
            val parsed = json.decodeFromString<PersistedStore>(storeFile.readFully().decodeToString())
            prefs = parsed.prefs
            devices.clear()
            devices.addAll(parsed.devices)
        } catch (_: java.io.FileNotFoundException) {
            // First launch has no store.
        } catch (_: Exception) {
            Log.w(TAG, "Failed reading persisted store")
        }
    }

    private fun saveStore(nextDevices: List<SavedDevice> = devices.toList(), nextPrefs: AppPrefs = prefs): Boolean {
        try {
            val payload = PersistedStore(devices = nextDevices, prefs = nextPrefs)
            val bytes = json.encodeToString(payload).encodeToByteArray()
            val stream = storeFile.startWrite()
            try {
                stream.write(bytes)
                storeFile.finishWrite(stream)
                return true
            } catch (e: Exception) {
                storeFile.failWrite(stream)
                throw e
            }
        } catch (_: Exception) {
            Log.w(TAG, "Failed saving store")
            showToast("设备设置保存失败", ToastTone.ERROR)
            return false
        }
    }

    fun updatePrefs(transform: (AppPrefs) -> AppPrefs) {
        val updated = transform(prefs)
        if (saveStore(nextPrefs = updated)) applyPrefs(updated)
    }

    private fun applyPrefs(updated: AppPrefs) {
        if (updated.defaultRelayUrl != prefs.defaultRelayUrl) {
            devices.indices.filter { devices[it].relayUrl.isBlank() }.forEach { i ->
                devices[i] = devices[i].copy(relayToken = "")
            }
        }
        prefs = updated
        core.setDeviceName(updated.deviceName)
    }

    fun importPairUri(uri: String, connectImmediately: Boolean = false): SavedDevice? {
        val inv = parsePairUri(uri.trim()) ?: return null
        val existing = devices.firstOrNull { it.id.equals(inv.endpointId, ignoreCase = true) }
        val saved = SavedDevice(
            id = inv.endpointId,
            name = inv.deviceName.ifBlank { existing?.name ?: shortDeviceId(inv.endpointId) },
            directAddr = inv.directAddr.ifBlank { existing?.directAddr.orEmpty() },
            macAddress = inv.macAddress.ifBlank { existing?.macAddress.orEmpty() },
            relayUrl = inv.relayUrl.ifBlank { existing?.relayUrl.orEmpty() },
            relayToken = inv.relayToken.ifBlank {
                existing?.takeIf { inv.relayUrl.isBlank() || inv.relayUrl == it.relayUrl }?.relayToken.orEmpty()
            },
            osHint = inv.osHint.ifBlank { existing?.osHint ?: "Desktop" },
            lastConnectedAtMs = existing?.lastConnectedAtMs ?: 0L,
            viewerOverrides = existing?.viewerOverrides ?: PerDeviceViewerOverrides(),
        )
        val nextPrefs = if (prefs.defaultRelayUrl.isBlank() && inv.relayUrl.isNotBlank()) {
            prefs.copy(defaultRelayUrl = inv.relayUrl, defaultRelayToken = inv.relayToken)
        } else prefs
        if (!upsertDevice(saved, nextPrefs)) return null
        showToast("已识别设备 ${saved.name}", ToastTone.SUCCESS)
        if (connectImmediately || inv.autoConnect) {
            selectedDeviceDetailId = saved.id
            activeTab = MainTab.DEVICES
            if (connectImmediately) {
                connectRemoteDesktop(saved)
            }
        }
        return saved
    }

    fun readClipboardText(): String? {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val item = cm?.primaryClip?.getItemAt(0) ?: return null
        return item.coerceToText(context)?.toString()?.trim()?.takeIf { it.isNotEmpty() }
    }

    fun shareTextViaSystem(title: String, text: String) {
        val intent = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_SUBJECT, title)
            putExtra(Intent.EXTRA_TEXT, text)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(Intent.createChooser(intent, title).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    fun wakeDeviceWol(device: SavedDevice) {
        val mac = device.macAddress.trim()
        if (mac.isEmpty()) {
            showToast("请先在编辑中填写目标电脑的网卡 MAC 地址", ToastTone.WARNING)
            return
        }
        scope.launch {
            try {
                withContext(Dispatchers.IO) {
                    com.aetherdesk.ffi.sendWolMagicPacket(mac)
                }
                showToast("已向 ${device.name} 发送局域网唤醒包 ($mac)", ToastTone.SUCCESS)
            } catch (e: Exception) {
                showToast("唤醒失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun sendDevicePowerAction(device: SavedDevice, action: String) {
        val label = when (action) {
            "restart" -> "重启电脑"
            "shutdown" -> "关闭电脑"
            "sleep" -> "休眠"
            "lock" -> "锁屏"
            else -> action
        }
        showToast("正在向 ${device.name} 发送「$label」指令…", ToastTone.INFO)
        scope.launch {
            try {
                val msg = withContext(Dispatchers.IO) {
                    core.sendPowerAction(
                        hostId = device.id,
                        directAddr = device.directAddr,
                        relayUrl = effectiveRelayUrl(device),
                        relayToken = effectiveRelayToken(device),
                        action = action,
                    )
                }
                showToast("${device.name} 已执行「$label」：$msg", ToastTone.SUCCESS)
            } catch (e: Exception) {
                showToast("电源操作失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun setMobileHostInputAllowed(allowed: Boolean) {
        hostSession?.setInputEnabled(allowed)
        hostUiState = hostUiState.copy(inputAllowed = allowed)
        showToast(
            if (allowed) "已允许电脑端远程触控" else "已暂停电脑端触控（仅观看）",
            ToastTone.INFO,
        )
    }

    fun disconnectMobileHostPeer() {
        hostSession?.disconnectPeer()
        hostUiState = hostUiState.copy(connectedPeerName = null, statusMessage = "已强制断开远端连接")
        showToast("已强制断开电脑端连接", ToastTone.WARNING)
    }

    fun setHostOrbPreview(preview: Boolean) {
        hostUiState = hostUiState.copy(previewOrb = preview)
    }

    fun upsertDevice(device: SavedDevice, nextPrefs: AppPrefs = prefs): Boolean {
        val cleanId = device.id.trim()
        if (cleanId.isEmpty()) return false
        val normalized = device.copy(
            id = cleanId,
            name = device.name.trim().ifEmpty { shortDeviceId(cleanId) },
            directAddr = device.directAddr.trim(),
            relayUrl = device.relayUrl.trim(),
            relayToken = device.relayToken.trim(),
        )
        val idx = devices.indexOfFirst { it.id.equals(cleanId, ignoreCase = true) }
        if (!saveDevice(idx, normalized, nextPrefs)) return false
        probeDevice(normalized)
        return true
    }

    private fun saveDevice(idx: Int, device: SavedDevice, nextPrefs: AppPrefs = prefs): Boolean {
        val next = devices.toMutableList()
        if (idx >= 0) next[idx] = device else next.add(0, device)
        if (!saveStore(nextDevices = next, nextPrefs = nextPrefs)) return false
        if (nextPrefs != prefs) applyPrefs(nextPrefs)
        if (idx >= 0) {
            devices[idx] = device
        } else {
            devices.add(0, device)
        }
        return true
    }

    fun removeDevice(deviceId: String) {
        val next = devices.filterNot { it.id.equals(deviceId, ignoreCase = true) }
        if (!saveStore(nextDevices = next)) {
            showToast("未移除设备，请重试或停止被控服务", ToastTone.ERROR)
            return
        }
        devices.removeAll { it.id.equals(deviceId, ignoreCase = true) }
        if (selectedDeviceDetailId.equals(deviceId, ignoreCase = true)) {
            selectedDeviceDetailId = null
        }
        showToast("已移除已保存设备。本机配对请在设置中管理", ToastTone.INFO)
    }

    fun effectiveRelayUrl(device: SavedDevice): String =
        device.relayUrl.ifBlank { prefs.defaultRelayUrl }

    fun effectiveRelayToken(device: SavedDevice): String =
        prefs.tokenFor(device)

    fun isDeviceConnected(deviceId: String): Boolean =
        activeViewer?.device?.id.equals(deviceId, ignoreCase = true) ||
            (tunnelState.connected && tunnelState.device?.id.equals(deviceId, ignoreCase = true))

    fun probeAllDevices() {
        if (devices.isEmpty()) return
        devices.toList().forEach { probeDevice(it) }
    }

    fun probeDevice(device: SavedDevice) {
        val key = device.id.lowercase()
        probeStates = probeStates + (key to (probeStates[key] ?: DeviceProbeSnapshot()).copy(probing = true))
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                core.probeHost(
                    hostId = device.id,
                    directAddr = device.directAddr,
                    relayUrl = effectiveRelayUrl(device),
                    relayToken = effectiveRelayToken(device),
                )
            }
            val snap = DeviceProbeSnapshot(
                probing = false,
                online = result.online,
                deviceName = result.deviceName,
                os = result.os,
                rttMs = result.rttMs,
                pathMode = result.pathMode,
                privacyActive = result.privacyActive,
                lastError = result.error,
            )
            probeStates = probeStates + (key to snap)
            if (result.online && result.os.isNotBlank()) {
                val idx = devices.indexOfFirst { it.id.equals(device.id, ignoreCase = true) }
                if (idx >= 0 && devices[idx].osHint != result.os) {
                    saveDevice(idx, devices[idx].copy(osHint = result.os))
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Remote Desktop Viewer Session
    // ------------------------------------------------------------------------

    fun connectRemoteDesktop(device: SavedDevice) {
        disconnectRemoteDesktop(silent = true)
        markLastConnected(device.id)
        val ov = device.viewerOverrides
        val initialQuality = ov.qualityKey ?: prefs.defaultQuality
        val initialFps = ov.targetFps ?: prefs.defaultFps
        val initialTouch = when (ov.touchMode?.lowercase()) {
            "direct" -> TouchInputMode.DIRECT
            "trackpad" -> TouchInputMode.TRACKPAD
            else -> prefs.resolvedTouchMode()
        }
        val initialViewOnly = ov.viewOnly ?: false
        activeViewer = ActiveViewerState(
            device = device,
            connecting = true,
            hostName = device.name,
            viewOnly = initialViewOnly,
            touchMode = initialTouch,
            showStatsOverlay = prefs.showTelemetryOverlay,
            qualityKey = initialQuality,
            targetFps = initialFps,
        )

        val cb = object : MobileViewerCallback {
            override fun onConnected(info: MobileViewerConnectInfo) {
                scope.launch {
                    val primaryId = info.displays.firstOrNull { it.isPrimary }?.displayId
                        ?: info.displays.firstOrNull()?.displayId ?: 0u
                    activeViewer = activeViewer?.copy(
                        connecting = false,
                        hostName = info.hostName,
                        hostOs = info.hostOs,
                        codec = info.codec,
                        displayWidth = info.displayWidth.toInt().coerceAtLeast(320),
                        displayHeight = info.displayHeight.toInt().coerceAtLeast(240),
                        activeDisplayId = primaryId,
                        displays = info.displays,
                        connectedAtMs = System.currentTimeMillis(),
                    )
                    // Apply per-device privacy override ONLY if user previously toggled it on this phone.
                    // Otherwise (`null`), honor the Host's own default privacy setting!
                    val desiredPriv = device.viewerOverrides.privacyScreen
                    if (desiredPriv != null) {
                        viewerSession?.setPrivacyScreen(desiredPriv)
                    }
                    showToast("已连接 ${info.hostName}", ToastTone.SUCCESS)
                }
            }

            override fun onVideoFrame(frame: MobileEncodedFrame) {
                videoDecoder.submitFrame(
                    codecName = frame.codec,
                    isKeyframe = frame.isKeyframe,
                    timestampUs = frame.timestampUs.toLong(),
                    annexB = frame.payload,
                )
            }

            override fun onDisplaysUpdated(displays: List<MobileDisplayInfo>) {
                scope.launch {
                    val cur = activeViewer ?: return@launch
                    val activeDisp = displays.firstOrNull { it.displayId == cur.activeDisplayId }
                        ?: displays.firstOrNull()
                    activeViewer = cur.copy(
                        displays = displays,
                        displayWidth = activeDisp?.width?.toInt() ?: cur.displayWidth,
                        displayHeight = activeDisp?.height?.toInt() ?: cur.displayHeight,
                    )
                }
            }

            override fun onTelemetry(telemetry: MobileTelemetry) {
                scope.launch {
                    activeViewer = activeViewer?.copy(telemetry = telemetry)
                }
            }

            override fun onClipboardText(text: String) {
                scope.launch {
                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    cm?.setPrimaryClip(ClipData.newPlainText("AetherDesk", text))
                }
            }

            override fun onPrivacyState(active: Boolean) {
                scope.launch {
                    activeViewer = activeViewer?.copy(privacyActive = active)
                }
            }

            override fun onHostNotice(level: UByte, message: String) {
                scope.launch {
                    activeViewer = activeViewer?.copy(hostNotice = message.ifBlank { null })
                }
            }

            override fun onDisconnected(reason: String) {
                scope.launch {
                    viewerSession = null
                    videoDecoder.detachSurface()
                    val wasActive = activeViewer != null
                    activeViewer = null
                    if (wasActive && reason.isNotBlank()) {
                        showToast(reason, if (reason.contains("主动")) ToastTone.INFO else ToastTone.WARNING)
                    }
                }
            }
        }

        scope.launch {
            try {
                val session = withContext(Dispatchers.IO) {
                    core.connectViewer(
                        hostId = device.id,
                        directAddr = device.directAddr,
                        relayUrl = effectiveRelayUrl(device),
                        relayToken = effectiveRelayToken(device),
                        qualityPreset = initialQuality,
                        targetFps = initialFps.toUShort(),
                        viewOnly = false,
                        callback = cb,
                    )
                }
                viewerSession = session
            } catch (e: Exception) {
                activeViewer = null
                showToast("远程桌面连接失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun disconnectRemoteDesktop(silent: Boolean = false) {
        viewerSession?.disconnect()
        viewerSession = null
        videoDecoder.detachSurface()
        activeViewer = null
        if (!silent) {
            showToast("已断开远程桌面", ToastTone.INFO)
        }
    }

    fun sendPointerMove(normX: Float, normY: Float, dx: Int = 0, dy: Int = 0) {
        val v = activeViewer ?: return
        val x = normX.coerceIn(0f, 1f)
        val y = normY.coerceIn(0f, 1f)
        activeViewer = v.copy(cursorNormX = x, cursorNormY = y)
        viewerSession?.sendPointerMove(
            displayId = v.activeDisplayId,
            x = x,
            y = y,
            dx = dx.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
            dy = dy.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
        )
    }

    fun sendMouseClick(normX: Float, normY: Float, button: String = "left") {
        val v = activeViewer ?: return
        val x = normX.coerceIn(0f, 1f)
        val y = normY.coerceIn(0f, 1f)
        activeViewer = v.copy(cursorNormX = x, cursorNormY = y)
        viewerSession?.sendMouseButton(v.activeDisplayId, x, y, button, true)
        viewerSession?.sendMouseButton(v.activeDisplayId, x, y, button, false)
    }

    fun sendMouseButton(normX: Float, normY: Float, button: String, pressed: Boolean) {
        val v = activeViewer ?: return
        viewerSession?.sendMouseButton(
            v.activeDisplayId,
            normX.coerceIn(0f, 1f),
            normY.coerceIn(0f, 1f),
            button,
            pressed,
        )
    }

    fun sendMouseScroll(deltaX: Float, deltaY: Float) {
        val v = activeViewer ?: return
        viewerSession?.sendMouseWheel(v.activeDisplayId, v.cursorNormX, v.cursorNormY, deltaX, deltaY)
    }

    fun sendVirtualShortcut(name: String) {
        val seq = virtualShortcutHidSequence(name)
        if (seq.isNotEmpty()) {
            viewerSession?.sendShortcutSequence(seq)
        }
    }

    fun sendSystemShortcut(name: String) {
        viewerSession?.sendSystemShortcut(name)
        showToast("已发送快捷指令", ToastTone.INFO)
    }

    fun sendClipboardToRemote(text: String) {
        if (text.isEmpty()) return
        viewerSession?.sendClipboardText(text)
        showToast("已发送到远端剪贴板", ToastTone.SUCCESS)
    }

    fun selectRemoteDisplay(displayId: UInt) {
        val v = activeViewer ?: return
        val target = v.displays.firstOrNull { it.displayId == displayId }
        activeViewer = v.copy(
            activeDisplayId = displayId,
            displayWidth = target?.width?.toInt() ?: v.displayWidth,
            displayHeight = target?.height?.toInt() ?: v.displayHeight,
        )
        viewerSession?.selectDisplay(displayId)
    }

    private fun updateDeviceViewerOverrides(
        deviceId: String,
        transform: (PerDeviceViewerOverrides) -> PerDeviceViewerOverrides,
    ): Boolean {
        val idx = devices.indexOfFirst { it.id.equals(deviceId, ignoreCase = true) }
        if (idx < 0) return false
        return saveDevice(idx, devices[idx].copy(viewerOverrides = transform(devices[idx].viewerOverrides)))
    }

    fun clearDeviceViewerOverrides(deviceId: String) {
        if (updateDeviceViewerOverrides(deviceId) { PerDeviceViewerOverrides() }) {
            showToast("已恢复为沿用被控端默认配置", ToastTone.INFO)
        }
    }

    fun updateViewerQuality(qualityKey: String, fps: Int) {
        val v = activeViewer ?: return
        activeViewer = v.copy(qualityKey = qualityKey, targetFps = fps)
        viewerSession?.updateQuality(qualityKey, fps.toUShort())
        updateDeviceViewerOverrides(v.device.id) { it.copy(qualityKey = qualityKey, targetFps = fps) }
    }

    fun toggleViewerViewOnly() {
        val v = activeViewer ?: return
        val next = !v.viewOnly
        activeViewer = v.copy(viewOnly = next)
        viewerSession?.setViewOnly(next)
        updateDeviceViewerOverrides(v.device.id) { it.copy(viewOnly = next) }
        showToast(if (next) "已切换只读观摩（仅对本控制端生效）" else "已恢复键鼠控制", ToastTone.INFO)
    }

    fun toggleViewerPrivacy() {
        val v = activeViewer ?: return
        val next = !v.privacyActive
        viewerSession?.setPrivacyScreen(next)
        updateDeviceViewerOverrides(v.device.id) { it.copy(privacyScreen = next) }
        showToast(if (next) "正在开启远端防窥屏" else "正在关闭远端防窥屏", ToastTone.INFO)
    }

    fun setViewerTouchMode(mode: TouchInputMode) {
        val v = activeViewer ?: return
        activeViewer = v.copy(touchMode = mode)
        updateDeviceViewerOverrides(v.device.id) {
            it.copy(touchMode = if (mode == TouchInputMode.DIRECT) "direct" else "trackpad")
        }
    }

    fun toggleViewerStatsOverlay() {
        val v = activeViewer ?: return
        activeViewer = v.copy(showStatsOverlay = !v.showStatsOverlay)
    }

    fun toggleViewerShortcutBar() {
        val v = activeViewer ?: return
        activeViewer = v.copy(showShortcutBar = !v.showShortcutBar)
    }

    fun sendRemotePower(action: String) {
        viewerSession?.sendPowerAction(action)
        showToast("已发送电源指令", ToastTone.WARNING)
    }

    // ------------------------------------------------------------------------
    // Headless Tunnel Session (Multi-Terminal, Multi-Port-Forward, Files)
    // ------------------------------------------------------------------------

    fun openWorkspaceForDevice(device: SavedDevice, targetSubTab: WorkspaceSubTab) {
        workspaceSubTab = targetSubTab
        activeTab = MainTab.WORKSPACE
        selectedDeviceDetailId = null

        if (tunnelState.connected && tunnelState.device?.id.equals(device.id, ignoreCase = true)) {
            if (targetSubTab == WorkspaceSubTab.FILES && tunnelState.remoteEntries.isEmpty()) {
                refreshRemoteFiles("")
            }
            return
        }
        connectTunnel(device, autoLoadFiles = (targetSubTab == WorkspaceSubTab.FILES))
    }

    fun connectTunnel(device: SavedDevice, autoLoadFiles: Boolean = false) {
        disconnectTunnel(silent = true)
        markLastConnected(device.id)
        tunnelState = TunnelWorkspaceState(device = device, connecting = true)
        scope.launch {
            try {
                val session = withContext(Dispatchers.IO) {
                    core.connectTunnel(
                        hostId = device.id,
                        directAddr = device.directAddr,
                        relayUrl = effectiveRelayUrl(device),
                        relayToken = effectiveRelayToken(device),
                    )
                }
                val info = withContext(Dispatchers.IO) { session.info() }
                tunnelSession = session
                tunnelState = TunnelWorkspaceState(
                    device = device,
                    connecting = false,
                    connected = true,
                    hostName = info.deviceName,
                    hostOs = info.os,
                    pathMode = info.pathMode,
                    rttMs = info.rttMs,
                    homeDir = info.homeDir,
                    remotePath = info.homeDir,
                )
                showToast("工作台已连接 ${info.deviceName}", ToastTone.SUCCESS)
                if (autoLoadFiles) {
                    refreshRemoteFiles("")
                }
            } catch (e: Exception) {
                tunnelState = TunnelWorkspaceState(device = device, connecting = false, connected = false)
                showToast("隧道连接失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun disconnectTunnel(silent: Boolean = false) {
        tunnelSession?.disconnect()
        tunnelSession = null
        tunnelState = TunnelWorkspaceState()
        if (!silent) {
            showToast("已断开工作台隧道", ToastTone.INFO)
        }
    }

    // ---- Multi-Terminal ----

    fun createNewTerminal() {
        val sess = tunnelSession
        if (sess == null) {
            showToast("请先在「设备」中选择一台电脑连接工作台", ToastTone.WARNING)
            return
        }
        val id = ptySeq.getAndIncrement().toULong()
        val label = "终端 #${tunnelState.terminals.size + 1}"
        val ui = TerminalSessionUi(ptyId = id, title = label, output = "正在打开远端终端…\n")
        tunnelState = tunnelState.copy(
            terminals = tunnelState.terminals + ui,
            activeTerminalId = id,
        )

        val cb = object : MobilePtyCallback {
            override fun onOutput(ptyId: ULong, text: String) {
                scope.launch {
                    val updated = tunnelState.terminals.map { term ->
                        if (term.ptyId == ptyId) {
                            val combined = (term.output + text).takeLast(32_000)
                            term.copy(output = combined)
                        } else term
                    }
                    tunnelState = tunnelState.copy(terminals = updated)
                }
            }

            override fun onExited(ptyId: ULong, code: Int, message: String) {
                scope.launch {
                    val updated = tunnelState.terminals.map { term ->
                        if (term.ptyId == ptyId) {
                            term.copy(closed = true, exitMessage = message)
                        } else term
                    }
                    tunnelState = tunnelState.copy(terminals = updated)
                }
            }
        }

        scope.launch {
            try {
                withContext(Dispatchers.IO) {
                    sess.openPty(id, 90u, 28u, null, cb)
                }
                tunnelState = tunnelState.copy(
                    terminals = tunnelState.terminals.map {
                        if (it.ptyId == id && it.output.startsWith("正在打开")) it.copy(output = "") else it
                    }
                )
            } catch (e: Exception) {
                tunnelState = tunnelState.copy(
                    terminals = tunnelState.terminals.map {
                        if (it.ptyId == id) it.copy(closed = true, exitMessage = e.message) else it
                    }
                )
                showToast("打开终端失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun selectTerminal(ptyId: ULong?) {
        tunnelState = tunnelState.copy(activeTerminalId = ptyId)
    }

    fun sendTerminalInput(ptyId: ULong, text: String) {
        val sess = tunnelSession ?: return
        scope.launch(Dispatchers.IO) {
            try {
                sess.ptyWrite(ptyId, text)
            } catch (e: Exception) {
                showToast("发送失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun closeTerminal(ptyId: ULong) {
        tunnelSession?.ptyClose(ptyId)
        val remaining = tunnelState.terminals.filterNot { it.ptyId == ptyId }
        val nextActive = if (tunnelState.activeTerminalId == ptyId) null else tunnelState.activeTerminalId
        tunnelState = tunnelState.copy(terminals = remaining, activeTerminalId = nextActive)
    }

    // ---- Multi-Port-Forward ----

    fun addLocalForward(listenPort: Int, targetHost: String, targetPort: Int) {
        val sess = tunnelSession ?: run {
            showToast("请先连接远端工作台", ToastTone.WARNING)
            return
        }
        val ruleId = forwardSeq.getAndIncrement().toULong()
        scope.launch {
            try {
                val stats = withContext(Dispatchers.IO) {
                    sess.addLocalForward(ruleId, listenPort.toUShort(), targetHost, targetPort.toUShort())
                }
                tunnelState = tunnelState.copy(
                    forwards = tunnelState.forwards + stats,
                    selectedForwardId = ruleId,
                )
                showToast("已启动正向映射", ToastTone.SUCCESS)
            } catch (e: Exception) {
                showToast("添加端口映射失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun addReverseForward(remotePort: Int, localHost: String, localPort: Int) {
        val sess = tunnelSession ?: run {
            showToast("请先连接远端工作台", ToastTone.WARNING)
            return
        }
        val ruleId = forwardSeq.getAndIncrement().toULong()
        scope.launch {
            try {
                val stats = withContext(Dispatchers.IO) {
                    sess.addReverseForward(ruleId, remotePort.toUShort(), localHost, localPort.toUShort())
                }
                tunnelState = tunnelState.copy(
                    forwards = tunnelState.forwards + stats,
                    selectedForwardId = ruleId,
                )
                showToast("已启动反向映射", ToastTone.SUCCESS)
            } catch (e: Exception) {
                showToast("添加反向映射失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun refreshForwards() {
        val sess = tunnelSession ?: return
        scope.launch {
            val list = withContext(Dispatchers.IO) { sess.listForwards() }
            tunnelState = tunnelState.copy(forwards = list)
        }
    }

    fun selectForward(ruleId: ULong?) {
        tunnelState = tunnelState.copy(selectedForwardId = ruleId)
    }

    fun removeForward(ruleId: ULong) {
        tunnelSession?.removeForward(ruleId)
        val remaining = tunnelState.forwards.filterNot { it.ruleId == ruleId }
        val nextSel = if (tunnelState.selectedForwardId == ruleId) null else tunnelState.selectedForwardId
        tunnelState = tunnelState.copy(forwards = remaining, selectedForwardId = nextSel)
        showToast("已停止映射规则", ToastTone.INFO)
    }

    // ---- Remote File Manager ----

    fun refreshRemoteFiles(path: String) {
        val sess = tunnelSession ?: return
        tunnelState = tunnelState.copy(fsLoading = true)
        scope.launch {
            try {
                val res = withContext(Dispatchers.IO) { sess.fsList(path) }
                tunnelState = tunnelState.copy(
                    remotePath = res.resolvedPath,
                    remoteParentPath = res.parentPath,
                    remoteEntries = res.entries,
                    fsLoading = false,
                )
            } catch (e: Exception) {
                tunnelState = tunnelState.copy(fsLoading = false)
                showToast("读取目录失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun createRemoteFolder(folderName: String) {
        val sess = tunnelSession ?: return
        val clean = folderName.trim()
        if (clean.isEmpty()) return
        val sep = if (tunnelState.remotePath.contains("\\")) "\\" else "/"
        val target = tunnelState.remotePath.trimEnd('/', '\\') + sep + clean
        scope.launch {
            try {
                withContext(Dispatchers.IO) { sess.fsMkdir(target) }
                showToast("已新建文件夹 $clean", ToastTone.SUCCESS)
                refreshRemoteFiles(tunnelState.remotePath)
            } catch (e: Exception) {
                showToast("新建失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun removeRemoteEntry(entry: com.aetherdesk.ffi.MobileFsEntry) {
        val sess = tunnelSession ?: return
        scope.launch {
            try {
                withContext(Dispatchers.IO) { sess.fsRemove(entry.path, entry.isDir) }
                showToast("已删除 ${entry.name}", ToastTone.INFO)
                refreshRemoteFiles(tunnelState.remotePath)
            } catch (e: Exception) {
                showToast("删除失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun uploadUriToRemote(uri: Uri) {
        val sess = tunnelSession ?: run {
            showToast("请先连接工作台", ToastTone.WARNING)
            return
        }
        scope.launch {
            val fileName = resolveUriDisplayName(uri) ?: "upload_${System.currentTimeMillis()}"
            tunnelState = tunnelState.copy(transferLabel = "上传 $fileName", transferProgress = 0L to 1L)
            try {
                val tempFile = withContext(Dispatchers.IO) {
                    val out = File(context.cacheDir, fileName)
                    context.contentResolver.openInputStream(uri)?.use { input ->
                        FileOutputStream(out).use { output -> input.copyTo(output) }
                    } ?: error("无法读取选中文件")
                    out
                }
                val sep = if (tunnelState.remotePath.contains("\\")) "\\" else "/"
                val remoteTarget = tunnelState.remotePath.trimEnd('/', '\\') + sep + fileName
                withContext(Dispatchers.IO) {
                    sess.pushFile(
                        localPath = tempFile.absolutePath,
                        remotePath = remoteTarget,
                        overwrite = true,
                        callback = object : MobileTransferCallback {
                            override fun onProgress(doneBytes: ULong, totalBytes: ULong) {
                                scope.launch {
                                    tunnelState = tunnelState.copy(
                                        transferProgress = doneBytes.toLong() to totalBytes.toLong().coerceAtLeast(1L)
                                    )
                                }
                            }
                        }
                    )
                    tempFile.delete()
                }
                tunnelState = tunnelState.copy(transferProgress = null, transferLabel = "")
                showToast("已上传 $fileName", ToastTone.SUCCESS)
                refreshRemoteFiles(tunnelState.remotePath)
            } catch (e: Exception) {
                tunnelState = tunnelState.copy(transferProgress = null, transferLabel = "")
                showToast("上传失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun downloadRemoteEntry(entry: com.aetherdesk.ffi.MobileFsEntry) {
        val sess = tunnelSession ?: return
        if (entry.isDir) return
        scope.launch {
            tunnelState = tunnelState.copy(transferLabel = "下载 ${entry.name}", transferProgress = 0L to entry.sizeBytes.toLong().coerceAtLeast(1L))
            try {
                val downloadDir = File(context.getExternalFilesDir(null) ?: context.filesDir, "Downloads").apply { mkdirs() }
                val dest = File(downloadDir, entry.name)
                withContext(Dispatchers.IO) {
                    sess.pullFile(
                        remotePath = entry.path,
                        localPath = dest.absolutePath,
                        callback = object : MobileTransferCallback {
                            override fun onProgress(doneBytes: ULong, totalBytes: ULong) {
                                scope.launch {
                                    tunnelState = tunnelState.copy(
                                        transferProgress = doneBytes.toLong() to totalBytes.toLong().coerceAtLeast(1L)
                                    )
                                }
                            }
                        }
                    )
                }
                tunnelState = tunnelState.copy(transferProgress = null, transferLabel = "")
                showToast("已保存到 ${dest.name}", ToastTone.SUCCESS)
            } catch (e: Exception) {
                tunnelState = tunnelState.copy(transferProgress = null, transferLabel = "")
                showToast("下载失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    private fun resolveUriDisplayName(uri: Uri): String? {
        return context.contentResolver.query(uri, null, null, null, null)?.use { cursor ->
            val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (idx >= 0 && cursor.moveToFirst()) cursor.getString(idx) else null
        }
    }

    private fun markLastConnected(deviceId: String) {
        val idx = devices.indexOfFirst { it.id.equals(deviceId, ignoreCase = true) }
        if (idx >= 0) {
            saveDevice(idx, devices[idx].copy(lastConnectedAtMs = System.currentTimeMillis()))
        }
    }

    fun allowedPeerIds(): List<String> = prefs.inboundPeerIds()

    fun setHostPairing(rawId: String, allow: Boolean) {
        val id = rawId.trim().lowercase()
        if (allow && (hostSession != null || hostUiState.running)) {
            showToast("请先关闭被控服务，再在本机确认配对", ToastTone.WARNING)
            return
        }
        if (allow && (!id.matches(Regex("[a-f0-9]{64}")) || id.equals(localEndpointId, true))) {
            showToast("请核对对方的完整设备 ID", ToastTone.WARNING)
            return
        }
        val ids = allowedPeerIds().toMutableSet()
        if (allow) ids.add(id) else ids.remove(id)
        val updated = prefs.copy(extraAllowedPeerIds = ids.toList())
        if (!saveStore(nextPrefs = updated)) {
            showToast("配对变更未保存，请重试", ToastTone.ERROR)
            return
        }
        applyPrefs(updated)
        if (!allow) {
            val session = hostSession
            if (session == null || ids.isEmpty()) stopMobileHost(silent = true)
            else session.setAllowedPeers(ids.toList())
        }
        showToast(if (allow) "已配对" else "已解除配对", ToastTone.SUCCESS)
    }

    fun refreshHostPermissionsState() {
        hostUiState = hostUiState.copy(
            projectionActive = AetherHostProjectionService.isProjectionReady,
            accessibilityActive = AetherAccessibilityService.isEnabled(),
        )
    }

    fun onProjectionGranted(resultCode: Int, data: Intent) {
        AetherHostProjectionService.onProjectionChanged = { width, height ->
            if (width == 0 || height == 0) {
                stopMobileHost(silent = true, stopProjection = false)
                AetherHostProjectionService.onProjectionChanged = null
            } else {
                if (hostScreen?.encodedWidth != width || hostScreen?.encodedHeight != height) {
                    startMobileHost(silent = true)
                }
                refreshHostPermissionsState()
                showToast("已开启手机屏幕共享，电脑端可实时查看", ToastTone.SUCCESS)
            }
        }
        val intent = Intent(context, AetherHostProjectionService::class.java).apply {
            action = AetherHostProjectionService.ACTION_START
            putExtra(AetherHostProjectionService.EXTRA_RESULT_CODE, resultCode)
            putExtra(AetherHostProjectionService.EXTRA_RESULT_DATA, data)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            context.startForegroundService(intent)
        } else {
            context.startService(intent)
        }
    }

    @Volatile private var hostSessionGen: Long = 0L

    fun startMobileHost(silent: Boolean = false) {
        stopMobileHost(silent = true, stopProjection = false)
        val gen = ++hostSessionGen
        val peers = allowedPeerIds()
        if (peers.isEmpty()) {
            if (!silent) showToast("请先在本机设置中确认配对", ToastTone.WARNING)
            return
        }
        val screen = AetherHostProjectionService.displayGeometry(context)
        hostScreen = screen
        val w = screen.encodedWidth.toUInt()
        val h = screen.encodedHeight.toUInt()

        val cb = object : MobileHostCallback {
            override fun onStatusChanged(running: Boolean, relayOnline: Boolean, peerName: String?, message: String) {
                scope.launch {
                    if (gen != hostSessionGen) return@launch
                    hostUiState = hostUiState.copy(
                        running = running,
                        relayOnline = relayOnline,
                        connectedPeerName = peerName,
                        statusMessage = message,
                        projectionActive = AetherHostProjectionService.isProjectionReady,
                        accessibilityActive = AetherAccessibilityService.isEnabled(),
                    )
                }
            }

            override fun onPeerConnected(peerId: String, peerName: String, peerOs: String) {
                scope.launch {
                    val idx = devices.indexOfFirst { it.id.equals(peerId, ignoreCase = true) }
                    if (idx >= 0) {
                        saveDevice(idx, devices[idx].copy(
                            lastConnectedAtMs = System.currentTimeMillis(),
                            osHint = peerOs.ifBlank { devices[idx].osHint },
                        ))
                    } else if (peerId.length >= 32 && peerName != "桌面工作台") {
                        saveDevice(
                            idx,
                            SavedDevice(
                                id = peerId,
                                name = peerName.ifBlank { shortDeviceId(peerId) },
                                relayUrl = prefs.defaultRelayUrl,
                                relayToken = prefs.defaultRelayToken,
                                osHint = peerOs.ifBlank { "Desktop" },
                                lastConnectedAtMs = System.currentTimeMillis(),
                            )
                        )
                    }
                }
            }

            override fun onCaptureStart(width: UInt, height: UInt, targetFps: UShort, bitrateKbps: UInt) {
                Log.i(TAG, "MobileHost capture requested ${width}x${height}@${targetFps}fps")
                AetherHostProjectionService.requestKeyframe()
                scope.launch {
                    delay(350)
                    AetherHostProjectionService.requestKeyframe()
                    delay(900)
                    AetherHostProjectionService.requestKeyframe()
                }
            }

            override fun onCaptureStop() {
                Log.i(TAG, "MobileHost capture stopped")
            }

            override fun onRequestKeyframe() {
                AetherHostProjectionService.requestKeyframe()
            }

            override fun onPointerEvent(
                kind: String,
                normX: Float,
                normY: Float,
                button: String,
                pressed: Boolean,
                deltaY: Float,
            ) {
                if (gen != hostSessionGen) return
                AetherAccessibilityService.instance?.handlePointerEvent(kind, normX, normY, button, pressed, deltaY)
            }

            override fun onKeyEvent(hidUsage: UShort, pressed: Boolean) {
                if (gen != hostSessionGen) return
                AetherAccessibilityService.instance?.handleKeyEvent(hidUsage.toInt(), pressed)
            }
        }

        scope.launch {
            try {
                val sess = withContext(Dispatchers.IO) {
                    core.startHost(
                        screenWidth = w,
                        screenHeight = h,
                        relayUrl = prefs.defaultRelayUrl,
                        relayToken = prefs.defaultRelayToken,
                        allowedPeerIds = peers,
                        callback = cb,
                    )
                }
                if (gen != hostSessionGen) {
                    sess.stop()
                    sess.close()
                    return@launch
                }
                hostSession = sess
                AetherHostProjectionService.frameSink = { codec, isKey, ptsUs, bytes ->
                    sess.pushEncodedVideoFrame(codec, isKey, ptsUs.toULong(), bytes)
                }
                if (!silent) showToast("已开启本机被控服务", ToastTone.SUCCESS)
            } catch (e: Exception) {
                if (!silent) showToast("启动被控失败：${e.message}", ToastTone.ERROR)
            }
        }
    }

    fun stopMobileHost(silent: Boolean = false, stopProjection: Boolean = true) {
        hostSessionGen++
        AetherHostProjectionService.frameSink = null
        hostSession?.stop()
        hostSession = null
        hostScreen = null
        if (stopProjection) {
            AetherHostProjectionService.onProjectionChanged = null
            val stopIntent = Intent(context, AetherHostProjectionService::class.java).apply {
                action = AetherHostProjectionService.ACTION_STOP
            }
            context.startService(stopIntent)
        }
        hostUiState = MobileHostUiState(
            running = false,
            statusMessage = "未启动",
            projectionActive = if (stopProjection) false else AetherHostProjectionService.isProjectionReady,
            accessibilityActive = AetherAccessibilityService.isEnabled(),
        )
        if (!silent) showToast("已停止本机被控", ToastTone.INFO)
    }

    fun dispose() {
        stopMobileHost(silent = true)
        disconnectRemoteDesktop(silent = true)
        disconnectTunnel(silent = true)
        videoDecoder.release()
    }
}
