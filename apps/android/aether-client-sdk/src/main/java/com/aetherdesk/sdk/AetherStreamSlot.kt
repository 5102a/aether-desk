package com.aetherdesk.sdk

import android.view.Surface
import com.aetherdesk.ffi.AetherMobileCore
import com.aetherdesk.ffi.MobileDisplayInfo
import com.aetherdesk.ffi.MobileEncodedFrame
import com.aetherdesk.ffi.MobileTelemetry
import com.aetherdesk.ffi.MobileViewerCallback
import com.aetherdesk.ffi.MobileViewerConnectInfo
import com.aetherdesk.ffi.MobileViewerSession
import com.aetherdesk.ffi.mapTouchToRemotePoint
import com.aetherdesk.ffi.virtualShortcutHidSequence
import com.aetherdesk.video.HardwareVideoDecoder
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

internal interface SlotViewerSession {
    fun disconnect()
    fun sendPointerMove(displayId: UInt, x: Float, y: Float, dx: Short, dy: Short)
    fun sendMouseButton(displayId: UInt, x: Float, y: Float, button: String, pressed: Boolean)
    fun sendMouseWheel(displayId: UInt, x: Float, y: Float, deltaX: Float, deltaY: Float)
    fun sendKey(hidUsage: UShort, pressed: Boolean)
    fun sendShortcutSequence(hidUsages: List<UShort>)
    fun sendSystemShortcut(name: String)
    fun sendClipboardText(text: String)
    fun selectDisplay(displayId: UInt)
    fun updateQuality(qualityPreset: String, targetFps: UShort)
    fun setViewOnly(viewOnly: Boolean)
    fun setPrivacyScreen(enabled: Boolean)
    fun requestKeyframe(displayId: UInt)
    fun sendPowerAction(action: String)
}

internal interface SlotViewerCore {
    fun connectViewer(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        qualityPreset: String,
        targetFps: UShort,
        viewOnly: Boolean,
        callback: MobileViewerCallback,
    ): SlotViewerSession
}

internal interface SlotVideoSink {
    fun attachSurface(newSurface: Surface?, width: Int, height: Int, codecName: String)
    fun detachSurface()
    fun resetCodec()
    fun submitFrame(codecName: String, isKeyframe: Boolean, timestampUs: Long, annexB: ByteArray)
    fun release()
}

private class RealSlotViewerSession(private val inner: MobileViewerSession) : SlotViewerSession {
    override fun disconnect() {
        try {
            inner.disconnect()
        } finally {
            inner.close()
        }
    }
    override fun sendPointerMove(displayId: UInt, x: Float, y: Float, dx: Short, dy: Short) =
        inner.sendPointerMove(displayId, x, y, dx, dy)
    override fun sendMouseButton(displayId: UInt, x: Float, y: Float, button: String, pressed: Boolean) =
        inner.sendMouseButton(displayId, x, y, button, pressed)
    override fun sendMouseWheel(displayId: UInt, x: Float, y: Float, deltaX: Float, deltaY: Float) =
        inner.sendMouseWheel(displayId, x, y, deltaX, deltaY)
    override fun sendKey(hidUsage: UShort, pressed: Boolean) = inner.sendKey(hidUsage, pressed)
    override fun sendShortcutSequence(hidUsages: List<UShort>) = inner.sendShortcutSequence(hidUsages)
    override fun sendSystemShortcut(name: String) = inner.sendSystemShortcut(name)
    override fun sendClipboardText(text: String) = inner.sendClipboardText(text)
    override fun selectDisplay(displayId: UInt) = inner.selectDisplay(displayId)
    override fun updateQuality(qualityPreset: String, targetFps: UShort) =
        inner.updateQuality(qualityPreset, targetFps)
    override fun setViewOnly(viewOnly: Boolean) = inner.setViewOnly(viewOnly)
    override fun setPrivacyScreen(enabled: Boolean) = inner.setPrivacyScreen(enabled)
    override fun requestKeyframe(displayId: UInt) = inner.requestKeyframe(displayId)
    override fun sendPowerAction(action: String) = inner.sendPowerAction(action)
}

