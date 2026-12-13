package com.aetherdesk.sdk

import android.content.Context
import android.view.Surface
import com.aetherdesk.ffi.AetherMobileCore
import com.aetherdesk.ffi.MobilePairInvite
import com.aetherdesk.ffi.MobileProbeResult
import com.aetherdesk.ffi.parsePairUri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Multi-window AetherDesk client facade designed for spatial/XR environments (such as Pico Space
 * Pro) as well as multi-display Android clients.
 *
 * Holds a single shared [AetherMobileCore] identity/runtime and routes independent remote streams
 * to named window slots (`slotId`, e.g., a PICO `WindowContainer` ID).
 */
class AetherMultiWindowClient(
    dataDir: File,
    deviceName: String,
) : AutoCloseable {
    constructor(context: Context, deviceName: String) : this(
        dataDir = File(context.filesDir, "aether_core").apply { mkdirs() },
        deviceName = deviceName,
    )

    val core: AetherMobileCore = AetherMobileCore(dataDir.apply { mkdirs() }.absolutePath, deviceName)
    val localEndpointId: String = core.localEndpointId()
    val shortLocalId: String = core.shortLocalId()

    private val lock = Any()
    private var closed = false
    private val slotMap = LinkedHashMap<String, AetherStreamSlot>()

    private val _slotIds = MutableStateFlow<List<String>>(emptyList())
    val slotIds: StateFlow<List<String>> = _slotIds.asStateFlow()

    fun setDeviceName(name: String) {
        core.setDeviceName(name)
    }

    fun protocolVersion(): UShort = com.aetherdesk.ffi.protocolVersion()

    fun sdkVersion(): String = com.aetherdesk.ffi.sdkVersion()

    fun parseInviteUri(uri: String): MobilePairInvite? = parsePairUri(uri.trim())

    suspend fun probeHost(
        hostId: String,
        directAddr: String = "",
        relayUrl: String = "",
        relayToken: String = "",
    ): MobileProbeResult = withContext(Dispatchers.IO) {
        val (urls, tokens) = AetherConnectTarget(hostId, directAddr, relayUrl, relayToken).relaySpecs()
        core.probeHost(
            hostId = hostId.trim(),
            directAddr = directAddr.trim(),
            relayUrl = urls,
            relayToken = tokens,
        )
    }

    /** Retrieve an existing [AetherStreamSlot] or create one for [slotId]. */
    fun getOrCreateSlot(slotId: String): AetherStreamSlot {
        val key = slotId.trim()
        require(key.isNotEmpty()) { "slotId must not be blank" }
        synchronized(lock) {
            check(!closed) { "Client is closed" }
            val existing = slotMap[key]
            if (existing != null) return existing
            val created = AetherStreamSlot(slotId = key, core = core)
            slotMap[key] = created
            _slotIds.value = slotMap.keys.toList()
            return created
        }
    }

    fun findSlot(slotId: String): AetherStreamSlot? = synchronized(lock) {
        slotMap[slotId.trim()]
    }

    /** Convenience helper: get/create [slotId], optionally attach [surface], and connect to [target]. */
    fun connectSlot(
        slotId: String,
        target: AetherConnectTarget,
        surface: Surface? = null,
    ): AetherStreamSlot {
        val slot = getOrCreateSlot(slotId)
        if (surface != null) {
            slot.attachSurface(surface)
        }
        slot.connect(target)
        return slot
    }

    /**
     * Move a live stream from [fromSlotId] onto [targetSurface] by hot-swapping its decoder surface.
     * Returns `true` if [fromSlotId] existed.
     */
    fun rerouteSlotSurface(fromSlotId: String, targetSurface: Surface): Boolean {
        val slot = findSlot(fromSlotId) ?: return false
        slot.attachSurface(targetSurface)
        return true
    }

    fun disconnectSlot(slotId: String) {
        findSlot(slotId)?.disconnect()
    }

    fun closeSlot(slotId: String) {
        val removed = synchronized(lock) {
            slotMap.remove(slotId.trim())?.also {
                _slotIds.value = slotMap.keys.toList()
            }
        }
        removed?.release()
    }

    fun closeAll() {
        val all = synchronized(lock) {
            val copy = slotMap.values.toList()
            slotMap.clear()
            _slotIds.value = emptyList()
            copy
        }
        all.forEach { it.release() }
    }

    /** Release all slots and shut down the underlying native [AetherMobileCore] Tokio runtime. */
    override fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
        }
        try {
            closeAll()
        } finally {
            core.close()
        }
    }
}
