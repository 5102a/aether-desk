package com.aetherdesk.video

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer

/**
 * Hardware-accelerated low-latency H.264 / HEVC Annex-B decoder backed by Android `MediaCodec`,
 * rendering directly onto a GPU `Surface` (SurfaceView) with zero CPU color conversion.
 */
class HardwareVideoDecoder {
    companion object {
        private const val TAG = "AetherVideoDecoder"
    }

    private val lock = Any()
    private var codec: MediaCodec? = null
    private var surface: Surface? = null
    private var currentMime: String = MediaFormat.MIMETYPE_VIDEO_AVC
    private var currentWidth: Int = 1920
    private var currentHeight: Int = 1080
    private var awaitingKeyframe: Boolean = true
    private var started: Boolean = false
    private val bufferInfo = MediaCodec.BufferInfo()

    fun attachSurface(newSurface: Surface?, width: Int, height: Int, codecName: String) {
        synchronized(lock) {
            surface = newSurface
            currentWidth = width.coerceAtLeast(320)
            currentHeight = height.coerceAtLeast(240)
            currentMime = mimeFor(codecName)
            releaseCodecLocked()
            if (newSurface != null && newSurface.isValid) {
                initCodecLocked(newSurface)
            }
        }
    }

    fun detachSurface() {
        synchronized(lock) {
            surface = null
            releaseCodecLocked()
        }
    }

    /**
     * Stop and release the active `MediaCodec` instance while retaining the currently attached
     * [Surface] reference so idle/disconnected slots do not hold scarce hardware decoder slots.
     */
    fun resetCodec() {
        synchronized(lock) {
            releaseCodecLocked()
        }
    }

    fun submitFrame(codecName: String, isKeyframe: Boolean, timestampUs: Long, annexB: ByteArray) {
        if (annexB.isEmpty()) return
        synchronized(lock) {
            val surf = surface ?: return
            if (!surf.isValid) return

            val targetMime = mimeFor(codecName)
            if (codec == null || targetMime != currentMime) {
                currentMime = targetMime
                releaseCodecLocked()
                initCodecLocked(surf)
            }
            val mc = codec ?: return
            if (!started) return

            if (awaitingKeyframe && !isKeyframe) {
                return
            }
            if (isKeyframe) {
                awaitingKeyframe = false
            }

            try {
                val inputIndex = mc.dequeueInputBuffer(8_000L)
                if (inputIndex >= 0) {
                    val inputBuf: ByteBuffer? = mc.getInputBuffer(inputIndex)
                    if (inputBuf != null) {
                        inputBuf.clear()
                        if (annexB.size <= inputBuf.capacity()) {
                            inputBuf.put(annexB)
                            val flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                            mc.queueInputBuffer(inputIndex, 0, annexB.size, timestampUs, flags)
                        } else {
                            mc.queueInputBuffer(inputIndex, 0, 0, timestampUs, 0)
                        }
                    }
                }
                drainOutputLocked(mc)
            } catch (e: Exception) {
                Log.w(TAG, "MediaCodec decode error, resetting decoder: ${e.message}")
                releaseCodecLocked()
                initCodecLocked(surf)
            }
        }
    }

    fun release() {
        synchronized(lock) {
            surface = null
            releaseCodecLocked()
        }
    }

    private fun mimeFor(codecName: String): String =
        if (codecName.equals("hevc", ignoreCase = true) || codecName.equals("h265", ignoreCase = true)) {
            MediaFormat.MIMETYPE_VIDEO_HEVC
        } else {
            MediaFormat.MIMETYPE_VIDEO_AVC
        }

    private fun initCodecLocked(surf: Surface) {
        try {
            val format = MediaFormat.createVideoFormat(currentMime, currentWidth, currentHeight)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            format.setInteger(MediaFormat.KEY_PRIORITY, 0) // real-time priority
            val mc = MediaCodec.createDecoderByType(currentMime)
            // Assign immediately so `releaseCodecLocked()` always releases `mc` if `configure()` or `start()` throws.
            codec = mc
            mc.configure(format, surf, null, 0)
            mc.start()
            started = true
            awaitingKeyframe = true
            Log.i(TAG, "Started MediaCodec $currentMime (${currentWidth}x${currentHeight})")
        } catch (e: Exception) {
            Log.e(TAG, "Failed starting MediaCodec $currentMime: ${e.message}")
            releaseCodecLocked()
        }
    }

    private fun drainOutputLocked(mc: MediaCodec) {
        while (true) {
            val outIndex = mc.dequeueOutputBuffer(bufferInfo, 0L)
            when {
                outIndex >= 0 -> {
                    mc.releaseOutputBuffer(outIndex, true)
                }
                outIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val fmt = mc.outputFormat
                    Log.i(TAG, "Decoder output format changed: $fmt")
                }
                else -> break
            }
        }
    }

    private fun releaseCodecLocked() {
        started = false
        awaitingKeyframe = true
        val mc = codec
        codec = null
        if (mc != null) {
            try {
                mc.stop()
            } catch (_: Exception) {
            }
            try {
                mc.release()
            } catch (_: Exception) {
            }
        }
    }
}
