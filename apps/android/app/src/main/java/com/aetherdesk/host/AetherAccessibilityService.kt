package com.aetherdesk.host

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Path
import android.util.Log
import android.view.accessibility.AccessibilityEvent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * Native Android AccessibilityService translating remote Windows/macOS mouse & keyboard
 * events from `MobileHostCallback` into real Android touch taps, drags, scrolls, and system actions.
 */
class AetherAccessibilityService : AccessibilityService() {
    companion object {
        private const val TAG = "AetherAccessibility"
        @Volatile
        var instance: AetherAccessibilityService? = null
            private set

        var connectedState by mutableStateOf(false)
            private set

        /** Screen-pixel exclusion rect `[left, top, right, bottom]` of the local-only Host Safety Orb.
         *  Remote PC clicks/drags targeting this rect are strictly dropped so only the phone owner
         *  can tap the Safety Orb to force-disconnect or revoke touch control! */
        @Volatile
        var safetyOrbExclusionRect: FloatArray? = null

        fun isEnabled(): Boolean = instance != null
    }

    private var dragStartX: Float = 0f
    private var dragStartY: Float = 0f
    private var dragging: Boolean = false
    private var dragDownTimeMs: Long = 0L

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
        connectedState = true
        Log.i(TAG, "AetherAccessibilityService connected and ready for remote touch injection")
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // No window scraping needed — gesture injection only.
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        if (instance === this) {
            instance = null
            connectedState = false
        }
        super.onDestroy()
    }

    fun handlePointerEvent(
        kind: String,
        normX: Float,
        normY: Float,
        button: String,
        pressed: Boolean,
        deltaY: Float,
    ) {
        // A mode switch cancels a pending drag without dispatching a tap, swipe or Back.
        if (kind == "cancel") {
            dragging = false
            return
        }
        val dm = resources.displayMetrics
        val px = (normX.coerceIn(0f, 1f) * dm.widthPixels).coerceIn(1f, (dm.widthPixels - 1).toFloat())
        val py = (normY.coerceIn(0f, 1f) * dm.heightPixels).coerceIn(1f, (dm.heightPixels - 1).toFloat())

        // Security boundary: drop any remote pointer/click/scroll landing inside the local Safety Orb!
        val excl = safetyOrbExclusionRect
        if (excl != null && excl.size == 4) {
            val pad = 8f
            if (px >= excl[0] - pad && px <= excl[2] + pad && py >= excl[1] - pad && py <= excl[3] + pad) {
                return
            }
        }

        when (kind) {
            "button" -> {
                if (button == "right") {
                    if (!pressed) {
                        performGlobalAction(GLOBAL_ACTION_BACK)
                    }
                    return
                }
                if (pressed) {
                    dragStartX = px
                    dragStartY = py
                    dragging = true
                    dragDownTimeMs = System.currentTimeMillis()
                } else if (dragging) {
                    dragging = false
                    val dx = px - dragStartX
                    val dy = py - dragStartY
                    val dist = kotlin.math.hypot(dx.toDouble(), dy.toDouble())
                    if (dist < 18.0) {
                        val holdMs = (System.currentTimeMillis() - dragDownTimeMs).coerceIn(40L, 650L)
                        dispatchTap(px, py, holdMs)
                    } else {
                        dispatchSwipe(dragStartX, dragStartY, px, py, 220L)
                    }
                }
            }

            "wheel" -> {
                val dy = if (deltaY > 0f) 280f else -280f
                val endY = (py + dy).coerceIn(10f, (dm.heightPixels - 10).toFloat())
                dispatchSwipe(px, py, px, endY, 180L)
            }
        }
    }

    fun handleKeyEvent(hidUsage: Int, pressed: Boolean) {
        if (!pressed) return
        when (hidUsage) {
            0x29 -> performGlobalAction(GLOBAL_ACTION_BACK)     // Esc -> Back
            0xE3, 0x4A -> performGlobalAction(GLOBAL_ACTION_HOME) // Win/Cmd/Home -> Home
            0x2B -> performGlobalAction(GLOBAL_ACTION_RECENTS)  // Tab/Switch -> Recents
        }
    }

    private fun dispatchTap(x: Float, y: Float, durationMs: Long) {
        val path = Path().apply { moveTo(x, y) }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0L, durationMs))
            .build()
        dispatchGesture(gesture, null, null)
    }

    private fun dispatchSwipe(x1: Float, y1: Float, x2: Float, y2: Float, durationMs: Long) {
        val path = Path().apply {
            moveTo(x1, y1)
            lineTo(x2, y2)
        }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0L, durationMs))
            .build()
        dispatchGesture(gesture, null, null)
    }
}
