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
import java.util.concurrent.atomic.AtomicLong

/**
 * Independent remote-desktop viewer stream bound to one window/slot (for example a single
 * PICO OS 6 Planar `WindowContainer`).
 *
 * Each slot owns its own [HardwareVideoDecoder] (`MediaCodec -> Surface`) and [MobileViewerSession],
 * allowing multiple PC/Mac/mobile screens to stream concurrently into different spatial windows
 * and allowing live hot-swapping of output [Surface] targets without dropping the QUIC session.
 */
class AetherStreamSlot(
    val slotId: String,
    private val core: AetherMobileCore,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val lock = Any()
    private val decoder = HardwareVideoDecoder()
    private val connectGen = AtomicLong(0L)

    @Volatile
    private var session: MobileViewerSession? = null

    @Volatile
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
        val currentSession: MobileViewerSession?
        val snap = _state.value
        synchronized(lock) {
            attachedSurface = surface
            decoder.attachSurface(
                newSurface = surface,
                width = snap.displayWidth,
                height = snap.displayHeight,
                codecName = snap.codec,
            )
            currentSession = session
        }
        _state.update { it.copy(hasAttachedSurface = true) }
        currentSession?.requestKeyframe(snap.activeDisplayId)
    }

    /**
     * Detach the current output [Surface] without disconnecting the underlying QUIC session.
     * Useful when moving a live stream to another spatial window or during window teardown.
     */
    fun detachSurface() {
        synchronized(lock) {
            attachedSurface = null
            decoder.detachSurface()
        }
        _state.update { it.copy(hasAttachedSurface = false) }
    }

    /** Connect (or reconnect) this slot to [target]. */
    fun connect(target: AetherConnectTarget) {
        disconnectInternal(nextState = AetherConnectionState.CONNECTING, keepSurface = true)
        val gen = connectGen.incrementAndGet()
        _state.update {
            it.copy(
                hostId = target.hostId.trim(),
                connectionState = AetherConnectionState.CONNECTING,
                qualityPreset = target.qualityPreset,
                targetFps = target.targetFps,
                viewOnly = target.viewOnly,
                lastError = null,
                hostNotice = null,
            )
        }

        val callback = object : MobileViewerCallback {
            override fun onConnected(info: MobileViewerConnectInfo) {
                if (connectGen.get() != gen) return
                val initialId = target.initialDisplayId
                    ?.takeIf { wanted -> info.displays.any { it.displayId == wanted } }
                    ?: info.displays.firstOrNull { it.isPrimary }?.displayId
                    ?: info.displays.firstOrNull()?.displayId
                    ?: 0u
                val activeDisplay = info.displays.firstOrNull { it.displayId == initialId }
                val width = (activeDisplay?.width ?: info.displayWidth).toInt().coerceAtLeast(320)
                val height = (activeDisplay?.height ?: info.displayHeight).toInt().coerceAtLeast(240)

                _state.update {
                    it.copy(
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
                }

                reconfigureAttachedSurfaceLocked(width, height, info.codec)

                val activeSession = session
                if (target.initialDisplayId != null && activeDisplay != null) {
                    activeSession?.selectDisplay(initialId)
                }
                if (target.privacyScreenOverride != null) {
                    activeSession?.setPrivacyScreen(target.privacyScreenOverride)
                }
                activeSession?.requestKeyframe(initialId)
            }

            override fun onVideoFrame(frame: MobileEncodedFrame) {
                if (connectGen.get() != gen) return
                decoder.submitFrame(
                    codecName = frame.codec,
                    isKeyframe = frame.isKeyframe,
                    timestampUs = frame.timestampUs.toLong(),
                    annexB = frame.payload,
                )
            }

            override fun onDisplaysUpdated(displays: List<MobileDisplayInfo>) {
                if (connectGen.get() != gen) return
                val cur = _state.value
                val activeDisp = displays.firstOrNull { it.displayId == cur.activeDisplayId }
                    ?: displays.firstOrNull()
                val newW = activeDisp?.width?.toInt()?.coerceAtLeast(320) ?: cur.displayWidth
                val newH = activeDisp?.height?.toInt()?.coerceAtLeast(240) ?: cur.displayHeight
                val sizeChanged = (newW != cur.displayWidth || newH != cur.displayHeight)

                _state.update {
                    it.copy(
                        displays = displays,
                        displayWidth = newW,
                        displayHeight = newH,
                    )
                }
                if (sizeChanged) {
                    reconfigureAttachedSurfaceLocked(newW, newH, cur.codec)
                    session?.requestKeyframe(cur.activeDisplayId)
                }
            }

            override fun onTelemetry(telemetry: MobileTelemetry) {
                if (connectGen.get() != gen) return
                _state.update { it.copy(telemetry = telemetry) }
            }

            override fun onClipboardText(text: String) {
                if (connectGen.get() != gen) return
                _clipboardEvents.tryEmit(text)
            }

            override fun onPrivacyState(active: Boolean) {
                if (connectGen.get() != gen) return
                _state.update { it.copy(privacyActive = active) }
            }

            override fun onHostNotice(level: UByte, message: String) {
                if (connectGen.get() != gen) return
                _state.update { it.copy(hostNotice = message.ifBlank { null }) }
            }

            override fun onDisconnected(reason: String) {
                if (connectGen.get() != gen) return
                synchronized(lock) {
                    session = null
                }
                _state.update {
                    it.copy(
                        connectionState = AetherConnectionState.DISCONNECTED,
                        lastError = reason.ifBlank { null },
                    )
                }
            }
        }

        scope.launch {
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
                if (connectGen.get() != gen) {
                    opened.disconnect()
                    return@launch
                }
                synchronized(lock) {
                    session = opened
                }
            } catch (e: Exception) {
                if (connectGen.get() != gen) return@launch
                _state.update {
                    it.copy(
                        connectionState = AetherConnectionState.ERROR,
                        lastError = e.message ?: "Failed to connect viewer session",
                    )
                }
            }
        }
    }

    /** Disconnect the active remote session while keeping this slot reusable. */
    fun disconnect() {
        disconnectInternal(nextState = AetherConnectionState.DISCONNECTED, keepSurface = true)
    }

    /** Permanently close this slot, disconnect its session, and release its `MediaCodec` decoder. */
    fun release() {
        disconnectInternal(nextState = AetherConnectionState.DISCONNECTED, keepSurface = false)
        synchronized(lock) {
            decoder.release()
        }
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
        val s = session ?: return
        val snap = _state.value
        val x = normX.coerceIn(0f, 1f)
        val y = normY.coerceIn(0f, 1f)
        _state.update { it.copy(cursorNormX = x, cursorNormY = y) }
        s.sendPointerMove(
            displayId = snap.activeDisplayId,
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
        val s = session ?: return
        val snap = _state.value
        val x = normX.coerceIn(0f, 1f)
        val y = normY.coerceIn(0f, 1f)
        _state.update { it.copy(cursorNormX = x, cursorNormY = y) }
        s.sendMouseButton(snap.activeDisplayId, x, y, button.wireValue, pressed)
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
        val s = session ?: return
        s.sendMouseWheel(
            displayId = _state.value.activeDisplayId,
            x = normX.coerceIn(0f, 1f),
            y = normY.coerceIn(0f, 1f),
            deltaX = deltaX,
            deltaY = deltaY,
        )
    }

    fun sendHidKey(hidUsage: UShort, pressed: Boolean) {
        session?.sendKey(hidUsage, pressed)
    }

    /** Map an Android `KeyEvent.KEYCODE_*` to USB HID and send it. Returns `false` if unmapped. */
    fun sendAndroidKeyCode(keyCode: Int, pressed: Boolean): Boolean {
        val hid = AndroidKeyToHidMapper.fromAndroidKeyCode(keyCode) ?: return false
        session?.sendKey(hid, pressed)
        return true
    }

    /**
     * Type a short text string into the remote host.
     * Pure US-QWERTY ASCII characters are sent as HID keystrokes; if any non-ASCII character is
     * present, the full text is sent via remote clipboard sync instead (returning `false` to let
     * callers know clipboard fallback was used).
     */
    fun sendText(text: String): Boolean {
        val s = session ?: return false
        if (text.isEmpty()) return true
        val mapped = text.map { AndroidKeyToHidMapper.fromAsciiChar(it) }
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
        val seq = virtualShortcutHidSequence(name)
        if (seq.isNotEmpty()) {
            session?.sendShortcutSequence(seq)
        }
    }

    fun sendSystemShortcut(name: String) {
        session?.sendSystemShortcut(name)
    }

    fun sendClipboardText(text: String) {
        if (text.isNotEmpty()) {
            session?.sendClipboardText(text)
        }
    }

    // ------------------------------------------------------------------------
    // Session Controls
    // ------------------------------------------------------------------------

    fun selectDisplay(displayId: UInt) {
        val cur = _state.value
        val target = cur.displays.firstOrNull { it.displayId == displayId }
        val newW = target?.width?.toInt()?.coerceAtLeast(320) ?: cur.displayWidth
        val newH = target?.height?.toInt()?.coerceAtLeast(240) ?: cur.displayHeight
        _state.update {
            it.copy(
                activeDisplayId = displayId,
                displayWidth = newW,
                displayHeight = newH,
            )
        }
        if (newW != cur.displayWidth || newH != cur.displayHeight) {
            reconfigureAttachedSurfaceLocked(newW, newH, cur.codec)
        }
        session?.selectDisplay(displayId)
    }

    fun updateQuality(qualityPreset: String, targetFps: Int) {
        val clampedFps = targetFps.coerceIn(1, 240)
        _state.update { it.copy(qualityPreset = qualityPreset, targetFps = clampedFps) }
        session?.updateQuality(qualityPreset, clampedFps.toUShort())
    }

    fun setViewOnly(viewOnly: Boolean) {
        _state.update { it.copy(viewOnly = viewOnly) }
        session?.setViewOnly(viewOnly)
    }

    fun setPrivacyScreen(enabled: Boolean) {
        session?.setPrivacyScreen(enabled)
    }

    fun requestKeyframe() {
        session?.requestKeyframe(_state.value.activeDisplayId)
    }

    fun sendPowerAction(action: String) {
        session?.sendPowerAction(action)
    }

    private fun reconfigureAttachedSurfaceLocked(width: Int, height: Int, codec: String) {
        synchronized(lock) {
            val surf = attachedSurface
            if (surf != null && surf.isValid) {
                decoder.attachSurface(surf, width, height, codec)
            }
        }
    }

    private fun disconnectInternal(nextState: AetherConnectionState, keepSurface: Boolean) {
        connectGen.incrementAndGet()
        val oldSession: MobileViewerSession?
        synchronized(lock) {
            oldSession = session
            session = null
            if (!keepSurface) {
                attachedSurface = null
                decoder.detachSurface()
            }
        }
        oldSession?.disconnect()
        _state.update {
            it.copy(
                connectionState = nextState,
                telemetry = null,
                hasAttachedSurface = if (keepSurface) it.hasAttachedSurface else false,
            )
        }
    }
}
