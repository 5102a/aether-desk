package com.aetherdesk.rn

import android.content.Context
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import com.aetherdesk.sdk.AetherMouseButton
import com.facebook.react.uimanager.SimpleViewManager
import com.facebook.react.uimanager.ThemedReactContext
import com.facebook.react.uimanager.annotations.ReactProp
import kotlin.math.abs

/**
 * Zero-copy native hardware decoder [SurfaceView] wired straight to `:aether-client-sdk`'s
 * [com.aetherdesk.sdk.AetherStreamSlot] (`MediaCodec -> Surface`) with native touch-to-pointer
 * hot-path (supporting both `trackpad` relative cursor and `direct` absolute mapping).
 */
class AetherVideoSurfaceView(context: Context) : SurfaceView(context), SurfaceHolder.Callback {
    var touchMode: String = "trackpad"

    private var downX = 0f
    private var downY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private var moved = false
    private var twoFingerLastY = 0f

    init {
        holder.addCallback(this)
        isFocusable = true
        isClickable = true
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        AetherRuntimeHolder.getMainSlot(context).attachSurface(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        AetherRuntimeHolder.getMainSlot(context).attachSurface(holder.surface)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        AetherRuntimeHolder.getMainSlot(context).detachSurface()
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val slot = AetherRuntimeHolder.getMainSlot(context)
        val w = width.coerceAtLeast(1).toFloat()
        val h = height.coerceAtLeast(1).toFloat()

        if (event.pointerCount >= 2) {
            val avgY = (event.getY(0) + event.getY(1)) * 0.5f
            when (event.actionMasked) {
                MotionEvent.ACTION_POINTER_DOWN -> twoFingerLastY = avgY
                MotionEvent.ACTION_MOVE -> {
                    val dy = (avgY - twoFingerLastY) / 24f
                    twoFingerLastY = avgY
                    if (abs(dy) > 0.01f) {
                        slot.sendMouseScroll(deltaY = dy)
                    }
                }
            }
            return true
        }

        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                parent?.requestDisallowInterceptTouchEvent(true)
                downX = event.x
                downY = event.y
                lastX = event.x
                lastY = event.y
                moved = false
                if (touchMode == "direct") {
                    val (nx, ny) = slot.mapViewportPoint(event.x, event.y, w, h)
                    slot.sendMouseButton(nx, ny, AetherMouseButton.LEFT, true)
                }
            }

            MotionEvent.ACTION_MOVE -> {
                val dx = event.x - lastX
                val dy = event.y - lastY
                lastX = event.x
                lastY = event.y
                if (abs(event.x - downX) > 10f || abs(event.y - downY) > 10f) {
                    moved = true
                }
                if (touchMode == "direct") {
                    val (nx, ny) = slot.mapViewportPoint(event.x, event.y, w, h)
                    slot.sendPointerMove(nx, ny, dx.toInt(), dy.toInt())
                } else {
                    val cur = slot.state.value
                    val nextX = (cur.cursorNormX + dx / w * 1.4f).coerceIn(0f, 1f)
                    val nextY = (cur.cursorNormY + dy / h * 1.4f).coerceIn(0f, 1f)
                    slot.sendPointerMove(nextX, nextY, dx.toInt(), dy.toInt())
                }
            }

            MotionEvent.ACTION_UP -> {
                parent?.requestDisallowInterceptTouchEvent(false)
                if (touchMode == "direct") {
                    val (nx, ny) = slot.mapViewportPoint(event.x, event.y, w, h)
                    slot.sendMouseButton(nx, ny, AetherMouseButton.LEFT, false)
                } else if (!moved) {
                    val cur = slot.state.value
                    slot.sendMouseClick(cur.cursorNormX, cur.cursorNormY, AetherMouseButton.LEFT)
                }
            }

            MotionEvent.ACTION_CANCEL -> {
                parent?.requestDisallowInterceptTouchEvent(false)
                if (touchMode == "direct") {
                    val (nx, ny) = slot.mapViewportPoint(event.x, event.y, w, h)
                    slot.sendMouseButton(nx, ny, AetherMouseButton.LEFT, false)
                }
            }
        }
        return true
    }
}

class AetherVideoSurfaceViewManager : SimpleViewManager<AetherVideoSurfaceView>() {
    companion object {
        const val REACT_CLASS = "AetherVideoSurfaceView"
    }

    override fun getName(): String = REACT_CLASS

    override fun createViewInstance(reactContext: ThemedReactContext): AetherVideoSurfaceView =
        AetherVideoSurfaceView(reactContext)

    @ReactProp(name = "touchMode")
    fun setTouchMode(view: AetherVideoSurfaceView, mode: String?) {
        view.touchMode = if (mode == "direct") "direct" else "trackpad"
    }
}
