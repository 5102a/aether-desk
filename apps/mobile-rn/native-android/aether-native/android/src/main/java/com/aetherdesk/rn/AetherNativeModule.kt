package com.aetherdesk.rn

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.AtomicFile
import android.util.Log
import androidx.core.content.FileProvider
import com.aetherdesk.ffi.MobileHostCallback
import com.aetherdesk.ffi.MobileHostSession
import com.aetherdesk.ffi.parsePairUri as rustParsePairUri
import com.aetherdesk.sdk.AetherConnectTarget
import com.aetherdesk.sdk.AetherConnectionState
import com.aetherdesk.sdk.AetherStreamState
import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.WritableMap
import com.facebook.react.modules.core.DeviceEventManagerModule
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.lang.reflect.InvocationTargetException
import java.lang.reflect.Proxy
import java.net.HttpURLConnection
import java.net.URL
import java.nio.charset.StandardCharsets
import java.security.MessageDigest

/**
 * React Native NativeModule bridging `apps/mobile-rn` directly to Rust `aether-mobile-ffi`
 * via `:aether-client-sdk` (`AetherMultiWindowClient`, `AetherStreamSlot`, `AetherAgentHubClient`).
 */
class AetherNativeModule(
    private val reactCtx: ReactApplicationContext,
) : ReactContextBaseJavaModule(reactCtx) {

    companion object {
        const val NAME = "AetherNative"
        private const val TAG = "AetherNativeModule"
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val configFile = AtomicFile(File(reactCtx.filesDir, "aether_mobile_rn_config.json"))
    private val hostLock = Any()
    private var hostSession: MobileHostSession? = null
    private var slotObserverJob: Job? = null
    private var pendingConnect: CompletableDeferred<Result<WritableMap>>? = null

    override fun getName(): String = NAME

    override fun initialize() {
        super.initialize()
        startSlotObserver()
    }

    override fun invalidate() {
        super.invalidate()
        slotObserverJob?.cancel()
        synchronized(hostLock) {
            try {
                hostSession?.stop()
                hostSession?.close()
            } catch (_: Exception) {
            }
            hostSession = null
        }
        scope.cancel()
    }

    private fun emitEvent(eventName: String, payload: Any?) {
        if (!reactCtx.hasActiveReactInstance()) return
        try {
            reactCtx
                .getJSModule(DeviceEventManagerModule.RCTDeviceEventEmitter::class.java)
                .emit(eventName, payload)
        } catch (e: Exception) {
            Log.w(TAG, "Failed to emit $eventName: ${e.message}")
        }
    }

    private fun mapCodecToContract(raw: String): String = when (raw.lowercase()) {
        "av1" -> "Av1"
        "hevc", "h265" -> "Hevc"
        else -> "H264"
    }

    private fun mapPathModeToContract(raw: String): String = when {
        raw.contains("relay", ignoreCase = true) -> "RelayFallback"
        else -> "DirectP2p"
    }

    private fun mapDeliveryModeToContract(raw: String): String = when {
        raw.contains("relay", ignoreCase = true) -> "RelayCancellableStream"
        else -> "P2pDatagramFec"
    }

    private fun buildViewerInfoMap(st: AetherStreamState): WritableMap {
        val displaysArr = Arguments.createArray()
        for (d in st.displays) {
            val dm = Arguments.createMap()
            dm.putInt("id", d.displayId.toInt())
            dm.putString("name", d.name.ifBlank { "屏 ${d.displayId.toInt() + 1}" })
            dm.putInt("width", d.width.toInt().coerceAtLeast(320))
            dm.putInt("height", d.height.toInt().coerceAtLeast(240))
            dm.putBoolean("is_primary", d.isPrimary)
            displaysArr.pushMap(dm)
        }
        if (displaysArr.size() == 0) {
            val fallback = Arguments.createMap()
            fallback.putInt("id", st.activeDisplayId.toInt())
            fallback.putString("name", "屏 1 · 主屏幕")
            fallback.putInt("width", st.displayWidth.coerceAtLeast(320))
            fallback.putInt("height", st.displayHeight.coerceAtLeast(240))
            fallback.putBoolean("is_primary", true)
            displaysArr.pushMap(fallback)
        }
        val map = Arguments.createMap()
        map.putString("host_name", st.hostName.ifBlank { st.hostId.take(8) })
        map.putString("host_id", st.hostId)
        map.putString("codec", mapCodecToContract(st.codec))
        map.putString("bit_depth", "Bit8")
        map.putString("chroma", "Yuv420")
        map.putBoolean("still_rgb_enabled", false)
        map.putInt("display_width", st.displayWidth.coerceAtLeast(320))
        map.putInt("display_height", st.displayHeight.coerceAtLeast(240))
        map.putArray("displays", displaysArr)
        return map
    }

    private fun startSlotObserver() {
        slotObserverJob?.cancel()
        val slot = AetherRuntimeHolder.getMainSlot(reactCtx)
        slotObserverJob = scope.launch {
            var lastConnState = AetherConnectionState.IDLE
            var lastTelemetryHash = 0
            slot.state.collectLatest { st ->
                if (st.connectionState == AetherConnectionState.CONNECTED &&
                    lastConnState != AetherConnectionState.CONNECTED
                ) {
                    val info = buildViewerInfoMap(st)
                    pendingConnect?.complete(Result.success(info))
                    pendingConnect = null
                    emitEvent("aether://viewer-connected", buildViewerInfoMap(st))
                } else if (
                    (st.connectionState == AetherConnectionState.ERROR ||
                        st.connectionState == AetherConnectionState.DISCONNECTED) &&
                    lastConnState != st.connectionState
                ) {
                    val reason = st.lastError ?: "远控连接已断开"
                    pendingConnect?.complete(Result.failure(IllegalStateException(reason)))
                    pendingConnect = null
                    if (lastConnState == AetherConnectionState.CONNECTED ||
                        lastConnState == AetherConnectionState.CONNECTING
                    ) {
                        emitEvent("aether://viewer-disconnected", reason)
                    }
                }
                lastConnState = st.connectionState

                val tel = st.telemetry
                if (tel != null && st.connectionState == AetherConnectionState.CONNECTED) {
                    val h = tel.hashCode()
                    if (h != lastTelemetryHash) {
                        lastTelemetryHash = h
                        val tm = Arguments.createMap()
                        tm.putString("path_mode", mapPathModeToContract(tel.pathMode))
                        tm.putString("delivery_mode", mapDeliveryModeToContract(tel.deliveryMode))
                        tm.putDouble("rtt_ms", tel.rttMs.toDouble().coerceAtLeast(0.0))
                        tm.putDouble("fps", tel.fps.toDouble().coerceAtLeast(0.0))
                        tm.putDouble("bitrate_kbps", tel.bitrateKbps.toDouble().coerceAtLeast(0.0))
                        tm.putDouble("decode_ms", 2.0)
                        tm.putDouble("packet_loss_pct", tel.packetLossPct.toDouble().coerceIn(0.0, 100.0))
                        tm.putInt("fec_recoveries", tel.fecRecoveries.toInt().coerceAtLeast(0))
                        tm.putInt("still_frames", 0)
                        emitEvent("aether://viewer-telemetry", tm)
                    }
                }
            }
        }
    }

    @ReactMethod
    fun addListener(eventName: String) {
        // Required for React Native NativeEventEmitter compatibility.
    }

    @ReactMethod
    fun removeListeners(count: Int) {
        // Required for React Native NativeEventEmitter compatibility.
    }

    @ReactMethod
    fun getLocalIdentity(promise: Promise) {
        scope.launch {
            try {
                val client = AetherRuntimeHolder.getClient(reactCtx)
                val map = Arguments.createMap()
                map.putString("endpoint_id", client.localEndpointId)
                map.putString("short_id", client.shortLocalId)
                map.putString("device_name", Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android Aether")
                map.putString("sdk_version", client.sdkVersion())
                map.putInt("protocol_version", client.protocolVersion().toInt())
                promise.resolve(map)
            } catch (e: Exception) {
                promise.reject("IDENTITY_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun loadConfigJson(promise: Promise) {
        scope.launch {
            try {
                val raw = if (configFile.baseFile.exists()) {
                    String(configFile.readFully(), StandardCharsets.UTF_8)
                } else {
                    ""
                }
                promise.resolve(raw)
            } catch (e: Exception) {
                promise.reject("CONFIG_LOAD_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun saveConfigJson(jsonText: String, promise: Promise) {
        scope.launch {
            try {
                val out = configFile.startWrite()
                try {
                    out.write(jsonText.toByteArray(StandardCharsets.UTF_8))
                    configFile.finishWrite(out)
                } catch (ioe: Exception) {
                    configFile.failWrite(out)
                    throw ioe
                }
                promise.resolve(true)
            } catch (e: Exception) {
                promise.reject("CONFIG_SAVE_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun parsePairUri(uri: String, promise: Promise) {
        try {
            val parsed = rustParsePairUri(uri.trim())
            if (parsed == null) {
                promise.resolve(null)
                return
            }
            val map = Arguments.createMap()
            map.putString("endpoint_id", parsed.endpointId)
            map.putString("label", parsed.deviceName)
            map.putString("direct_addr", parsed.directAddr)
            map.putString("relay_url", parsed.relayUrl)
            map.putString("mac_address", parsed.macAddress)
            promise.resolve(map)
        } catch (e: Exception) {
            promise.reject("PAIR_URI_ERROR", e.message, e)
        }
    }

    @ReactMethod
    fun probeHost(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        promise: Promise,
    ) {
        scope.launch {
            try {
                val client = AetherRuntimeHolder.getClient(reactCtx)
                val res = client.probeHost(
                    hostId = hostId,
                    directAddr = directAddr,
                    relayUrl = relayUrl,
                    relayToken = relayToken,
                )
                val map = Arguments.createMap()
                map.putString("id", hostId.trim())
                map.putBoolean("online", res.online)
                map.putString("device_name", res.deviceName)
                map.putString("os", res.os)
                if (res.online && res.rttMs >= 0f) {
                    map.putDouble("rtt_ms", res.rttMs.toDouble())
                } else {
                    map.putNull("rtt_ms")
                }
                map.putString("path_mode", mapPathModeToContract(res.pathMode))
                map.putBoolean("privacy_active", res.privacyActive)
                emitEvent("aether://host-probe", map.copy())
                promise.resolve(map)
            } catch (e: Exception) {
                promise.reject("PROBE_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun startHost(
        relayUrl: String,
        relayToken: String,
        allowedPeerIds: ReadableArray,
        promise: Promise,
    ) {
        scope.launch {
            try {
                val peers = mutableListOf<String>()
                for (i in 0 until allowedPeerIds.size()) {
                    val v = allowedPeerIds.getString(i)?.trim()
                    if (!v.isNullOrEmpty()) peers.add(v)
                }
                val dm = reactCtx.resources.displayMetrics
                val w = dm.widthPixels.coerceAtLeast(720).toUInt()
                val h = dm.heightPixels.coerceAtLeast(1280).toUInt()
                val client = AetherRuntimeHolder.getClient(reactCtx)

                val cb = object : MobileHostCallback {
                    override fun onStatusChanged(
                        running: Boolean,
                        relayOnline: Boolean,
                        peerName: String?,
                        message: String,
                    ) {
                        val m = Arguments.createMap()
                        if (!running) {
                            m.putString("state", "stopped")
                        } else {
                            m.putString("state", "listening")
                            m.putBoolean("relay_online", relayOnline)
                            m.putArray("direct_addrs", Arguments.createArray())
                        }
                        emitEvent("aether://host-status", m)
                    }

                    override fun onPeerConnected(peerId: String, peerName: String, peerOs: String) {
                        val m = Arguments.createMap()
                        m.putString("state", "connected")
                        m.putString("peer_id", peerId)
                        m.putString("client_name", peerName)
                        m.putString("client_os", peerOs)
                        m.putString("path_mode", "DirectP2p")
                        m.putString("delivery_mode", "P2pDatagramFec")
                        emitEvent("aether://host-status", m)
                    }

                    override fun onCaptureStart(
                        width: UInt,
                        height: UInt,
                        targetFps: UShort,
                        bitrateKbps: UInt,
                    ) {
                    }

                    override fun onCaptureStop() {}
                    override fun onRequestKeyframe() {}
                    override fun onPointerEvent(
                        kind: String,
                        normX: Float,
                        normY: Float,
                        button: String,
                        pressed: Boolean,
                        deltaY: Float,
                    ) {
                    }

                    override fun onKeyEvent(hidUsage: UShort, pressed: Boolean) {}
                }

                val session = client.core.startHost(
                    screenWidth = w,
                    screenHeight = h,
                    relayUrl = relayUrl.trim(),
                    relayToken = relayToken.trim(),
                    allowedPeerIds = peers,
                    callback = cb,
                )
                synchronized(hostLock) {
                    hostSession?.stop()
                    hostSession?.close()
                    hostSession = session
                }
                val result = Arguments.createMap()
                result.putString("state", "listening")
                result.putBoolean("relay_online", relayUrl.isNotBlank())
                result.putArray("direct_addrs", Arguments.createArray())
                promise.resolve(result)
            } catch (e: Exception) {
                promise.reject("HOST_START_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun stopHost(promise: Promise) {
        scope.launch {
            synchronized(hostLock) {
                try {
                    hostSession?.stop()
                    hostSession?.close()
                } catch (_: Exception) {
                }
                hostSession = null
            }
            val result = Arguments.createMap()
            result.putString("state", "stopped")
            emitEvent("aether://host-status", result.copy())
            promise.resolve(result)
        }
    }

    @ReactMethod
    fun connectViewer(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        qualityPreset: String,
        targetFps: Int,
        viewOnly: Boolean,
        privacyScreen: Boolean,
        promise: Promise,
    ) {
        scope.launch {
            try {
                val slot = AetherRuntimeHolder.getMainSlot(reactCtx)
                val deferred = CompletableDeferred<Result<WritableMap>>()
                pendingConnect?.cancel()
                pendingConnect = deferred

                val mappedQuality = when (qualityPreset) {
                    "CodingSharp", "coding_sharp", "sharp" -> "coding_sharp"
                    "BandwidthSaver", "bandwidth_saver", "saver" -> "bandwidth_saver"
                    else -> "smooth"
                }
                val target = AetherConnectTarget(
                    hostId = hostId.trim(),
                    directAddr = directAddr.trim(),
                    relayUrl = relayUrl.trim(),
                    relayToken = relayToken.trim(),
                    qualityPreset = mappedQuality,
                    targetFps = targetFps.coerceIn(15, 120),
                    viewOnly = viewOnly,
                    privacyScreenOverride = if (privacyScreen) true else null,
                )
                slot.connect(target)

                val outcome = withTimeoutOrNull(15_000L) { deferred.await() }
                if (outcome == null) {
                    pendingConnect = null
                    slot.disconnect()
                    promise.reject("VIEWER_TIMEOUT", "连接超时（15s），请确认目标设备在线且已授权本机公钥")
                    return@launch
                }
                outcome.fold(
                    onSuccess = { infoMap -> promise.resolve(infoMap) },
                    onFailure = { err -> promise.reject("VIEWER_CONNECT_ERROR", err.message, err) },
                )
            } catch (e: Exception) {
                pendingConnect = null
                promise.reject("VIEWER_CONNECT_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun disconnectViewer(promise: Promise) {
        scope.launch {
            pendingConnect?.cancel()
            pendingConnect = null
            AetherRuntimeHolder.getMainSlot(reactCtx).disconnect()
            promise.resolve(true)
        }
    }

    @ReactMethod
    fun selectDisplay(displayId: Int, promise: Promise) {
        AetherRuntimeHolder.getMainSlot(reactCtx).selectDisplay(displayId.coerceAtLeast(0).toUInt())
        promise.resolve(true)
    }

    @ReactMethod
    fun updateQuality(qualityPreset: String, targetFps: Int, promise: Promise) {
        val mapped = when (qualityPreset) {
            "CodingSharp", "coding_sharp", "sharp" -> "coding_sharp"
            "BandwidthSaver", "bandwidth_saver", "saver" -> "bandwidth_saver"
            else -> "smooth"
        }
        AetherRuntimeHolder.getMainSlot(reactCtx).updateQuality(mapped, targetFps)
        promise.resolve(true)
    }

    @ReactMethod
    fun setViewOnly(viewOnly: Boolean, promise: Promise) {
        AetherRuntimeHolder.getMainSlot(reactCtx).setViewOnly(viewOnly)
        promise.resolve(true)
    }

    @ReactMethod
    fun setPrivacyScreen(enabled: Boolean, promise: Promise) {
        AetherRuntimeHolder.getMainSlot(reactCtx).setPrivacyScreen(enabled)
        promise.resolve(true)
    }

    @ReactMethod
    fun sendPowerAction(action: String, promise: Promise) {
        AetherRuntimeHolder.getMainSlot(reactCtx).sendPowerAction(action)
        promise.resolve(true)
    }

    @ReactMethod
    fun sendVirtualShortcut(name: String, promise: Promise) {
        AetherRuntimeHolder.getMainSlot(reactCtx).sendVirtualShortcut(name)
        promise.resolve(true)
    }

    @ReactMethod
    fun sendText(text: String, promise: Promise) {
        promise.resolve(AetherRuntimeHolder.getMainSlot(reactCtx).sendText(text))
    }

    @ReactMethod
    fun discoverRemoteAgents(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        promise: Promise,
    ) {
        scope.launch {
            try {
                val core = AetherRuntimeHolder.getClient(reactCtx).core
                val method = core.javaClass.methods.firstOrNull {
                    it.name == "queryRemoteAgentCatalog" && it.parameterTypes.size == 5
                }
                if (method == null) {
                    val map = Arguments.createMap()
                    map.putBoolean("ok", false)
                    map.putBoolean("hub_enabled", false)
                    map.putString("endpoint_id", hostId.trim())
                    map.putString("device_name", "")
                    map.putString("os", "")
                    map.putArray("agents", Arguments.createArray())
                    map.putString("error", "当前移动端 SDK 未包含 Agent Hub FFI")
                    promise.resolve(map)
                    return@launch
                }
                val catalog = method.invoke(
                    core,
                    hostId.trim(),
                    directAddr.trim(),
                    relayUrl.trim(),
                    relayToken.trim(),
                    null,
                )
                val catCls = catalog.javaClass
                val ok = (catCls.getMethod("getOk").invoke(catalog) as? Boolean) ?: false
                val hubEnabled = (catCls.getMethod("getHubEnabled").invoke(catalog) as? Boolean) ?: false
                val endpointId = (catCls.getMethod("getEndpointId").invoke(catalog) as? String).orEmpty()
                val deviceName = (catCls.getMethod("getDeviceName").invoke(catalog) as? String).orEmpty()
                val os = (catCls.getMethod("getOs").invoke(catalog) as? String).orEmpty()
                val error = catCls.getMethod("getError").invoke(catalog) as? String
                val rawAgents = (catCls.getMethod("getAgents").invoke(catalog) as? List<*>) ?: emptyList<Any>()

                val agentsArr = Arguments.createArray()
                for (ag in rawAgents) {
                    if (ag == null) continue
                    val agCls = ag.javaClass
                    val am = Arguments.createMap()
                    am.putString("id", (agCls.getMethod("getId").invoke(ag) as? String).orEmpty())
                    am.putString("name", (agCls.getMethod("getName").invoke(ag) as? String).orEmpty())
                    am.putString("description", (agCls.getMethod("getDescription").invoke(ag) as? String).orEmpty())
                    val skillsArr = Arguments.createArray()
                    val rawSkills = (agCls.getMethod("getSkills").invoke(ag) as? List<*>) ?: emptyList<Any>()
                    for (sk in rawSkills) {
                        if (sk is String) skillsArr.pushString(sk)
                    }
                    am.putArray("skills", skillsArr)
                    am.putBoolean("streaming", (agCls.getMethod("getStreaming").invoke(ag) as? Boolean) ?: true)
                    am.putString("host_endpoint_id", endpointId.ifBlank { hostId.trim() })
                    am.putString("host_device_name", deviceName)
                    agentsArr.pushMap(am)
                }
                val map = Arguments.createMap()
                map.putBoolean("ok", ok)
                map.putBoolean("hub_enabled", hubEnabled)
                map.putString("endpoint_id", endpointId.ifBlank { hostId.trim() })
                map.putString("device_name", deviceName)
                map.putString("os", os)
                map.putArray("agents", agentsArr)
                if (error != null) map.putString("error", error)
                promise.resolve(map)
            } catch (e: InvocationTargetException) {
                val root = e.targetException ?: e
                promise.reject("AGENT_DISCOVER_ERROR", root.message ?: "Agent 发现失败", root)
            } catch (e: Exception) {
                promise.reject("AGENT_DISCOVER_ERROR", e.message, e)
            }
        }
    }

    @ReactMethod
    fun dispatchRemoteAgentTask(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        agentId: String,
        prompt: String,
        taskId: String,
        promise: Promise,
    ) {
        scope.launch {
            try {
                val core = AetherRuntimeHolder.getClient(reactCtx).core
                val method = core.javaClass.methods.firstOrNull {
                    it.name == "callRemoteAgentRpcStream" && it.parameterTypes.size == 8
                }
                if (method == null) {
                    promise.reject("AGENT_UNSUPPORTED", "当前移动端 SDK 未包含 Agent Hub 流式调用 FFI")
                    return@launch
                }
                val rpc = JSONObject().apply {
                    put("jsonrpc", "2.0")
                    put("id", taskId)
                    put("method", "message/stream")
                    put(
                        "params",
                        JSONObject().apply {
                            put(
                                "message",
                                JSONObject().apply {
                                    put("role", "user")
                                    put(
                                        "parts",
                                        JSONArray().put(
                                            JSONObject().apply {
                                                put("kind", "text")
                                                put("text", prompt)
                                            },
                                        ),
                                    )
                                },
                            )
                        },
                    )
                }.toString()

                val collected = StringBuilder()
                var streamError: String? = null
                val cbInterface = method.parameterTypes[7]
                val cbProxy = Proxy.newProxyInstance(
                    cbInterface.classLoader,
                    arrayOf(cbInterface),
                ) { _, m, args ->
                    when (m.name) {
                        "onEvent" -> {
                            val dataJson = args?.firstOrNull() as? String
                            if (dataJson != null) {
                                val text = extractA2aText(dataJson)
                                if (!text.isNullOrEmpty()) {
                                    collected.append(text)
                                    val ev = Arguments.createMap()
                                    ev.putString("task_id", taskId)
                                    ev.putString("delta", text)
                                    emitEvent("aether://agent-delta", ev)
                                }
                            }
                        }
                        "onError" -> {
                            streamError = (args?.firstOrNull() as? String) ?: "Agent 流式调用失败"
                        }
                    }
                    Unit
                }

                method.invoke(
                    core,
                    hostId.trim(),
                    directAddr.trim(),
                    relayUrl.trim(),
                    relayToken.trim(),
                    agentId.trim(),
                    rpc,
                    "aether-mobile-rn",
                    cbProxy,
                )

                if (streamError != null) {
                    promise.reject("AGENT_STREAM_ERROR", streamError)
                    return@launch
                }
                val res = Arguments.createMap()
                res.putString("task_id", taskId)
                res.putString("output", collected.toString())
                promise.resolve(res)
            } catch (e: InvocationTargetException) {
                val root = e.targetException ?: e
                promise.reject("AGENT_DISPATCH_ERROR", root.message ?: "Agent 派发失败", root)
            } catch (e: Exception) {
                promise.reject("AGENT_DISPATCH_ERROR", e.message, e)
            }
        }
    }

    private fun extractA2aText(rawJson: String): String? {
        return try {
            val root = JSONObject(rawJson)
            val errObj = root.optJSONObject("error")
            if (errObj != null) {
                return "Error: ${errObj.optString("message", "unknown error")}"
            }
            val parts = root.optJSONObject("result")
                ?.optJSONObject("status")
                ?.optJSONObject("message")
                ?.optJSONArray("parts") ?: return null
            val sb = StringBuilder()
            for (i in 0 until parts.length()) {
                val t = parts.optJSONObject(i)?.optString("text")
                if (!t.isNullOrEmpty()) sb.append(t)
            }
            sb.toString().ifEmpty { null }
        } catch (_: Exception) {
            null
        }
    }

    // -------------------------------------------------------------------------
    // 6. Native In-App Update Metadata, SHA-256 Verified APK Download & Install
    // -------------------------------------------------------------------------

    @ReactMethod
    fun getAppVersion(promise: Promise) {
        try {
            val pkgInfo = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                reactCtx.packageManager.getPackageInfo(
                    reactCtx.packageName,
                    android.content.pm.PackageManager.PackageInfoFlags.of(0),
                )
            } else {
                @Suppress("DEPRECATION")
                reactCtx.packageManager.getPackageInfo(reactCtx.packageName, 0)
            }
            val versionCode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                pkgInfo.longVersionCode
            } else {
                @Suppress("DEPRECATION")
                pkgInfo.versionCode.toLong()
            }
            val map = Arguments.createMap()
            map.putString("version_name", pkgInfo.versionName ?: "0.0.0")
            map.putDouble("version_code", versionCode.toDouble())
            map.putString("package_name", reactCtx.packageName)
            promise.resolve(map)
        } catch (e: Exception) {
            promise.reject("APP_VERSION_ERROR", e.message, e)
        }
    }

    @ReactMethod
    fun canRequestPackageInstalls(promise: Promise) {
        val allowed = Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
            reactCtx.packageManager.canRequestPackageInstalls()
        promise.resolve(allowed)
    }

    @ReactMethod
    fun downloadAndInstallApk(url: String, expectedSha256: String, fileName: String, promise: Promise) {
        val expectedNorm = expectedSha256.trim().lowercase()
        if (!Regex("^[0-9a-f]{64}$").matches(expectedNorm)) {
            promise.reject("UPDATE_INVALID_SHA256", "更新包 SHA-256 摘要无效，已拒绝下载")
            return
        }
        val safeName = fileName.substringAfterLast('/').substringAfterLast('\\')
            .replace(Regex("[^a-zA-Z0-9._-]"), "_")
            .let { if (it.endsWith(".apk", ignoreCase = true)) it else "$it.apk" }

        scope.launch {
            try {
                val updatesDir = File(reactCtx.cacheDir, "updates").apply { mkdirs() }
                val targetFile = File(updatesDir, safeName)

                val cachedValid = targetFile.isFile && targetFile.length() > 0 &&
                    computeFileSha256(targetFile) == expectedNorm

                if (!cachedValid) {
                    emitUpdateProgress("downloading", 0L, null, "正在连接发布服务器下载 APK…")
                    val partFile = File(updatesDir, "$safeName.part")
                    if (partFile.exists()) partFile.delete()

                    val conn = openFollowingRedirects(url)
                    try {
                        val code = conn.responseCode
                        if (code !in 200..299) {
                            throw IllegalStateException("更新包下载失败（HTTP $code）")
                        }
                        val totalBytes = conn.contentLengthLong.takeIf { it > 0L }
                        val digest = MessageDigest.getInstance("SHA-256")
                        var downloaded = 0L
                        var lastPct = -1
                        var lastBytes = 0L

                        conn.inputStream.use { input ->
                            FileOutputStream(partFile).use { output ->
                                val buf = ByteArray(64 * 1024)
                                while (true) {
                                    val read = input.read(buf)
                                    if (read <= 0) break
                                    output.write(buf, 0, read)
                                    digest.update(buf, 0, read)
                                    downloaded += read
                                    val pct = totalBytes?.let { ((downloaded * 100L) / it).toInt().coerceIn(0, 100) }
                                    if ((pct != null && pct != lastPct) || downloaded - lastBytes >= 512 * 1024L) {
                                        lastPct = pct ?: lastPct
                                        lastBytes = downloaded
                                        val msg = if (pct != null && totalBytes != null) {
                                            "正在下载更新包 %.1f MB / %.1f MB (%d%%)".format(
                                                downloaded / (1024.0 * 1024.0),
                                                totalBytes / (1024.0 * 1024.0),
                                                pct,
                                            )
                                        } else {
                                            "正在下载更新包 %.1f MB…".format(downloaded / (1024.0 * 1024.0))
                                        }
                                        emitUpdateProgress("downloading", downloaded, totalBytes, msg)
                                    }
                                }
                                output.flush()
                            }
                        }

                        emitUpdateProgress("verifying", downloaded, totalBytes, "正在校验 APK SHA-256 完整性…")
                        val actualSha = digest.digest().joinToString("") { "%02x".format(it) }
                        if (actualSha != expectedNorm) {
                            partFile.delete()
                            emitUpdateProgress("error", 0L, null, "SHA-256 校验不匹配，已删除损坏文件")
                            promise.reject(
                                "UPDATE_SHA256_MISMATCH",
                                "APK SHA-256 校验失败：期望 $expectedNorm，实际 $actualSha",
                            )
                            return@launch
                        }

                        if (targetFile.exists()) targetFile.delete()
                        if (!partFile.renameTo(targetFile)) {
                            partFile.copyTo(targetFile, overwrite = true)
                            partFile.delete()
                        }
                    } finally {
                        conn.disconnect()
                    }
                } else {
                    emitUpdateProgress("verifying", targetFile.length(), targetFile.length(), "已复用通过 SHA-256 校验的本地安装包")
                }

                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                    !reactCtx.packageManager.canRequestPackageInstalls()
                ) {
                    val settingsIntent = Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:${reactCtx.packageName}"),
                    ).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    reactCtx.startActivity(settingsIntent)
                    val msg = "请在系统设置中开启「允许来自此来源的应用」，返回后点击「继续安装」即可免重下直接升级"
                    emitUpdateProgress("permission_required", targetFile.length(), targetFile.length(), msg)
                    val res = Arguments.createMap()
                    res.putString("status", "permission_required")
                    res.putString("message", msg)
                    promise.resolve(res)
                    return@launch
                }

                val authority = "${reactCtx.packageName}.update_fileprovider"
                val contentUri = FileProvider.getUriForFile(reactCtx, authority, targetFile)
                val installIntent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(contentUri, "application/vnd.android.package-archive")
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                reactCtx.startActivity(installIntent)
                val msg = "已完成 SHA-256 校验并调起系统安装器原地升级"
                emitUpdateProgress("installing", targetFile.length(), targetFile.length(), msg)
                val res = Arguments.createMap()
                res.putString("status", "installer_launched")
                res.putString("message", msg)
                promise.resolve(res)
            } catch (e: Exception) {
                emitUpdateProgress("error", 0L, null, "应用内升级失败：${e.message ?: "未知错误"}")
                promise.reject("UPDATE_INSTALL_ERROR", e.message, e)
            }
        }
    }

    private fun openFollowingRedirects(startUrl: String): HttpURLConnection {
        var current = startUrl
        repeat(6) {
            val conn = (URL(current).openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = 20_000
                readTimeout = 60_000
                setRequestProperty("User-Agent", "AetherDesk-Android")
            }
            val code = conn.responseCode
            if (code in 300..399) {
                val loc = conn.getHeaderField("Location")
                conn.disconnect()
                if (loc.isNullOrBlank()) throw IllegalStateException("重定向缺少 Location 头")
                current = URL(URL(current), loc).toString()
            } else {
                return conn
            }
        }
        throw IllegalStateException("更新包下载重定向次数过多")
    }

    private fun computeFileSha256(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        FileInputStream(file).use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val read = input.read(buf)
                if (read <= 0) break
                digest.update(buf, 0, read)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun emitUpdateProgress(stage: String, downloaded: Long, total: Long?, message: String) {
        val map = Arguments.createMap()
        map.putString("stage", stage)
        map.putDouble("downloaded_bytes", downloaded.toDouble())
        if (total != null && total > 0L) {
            map.putDouble("total_bytes", total.toDouble())
            map.putInt("percent", ((downloaded * 100L) / total).toInt().coerceIn(0, 100))
        } else {
            map.putNull("total_bytes")
            map.putNull("percent")
        }
        map.putString("message", message)
        emitEvent("aether://update-progress", map)
    }
}