private class RealSlotViewerCore(private val core: AetherMobileCore) : SlotViewerCore {
    override fun connectViewer(
        hostId: String,
        directAddr: String,
        relayUrl: String,
        relayToken: String,
        qualityPreset: String,
        targetFps: UShort,
        viewOnly: Boolean,
        callback: MobileViewerCallback,
    ): SlotViewerSession = RealSlotViewerSession(
        core.connectViewer(
            hostId = hostId,
            directAddr = directAddr,
            relayUrl = relayUrl,
            relayToken = relayToken,
            qualityPreset = qualityPreset,
            targetFps = targetFps,
            viewOnly = viewOnly,
            callback = callback,
        ),
    )
}

private class HardwareVideoDecoderSink(private val inner: HardwareVideoDecoder) : SlotVideoSink {
    override fun attachSurface(newSurface: Surface?, width: Int, height: Int, codecName: String) =
        inner.attachSurface(newSurface, width, height, codecName)
    override fun detachSurface() = inner.detachSurface()
    override fun resetCodec() = inner.resetCodec()
    override fun submitFrame(codecName: String, isKeyframe: Boolean, timestampUs: Long, annexB: ByteArray) =
        inner.submitFrame(codecName, isKeyframe, timestampUs, annexB)
    override fun release() = inner.release()
}

/**
 * Independent remote-desktop viewer stream bound to one window/slot (for example a single
 * PICO OS 6 Planar `WindowContainer`).
 *
 * Each slot owns its own [HardwareVideoDecoder] (`MediaCodec -> Surface`) and [MobileViewerSession],
 * allowing multiple PC/Mac/mobile screens to stream concurrently into different spatial windows
 * and allowing live hot-swapping of output [Surface] targets without dropping the QUIC session.
 */
