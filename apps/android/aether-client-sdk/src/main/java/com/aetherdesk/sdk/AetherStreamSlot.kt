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
import kotlinx.coroutines.flow.update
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
    override fun disconnect() = inner.disconnect()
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
        val currentSession: SlotViewerSession?
        val activeDisplayId: UInt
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
            currentSession = session
            activeDisplayId = snap.activeDisplayId
            _state.value = snap.copy(hasAttachedSurface = true)
        }
        currentSession?.requestKeyframe(activeDisplayId)
    }

    /**
     * Detach the current output [Surface] without disconnecting the underlying QUIC session.
     * Useful when moving a live stream to another spatial window or during window teardown.
     */
    fun detachSurface() {
        synchronized(lock) {
            attachedSurface = null
            decoder.detachSurface()
            _state.value = _state.value.copy(hasAttachedSurface = false)
        }
    }

    /** Connect (or reconnect) this slot to [target]. */
    fun connect(target: AetherConnectTarget) {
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
                var keyframeSession: SlotViewerSession? = null
                var keyframeDisplayId: UInt = 0u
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
                        keyframeSession = session
                        keyframeDisplayId = resolvedDisplayId
                    }
                }
                keyframeSession?.requestKeyframe(keyframeDisplayId)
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
                synchronized(lock) {
                    if (released || currentGen != gen) return
                    currentGen += 1L
                    session = null
                    connectedGen = 0L
                    pendingInitialDisplayId = null
                    decoder.resetCodec()
                    _state.value = _state.value.copy(
                        connectionState = AetherConnectionState.DISCONNECTED,
                        telemetry = null,
                        lastError = reason.ifBlank { null },
                    )
                }
            }
        }

        scope.launch {
            val shouldDial = synchronized(lock) { !released && currentGen == gen }
            if (!shouldDial) return@launch
            try {
                val opened = core.connectViewer(
                    hostId = target.hostId.trim(),
                    directAddr = target.directAddr.trim(),
                    relayUrl = target.effectiveRelayUrlSpec(),
                    relayToken = target.effectiveRelayTokenSpec(),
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
                    applyInitialSessionCommands(opened, replayId, replaySelect, replayPrivacy)
                }
            } catch (e: Exception) {
                synchronized(lock) {
                    if (released || currentGen != gen) return@launch
                    currentGen += 1L
                    session = null
                    _state.value = _state.value.copy(
                        connectionState = AetherConnectionState.ERROR,
                        telemetry = null,
                        lastError = e.message ?: "Failed to connect viewer session",
                    )
                }
            }
        }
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

    fun sendPointerMove(normX: Float, normY: Float, dx: Int = 0, dy: Int = 0) {
        val x = normX.coerceIn(0f, 1f)
        val y = normY.coerceIn(0f, 1f)
        val s: SlotViewerSession
        val disp: UInt
        synchronized(lock) {
            s = session ?: return
            val snap = _state.value
            disp = snap.activeDisplayId
            _state.value = snap.copy(cursorNormX = x, cursorNormY = y)
        }
        s.sendPointerMove(
            displayId = disp,
            x = x,
            y = y,
            dx = dx.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
            dy = dy.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
        )
    }

    fun sendMouseButton(
        normX: Float,
        normY: Float,
        button: AetherMouseButton,
        pressed: Boolean,
    ) {
        val x = normX.coerceIn(0f, 1f)
        val y = normY.coerceIn(0f, 1f)
        val s: SlotViewerSession
        val disp: UInt
        synchronized(lock) {
            s = session ?: return
            val snap = _state.value
            disp = snap.activeDisplayId
            _state.value = snap.copy(cursorNormX = x, cursorNormY = y)
        }
        s.sendMouseButton(disp, x, y, button.wireValue, pressed)
    }

    fun sendMouseClick(
        normX: Float,
        normY: Float,
        button: AetherMouseButton = AetherMouseButton.LEFT,
    ) {
        sendMouseButton(normX, normY, button, pressed = true)
        sendMouseButton(normX, normY, button, pressed = false)
    }

    fun sendMouseScroll(
        normX: Float = _state.value.cursorNormX,
        normY: Float = _state.value.cursorNormY,
        deltaX: Float = 0f,
        deltaY: Float = 0f,
    ) {
        val s: SlotViewerSession
        val disp: UInt
        synchronized(lock) {
            s = session ?: return
            disp = _state.value.activeDisplayId
        }
        s.sendMouseWheel(
            displayId = disp,
            x = normX.coerceIn(0f, 1f),
            y = normY.coerceIn(0f, 1f),
            deltaX = deltaX,
            deltaY = deltaY,
        )
    }

    fun sendHidKey(hidUsage: UShort, pressed: Boolean) {
        val s = synchronized(lock) { session } ?: return
        s.sendKey(hidUsage, pressed)
    }

    /** Map an Android `KeyEvent.KEYCODE_*` to USB HID and send it. Returns `false` if unmapped. */
    fun sendAndroidKeyCode(keyCode: Int, pressed: Boolean): Boolean {
        val hid = AndroidKeyToHidMapper.fromAndroidKeyCode(keyCode) ?: return false
        val s = synchronized(lock) { session } ?: return false
        s.sendKey(hid, pressed)
        return true
    }

    /**
     * Type a short text string into the remote host.
     * Pure US-QWERTY ASCII characters are sent as HID keystrokes; if any non-ASCII character is
     * present, the full text is sent via remote clipboard sync instead (returning `false` to let
     * callers know clipboard fallback was used).
     */
    fun sendText(text: String): Boolean {
        val s: SlotViewerSession
        val viewOnly: Boolean
        synchronized(lock) {
            s = session ?: return false
            viewOnly = _state.value.viewOnly
        }
        if (viewOnly) return false
        if (text.isEmpty()) return true
        val normalized = text.replace("\r\n", "\n")
        val mapped = normalized.map { AndroidKeyToHidMapper.fromAsciiChar(it) }
        if (mapped.any { it == null }) {
            s.sendClipboardText(text)
            return false
        }
        mapped.forEach { pair ->
            val (hid, shift) = pair!!
            if (shift) s.sendKey(AndroidKeyToHidMapper.HID_LEFT_SHIFT, true)
            s.sendKey(hid, true)
            s.sendKey(hid, false)
            if (shift) s.sendKey(AndroidKeyToHidMapper.HID_LEFT_SHIFT, false)
        }
        return true
    }

    fun sendVirtualShortcut(name: String) {
        val s = synchronized(lock) { session } ?: return
        val seq = virtualShortcutHidSequence(name)
        if (seq.isNotEmpty()) {
            s.sendShortcutSequence(seq)
        }
    }

    fun sendSystemShortcut(name: String) {
        synchronized(lock) { session }?.sendSystemShortcut(name)
    }

    fun sendClipboardText(text: String) {
        if (text.isNotEmpty()) {
            synchronized(lock) { session }?.sendClipboardText(text)
        }
    }

    // ------------------------------------------------------------------------
    // Session Controls
    // ------------------------------------------------------------------------

    fun selectDisplay(displayId: UInt) {
        val s: SlotViewerSession?
        synchronized(lock) {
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
            s = session
        }
        s?.selectDisplay(displayId)
    }

    fun updateQuality(qualityPreset: String, targetFps: Int) {
        val clampedFps = targetFps.coerceIn(1, 240)
        val s = synchronized(lock) {
            _state.value = _state.value.copy(qualityPreset = qualityPreset, targetFps = clampedFps)
            session
        }
        s?.updateQuality(qualityPreset, clampedFps.toUShort())
    }

    fun setViewOnly(viewOnly: Boolean) {
        val s = synchronized(lock) {
            _state.value = _state.value.copy(viewOnly = viewOnly)
            session
        }
        s?.setViewOnly(viewOnly)
    }

    fun setPrivacyScreen(enabled: Boolean) {
        synchronized(lock) { session }?.setPrivacyScreen(enabled)
    }

    fun requestKeyframe() {
        val (s, disp) = synchronized(lock) { session to _state.value.activeDisplayId }
        s?.requestKeyframe(disp)
    }

    fun sendPowerAction(action: String) {
        synchronized(lock) { session }?.sendPowerAction(action)
    }

    private fun applyInitialSessionCommands(
        activeSession: SlotViewerSession,
        initialId: UInt,
        shouldSelectDisplay: Boolean,
        privacyOverride: Boolean?,
    ) {
        if (shouldSelectDisplay) {
            activeSession.selectDisplay(initialId)
        }
        if (privacyOverride != null) {
            activeSession.setPrivacyScreen(privacyOverride)
        }
        activeSession.requestKeyframe(initialId)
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