class AetherStreamSlot internal constructor(
    val slotId: String,
    private val core: SlotViewerCore,
    private val decoder: SlotVideoSink,
    dispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    constructor(slotId: String, core: AetherMobileCore) : this(
        slotId = slotId,
        core = RealSlotViewerCore(core),
        decoder = HardwareVideoDecoderSink(HardwareVideoDecoder()),
        dispatcher = Dispatchers.IO,
    )

    private val scope = CoroutineScope(SupervisorJob() + dispatcher)
    private val lock = Any()
    private var currentGen: Long = 0L
    private var connectedGen: Long = 0L
    private var pendingInitialDisplayId: UInt? = null
    private var pendingSelectDisplay: Boolean = false
    private var pendingPrivacyOverride: Boolean? = null
    private var released: Boolean = false

    private var session: SlotViewerSession? = null
    private var attachedSurface: Surface? = null

    private val _state = MutableStateFlow(AetherStreamState(slotId = slotId))
    val state: StateFlow<AetherStreamState> = _state.asStateFlow()

    private val _clipboardEvents = MutableSharedFlow<String>(extraBufferCapacity = 8)
    val clipboardEvents: SharedFlow<String> = _clipboardEvents.asSharedFlow()

    /**
     * Attach or hot-swap the output [Surface] for this stream slot.
     * If a session is already connected, an immediate keyframe is requested so the new window
     * renders without waiting for the next periodic IDR.
     */
    fun attachSurface(surface: Surface) {
        synchronized(lock) {
            if (released) return
            val snap = _state.value
            attachedSurface = surface
            decoder.attachSurface(
                newSurface = surface,
                width = snap.displayWidth,
                height = snap.displayHeight,
                codecName = snap.codec,
            )
            session?.requestKeyframe(snap.activeDisplayId)
            _state.value = snap.copy(hasAttachedSurface = true)
        }
    }

    /**
     * Detach the current output [Surface] without disconnecting the underlying QUIC session.
     * Useful when moving a live stream to another spatial window or during window teardown.
     */
    fun detachSurface() {
        synchronized(lock) {
            if (released) return
            attachedSurface = null
            decoder.detachSurface()
            _state.value = _state.value.copy(hasAttachedSurface = false)
        }
    }

    /** Connect (or reconnect) this slot to [target]. */
    fun connect(target: AetherConnectTarget) {
        if (synchronized(lock) { released }) return
        val (relayUrls, relayTokens) = target.relaySpecs()
        val oldSession: SlotViewerSession?
        val gen: Long
        synchronized(lock) {
            if (released) return
            oldSession = session
            session = null
            currentGen += 1L
            gen = currentGen
            connectedGen = 0L
            pendingInitialDisplayId = null
            pendingSelectDisplay = false
            pendingPrivacyOverride = target.privacyScreenOverride
            decoder.resetCodec()
            val prev = _state.value
            _state.value = AetherStreamState(
                slotId = slotId,
                hostId = target.hostId.trim(),
                connectionState = AetherConnectionState.CONNECTING,
                qualityPreset = target.qualityPreset,
                targetFps = target.targetFps,
                viewOnly = target.viewOnly,
                hasAttachedSurface = prev.hasAttachedSurface,
            )
        }
        oldSession?.disconnect()

        val callback = object : MobileViewerCallback {
            override fun onConnected(info: MobileViewerConnectInfo) {
                val activeSession: SlotViewerSession?
                val initialId: UInt
                val shouldSelectDisplay: Boolean
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    initialId = target.initialDisplayId
                        ?.takeIf { wanted -> info.displays.any { it.displayId == wanted } }
                        ?: info.displays.firstOrNull { it.isPrimary }?.displayId
                        ?: info.displays.firstOrNull()?.displayId
                        ?: 0u
                    val activeDisplay = info.displays.firstOrNull { it.displayId == initialId }
                    shouldSelectDisplay = (target.initialDisplayId != null && activeDisplay != null)
                    val width = (activeDisplay?.width ?: info.displayWidth).toInt().coerceAtLeast(320)
                    val height = (activeDisplay?.height ?: info.displayHeight).toInt().coerceAtLeast(240)

                    _state.value = _state.value.copy(
                        connectionState = AetherConnectionState.CONNECTED,
                        hostName = info.hostName,
                        hostOs = info.hostOs,
                        codec = info.codec,
                        displayWidth = width,
                        displayHeight = height,
                        activeDisplayId = initialId,
                        displays = info.displays,
                        connectedAtMs = System.currentTimeMillis(),
                        lastError = null,
                    )
                    connectedGen = gen
                    pendingInitialDisplayId = initialId
                    pendingSelectDisplay = shouldSelectDisplay
                    reconfigureAttachedSurfaceLocked(width, height, info.codec)
                    activeSession = session
                }

                if (activeSession != null) {
                    applyInitialSessionCommands(
                        activeSession,
                        gen,
                        initialId,
                        shouldSelectDisplay,
                        target.privacyScreenOverride,
                    )
                }
            }

            override fun onVideoFrame(frame: MobileEncodedFrame) {
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    decoder.submitFrame(
                        codecName = frame.codec,
                        isKeyframe = frame.isKeyframe,
                        timestampUs = frame.timestampUs.toLong(),
                        annexB = frame.payload,
                    )
                }
            }

            override fun onDisplaysUpdated(displays: List<MobileDisplayInfo>) {
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    val cur = _state.value
                    val matched = displays.firstOrNull { it.displayId == cur.activeDisplayId }
                    val activeDisp = matched ?: displays.firstOrNull()
                    val resolvedDisplayId = activeDisp?.displayId ?: cur.activeDisplayId
                    val newW = activeDisp?.width?.toInt()?.coerceAtLeast(320) ?: cur.displayWidth
                    val newH = activeDisp?.height?.toInt()?.coerceAtLeast(240) ?: cur.displayHeight
                    val sizeChanged = (newW != cur.displayWidth || newH != cur.displayHeight)
                    val displayChanged = (resolvedDisplayId != cur.activeDisplayId)

                    _state.value = cur.copy(
                        displays = displays,
                        activeDisplayId = resolvedDisplayId,
                        displayWidth = newW,
                        displayHeight = newH,
                    )
                    if (sizeChanged || displayChanged) {
                        reconfigureAttachedSurfaceLocked(newW, newH, cur.codec)
                        session?.requestKeyframe(resolvedDisplayId)
                    }
                }
            }

            override fun onTelemetry(telemetry: MobileTelemetry) {
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    _state.value = _state.value.copy(telemetry = telemetry)
                }
            }

            override fun onClipboardText(text: String) {
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    _clipboardEvents.tryEmit(text)
                }
            }

            override fun onPrivacyState(active: Boolean) {
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    _state.value = _state.value.copy(privacyActive = active)
                }
            }

            override fun onHostNotice(level: UByte, message: String) {
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    _state.value = _state.value.copy(hostNotice = message.ifBlank { null })
                }
            }

            override fun onDisconnected(reason: String) {
                val completed = synchronized(lock) {
                    if (released || currentGen != gen) return
                    currentGen += 1L
                    val old = session
                    session = null
                    connectedGen = 0L
                    pendingInitialDisplayId = null
                    decoder.resetCodec()
                    _state.value = _state.value.copy(
                        connectionState = AetherConnectionState.DISCONNECTED,
                        telemetry = null,
                        lastError = reason.ifBlank { null },
                    )
                    old
                }
                completed?.disconnect()
            }
        }

        scope.launch {
            val shouldDial = synchronized(lock) { !released && currentGen == gen }
            if (!shouldDial) return@launch
            try {
                val opened = core.connectViewer(
                    hostId = target.hostId.trim(),
                    directAddr = target.directAddr.trim(),
                    relayUrl = relayUrls,
                    relayToken = relayTokens,
                    qualityPreset = target.qualityPreset,
                    targetFps = target.targetFps.toUShort(),
                    viewOnly = target.viewOnly,
                    callback = callback,
                )
                var stale = false
                var replayDisplayId: UInt? = null
                var replaySelect = false
                var replayPrivacy: Boolean? = null
                synchronized(lock) {
                    if (released || currentGen != gen) {
                        stale = true
                    } else {
                        session = opened
                        if (_state.value.viewOnly != target.viewOnly) opened.setViewOnly(_state.value.viewOnly)
                        if (connectedGen == gen && pendingInitialDisplayId != null) {
                            replayDisplayId = pendingInitialDisplayId
                            replaySelect = pendingSelectDisplay
                            replayPrivacy = pendingPrivacyOverride
                        }
                    }
                }
                if (stale) {
                    opened.disconnect()
                    return@launch
                }
                val replayId = replayDisplayId
                if (replayId != null) {
                    applyInitialSessionCommands(opened, gen, replayId, replaySelect, replayPrivacy)
                }
            } catch (e: Exception) {
                failConnection(gen, e)
            }
        }
    }

    private fun failConnection(gen: Long, error: Exception) {
        val failed = synchronized(lock) {
            if (released || currentGen != gen) return
            val old = session
            currentGen++
            session = null
            connectedGen = 0L
            pendingInitialDisplayId = null
            decoder.resetCodec()
            _state.value = _state.value.copy(
                connectionState = AetherConnectionState.ERROR,
                telemetry = null,
                lastError = error.message ?: "Failed to connect viewer session",
            )
            old
        }
        failed?.disconnect()
    }

    /** Disconnect the active remote session while keeping this slot reusable. */
    fun disconnect() {
        disconnectInternal(
            nextState = AetherConnectionState.DISCONNECTED,
            keepSurface = true,
            markReleased = false,
        )
    }

    /** Permanently close this slot, disconnect its session, and release its `MediaCodec` decoder. */
    fun release() {
        disconnectInternal(
            nextState = AetherConnectionState.DISCONNECTED,
            keepSurface = false,
            markReleased = true,
        )
        scope.cancel()
    }

    // ------------------------------------------------------------------------
    // Spatial / Pointer / Keyboard Input Bridge
    // ------------------------------------------------------------------------

    /**
     * Map a local point `(x, y)` inside a viewport `(viewportW, viewportH)` to normalized remote
     * screen coordinates `[0f..1f]`, accounting for aspect-ratio letterboxing.
     */
    fun mapViewportPoint(
        x: Float,
        y: Float,
        viewportW: Float,
        viewportH: Float,
    ): Pair<Float, Float> {
        val snap = _state.value
        val pt = mapTouchToRemotePoint(
            touchX = x,
            touchY = y,
            viewportW = viewportW.coerceAtLeast(1f),
            viewportH = viewportH.coerceAtLeast(1f),
            videoW = snap.displayWidth.coerceAtLeast(1).toFloat(),
            videoH = snap.displayHeight.coerceAtLeast(1).toFloat(),
        )
        return pt.x.coerceIn(0f, 1f) to pt.y.coerceIn(0f, 1f)
    }

    // Native input calls only enqueue events. Serialize each enqueue with session
    // replacement, and recheck identity between events in a compound operation.
    private fun inputSessionLocked(): SlotViewerSession? =
        session?.takeIf { connectedGen == currentGen && !_state.value.viewOnly }

    fun sendPointerMove(normX: Float, normY: Float, dx: Int = 0, dy: Int = 0) {
        synchronized(lock) {
            val s = inputSessionLocked() ?: return
            val snap = _state.value
            val x = normX.coerceIn(0f, 1f)
            val y = normY.coerceIn(0f, 1f)
            s.sendPointerMove(
                snap.activeDisplayId, x, y,
                dx.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
                dy.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
            )
            if (session === s) _state.value = _state.value.copy(cursorNormX = x, cursorNormY = y)
        }
    }

    fun sendMouseButton(
        normX: Float,
        normY: Float,
        button: AetherMouseButton,
        pressed: Boolean,
    ) {
        synchronized(lock) {
            val s = inputSessionLocked() ?: return
            val x = normX.coerceIn(0f, 1f)
            val y = normY.coerceIn(0f, 1f)
            s.sendMouseButton(_state.value.activeDisplayId, x, y, button.wireValue, pressed)
            if (session === s) _state.value = _state.value.copy(cursorNormX = x, cursorNormY = y)
        }
    }

    fun sendMouseClick(
        normX: Float,
        normY: Float,
        button: AetherMouseButton = AetherMouseButton.LEFT,
    ) {
        synchronized(lock) {
            val s = inputSessionLocked() ?: return
            val display = _state.value.activeDisplayId
            val x = normX.coerceIn(0f, 1f)
            val y = normY.coerceIn(0f, 1f)
            s.sendMouseButton(display, x, y, button.wireValue, true)
            if (inputSessionLocked() !== s) return
            s.sendMouseButton(display, x, y, button.wireValue, false)
            if (session === s) _state.value = _state.value.copy(cursorNormX = x, cursorNormY = y)
        }
    }

    fun sendMouseScroll(
        normX: Float = _state.value.cursorNormX,
        normY: Float = _state.value.cursorNormY,
        deltaX: Float = 0f,
        deltaY: Float = 0f,
    ) {
        synchronized(lock) {
            inputSessionLocked()?.sendMouseWheel(
                _state.value.activeDisplayId, normX.coerceIn(0f, 1f), normY.coerceIn(0f, 1f), deltaX, deltaY,
            )
        }
    }

    fun sendHidKey(hidUsage: UShort, pressed: Boolean) {
        synchronized(lock) { inputSessionLocked()?.sendKey(hidUsage, pressed) }
    }

    /** Returns false when unmapped, disconnected or read-only. */
    fun sendAndroidKeyCode(keyCode: Int, pressed: Boolean): Boolean {
        val hid = AndroidKeyToHidMapper.fromAndroidKeyCode(keyCode) ?: return false
        synchronized(lock) {
            val s = inputSessionLocked() ?: return false
            s.sendKey(hid, pressed)
            return true
        }
    }

    /** Type US-QWERTY text. Returns false for clipboard fallback or interrupted input. */
    fun sendText(text: String): Boolean {
        val s = synchronized(lock) { inputSessionLocked() } ?: return false
        val mapped = text.replace("\r\n", "\n").map { AndroidKeyToHidMapper.fromAsciiChar(it) }
        if (mapped.any { it == null }) {
            synchronized(lock) {
                if (inputSessionLocked() === s) s.sendClipboardText(text)
            }
            return false
        }
        fun key(hid: UShort, pressed: Boolean): Boolean = synchronized(lock) {
            if (inputSessionLocked() !== s) return false
            s.sendKey(hid, pressed)
            true
        }
        mapped.forEach { pair ->
            val (hid, shift) = pair!!
            if (shift && !key(AndroidKeyToHidMapper.HID_LEFT_SHIFT, true)) return false
            if (!key(hid, true) || !key(hid, false)) return false
            if (shift && !key(AndroidKeyToHidMapper.HID_LEFT_SHIFT, false)) return false
        }
        return true
    }

    fun sendVirtualShortcut(name: String) {
        val s = synchronized(lock) { inputSessionLocked() } ?: return
        val seq = virtualShortcutHidSequence(name)
        synchronized(lock) {
            if (seq.isNotEmpty() && inputSessionLocked() === s) s.sendShortcutSequence(seq)
        }
    }

    fun sendSystemShortcut(name: String) {
        synchronized(lock) { inputSessionLocked()?.sendSystemShortcut(name) }
    }

    fun sendClipboardText(text: String) {
        if (text.isNotEmpty()) synchronized(lock) { inputSessionLocked()?.sendClipboardText(text) }
    }

    // ------------------------------------------------------------------------
    // Session Controls
    // ------------------------------------------------------------------------

    fun selectDisplay(displayId: UInt) {
        synchronized(lock) {
            if (released) return
            val cur = _state.value
            val target = cur.displays.firstOrNull { it.displayId == displayId }
            val newW = target?.width?.toInt()?.coerceAtLeast(320) ?: cur.displayWidth
            val newH = target?.height?.toInt()?.coerceAtLeast(240) ?: cur.displayHeight
            _state.value = cur.copy(
                activeDisplayId = displayId,
                displayWidth = newW,
                displayHeight = newH,
            )
            if (newW != cur.displayWidth || newH != cur.displayHeight) {
                reconfigureAttachedSurfaceLocked(newW, newH, cur.codec)
            }
            session?.selectDisplay(displayId)
        }
    }

    fun updateQuality(qualityPreset: String, targetFps: Int) {
        val clampedFps = targetFps.coerceIn(1, 240)
        synchronized(lock) {
            if (released) return
            session?.updateQuality(qualityPreset, clampedFps.toUShort())
            _state.value = _state.value.copy(qualityPreset = qualityPreset, targetFps = clampedFps)
        }
    }

    fun setViewOnly(viewOnly: Boolean) {
        synchronized(lock) {
            if (released) return
            session?.setViewOnly(viewOnly)
            _state.value = _state.value.copy(viewOnly = viewOnly)
        }
    }

    fun setPrivacyScreen(enabled: Boolean) {
        synchronized(lock) { session?.setPrivacyScreen(enabled) }
    }

    fun requestKeyframe() {
        synchronized(lock) { session?.requestKeyframe(_state.value.activeDisplayId) }
    }

    fun sendPowerAction(action: String) {
        synchronized(lock) { inputSessionLocked()?.sendPowerAction(action) }
    }

    private fun applyInitialSessionCommands(
        activeSession: SlotViewerSession,
        gen: Long,
        initialId: UInt,
        shouldSelectDisplay: Boolean,
        privacyOverride: Boolean?,
    ) {
        try {
            synchronized(lock) {
                if (session !== activeSession || currentGen != gen) return
                if (shouldSelectDisplay) activeSession.selectDisplay(initialId)
                if (privacyOverride != null && session === activeSession) activeSession.setPrivacyScreen(privacyOverride)
                if (session === activeSession) activeSession.requestKeyframe(initialId)
            }
        } catch (e: Exception) {
            failConnection(gen, e)
        }
    }

    private fun reconfigureAttachedSurfaceLocked(width: Int, height: Int, codec: String) {
        val surf = attachedSurface
        if (surf != null && surf.isValid) {
            decoder.attachSurface(surf, width, height, codec)
        }
    }

    private fun disconnectInternal(
        nextState: AetherConnectionState,
        keepSurface: Boolean,
        markReleased: Boolean,
    ) {
        val oldSession: SlotViewerSession?
        synchronized(lock) {
            if (released) return
            if (markReleased) {
                released = true
            }
            currentGen += 1L
            connectedGen = 0L
            pendingInitialDisplayId = null
            oldSession = session
            session = null
            if (!keepSurface) {
                attachedSurface = null
                if (markReleased) {
                    decoder.release()
                } else {
                    decoder.detachSurface()
                }
            } else {
                decoder.resetCodec()
            }
            val cur = _state.value
            _state.value = cur.copy(
                connectionState = nextState,
                telemetry = null,
                hasAttachedSurface = if (keepSurface) cur.hasAttachedSurface else false,
            )
        }
        oldSession?.disconnect()
    }
}
