package com.aetherdesk.host

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.media.projection.MediaProjectionConfig
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.Display
import android.view.Surface
import android.widget.Toast
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Foreground service hosting Android `MediaProjection -> VirtualDisplay -> Hardware MediaCodec (H.264)`
 * screen capture for PC-to-Android remote control.
 */
class AetherHostProjectionService : Service(), DisplayManager.DisplayListener {
    companion object {
        private const val TAG = "AetherHostProjection"
        private const val CHANNEL_ID = "aether_host_projection"
        private const val NOTIF_ID = 4090

        const val ACTION_START = "com.aetherdesk.host.START_PROJECTION"
        const val ACTION_STOP = "com.aetherdesk.host.STOP_PROJECTION"
        const val EXTRA_RESULT_CODE = "result_code"
        const val EXTRA_RESULT_DATA = "result_data"

        @Volatile
        var frameSink: ((codec: String, isKeyframe: Boolean, timestampUs: Long, bytes: ByteArray) -> Unit)? = null

        @Volatile
        var isProjectionReady: Boolean = false
            private set

        @Volatile
        var onProjectionChanged: ((width: Int, height: Int) -> Unit)? = null

        @Volatile
        private var instance: AetherHostProjectionService? = null

        fun consentIntent(manager: MediaProjectionManager): Intent =
            if (Build.VERSION.SDK_INT >= 34) {
                manager.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
            } else {
                manager.createScreenCaptureIntent()
            }

        @Suppress("DEPRECATION")
        internal fun displayGeometry(context: Context): CaptureGeometry {
            // Window metrics from the activity can refer to only one half of split screen.
            val display = checkNotNull(context.getSystemService(DisplayManager::class.java)
                ?.getDisplay(Display.DEFAULT_DISPLAY))
            val size = Point()
            display.getRealSize(size)
            return CaptureGeometry(size.x, size.y, display.rotation)
        }

        internal fun inputGeometry(): CaptureGeometry? {
            val service = instance ?: return null
            val geometry = service.geometry ?: return null
            if (!isProjectionReady || !service.fullDisplayConfirmed) return null
            return geometry.takeIf { service.matchesDisplay() }
        }

        fun requestKeyframe() {
            instance?.forceSyncFrame()
        }
    }

    @Volatile private var geometry: CaptureGeometry? = null
    @Volatile private var fullDisplayConfirmed = false
    private val displays by lazy { getSystemService(Context.DISPLAY_SERVICE) as DisplayManager }

    private fun matchesDisplay() = runCatching { displayGeometry(this) == geometry }.getOrDefault(false)

    override fun onDisplayAdded(displayId: Int) = Unit
    override fun onDisplayRemoved(displayId: Int) = onDisplayChanged(displayId)

    override fun onDisplayChanged(displayId: Int) {
        if (displayId == Display.DEFAULT_DISPLAY && geometry != null && !matchesDisplay()) {
            endForDisplayChange()
        }
    }

    private fun endForDisplayChange() {
        endSharing()
        Toast.makeText(this, "屏幕方向或共享区域已变化，请重新共享屏幕", Toast.LENGTH_LONG).show()
    }

    private var projection: MediaProjection? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var encoder: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var drainThread: Thread? = null
    private val running = AtomicBoolean(false)
    @Volatile
    private var cachedConfigNalus: ByteArray? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        instance = this
        when (intent?.action) {
            ACTION_STOP -> {
                endSharing()
                return START_NOT_STICKY
            }
            ACTION_START -> try {
                ensureNotificationChannel()
                val notif = buildNotification()
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    startForeground(
                        NOTIF_ID,
                        notif,
                        android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                    )
                } else {
                    startForeground(NOTIF_ID, notif)
                }

                val resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
                @Suppress("DEPRECATION")
                val data = intent.getParcelableExtra<Intent>(EXTRA_RESULT_DATA)
                if (resultCode == Activity.RESULT_OK && data != null) {
                    startCapture(resultCode, data)
                } else {
                    error("Missing MediaProjection grant data")
                }
            } catch (e: Exception) {
                Log.e(TAG, "Unable to start projection", e)
                endSharing()
            }
        }
        return START_NOT_STICKY
    }

    private fun endSharing() {
        stopCapture()
        onProjectionChanged?.invoke(0, 0)
        stopSelf()
    }

    override fun onDestroy() {
        val wasReady = isProjectionReady
        stopCapture()
        if (wasReady) onProjectionChanged?.invoke(0, 0)
        if (instance === this) instance = null
        super.onDestroy()
    }

    fun forceSyncFrame() {
        val enc = encoder ?: return
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            enc.setParameters(params)
        } catch (e: Exception) {
            Log.w(TAG, "Failed requesting H.264 IDR sync frame: ${e.message}")
        }
    }

    private fun startCapture(resultCode: Int, data: Intent) {
        stopCapture()
        try {
            val mgr = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
            val mp = mgr.getMediaProjection(resultCode, data)
                ?: throw IllegalStateException("getMediaProjection returned null")
            projection = mp

            val screen = displayGeometry(this)
            geometry = screen
            fullDisplayConfirmed = Build.VERSION.SDK_INT < 34
            displays.registerDisplayListener(this, Handler(Looper.getMainLooper()))
            val w = screen.encodedWidth
            val h = screen.encodedHeight

            val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
                setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
                setInteger(MediaFormat.KEY_BIT_RATE, 4_000_000)
                setInteger(MediaFormat.KEY_FRAME_RATE, 30)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
                setInteger(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 66_000)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
            }

            val mc = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            encoder = mc
            mc.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            val surf = mc.createInputSurface()
            inputSurface = surf
            mc.start()
            running.set(true)

            mp.registerCallback(object : MediaProjection.Callback() {
                override fun onCapturedContentResize(width: Int, height: Int) {
                    if (projection !== mp) return
                    if (!screen.matchesContent(width, height) || !matchesDisplay()) {
                        endForDisplayChange()
                    } else {
                        fullDisplayConfirmed = true
                    }
                }

                override fun onStop() {
                    Log.i(TAG, "MediaProjection stopped by system")
                    if (projection === mp) endSharing()
                }
            }, Handler(Looper.getMainLooper()))

            virtualDisplay = mp.createVirtualDisplay(
                "AetherDeskHost",
                w,
                h,
                resources.displayMetrics.densityDpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                surf,
                null,
                null,
            )

            checkNotNull(virtualDisplay)
            isProjectionReady = true
            drainThread = Thread({ drainEncoderLoop(mc) }, "aether-host-h264-enc").apply { start() }
            onProjectionChanged?.invoke(w, h)
            Log.i(TAG, "Started Android MediaProjection H.264 encoder ${w}x${h}@30fps")
        } catch (e: Exception) {
            Log.e(TAG, "Failed starting Android screen capture: ${e.message}", e)
            endSharing()
        }
    }

    private fun drainEncoderLoop(mc: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            try {
                val outIdx = mc.dequeueOutputBuffer(info, 25_000L)
                if (outIdx >= 0) {
                    val buf = mc.getOutputBuffer(outIdx)
                    if (buf != null && info.size > 0) {
                        buf.position(info.offset)
                        buf.limit(info.offset + info.size)
                        val chunk = ByteArray(info.size)
                        buf.get(chunk)

                        val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                        val isKey = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                        if (isConfig) {
                            cachedConfigNalus = chunk
                        } else {
                            val payload = if (isKey) {
                                val cfg = cachedConfigNalus
                                if (cfg != null) cfg + chunk else chunk
                            } else {
                                chunk
                            }
                            frameSink?.invoke("h264", isKey, info.presentationTimeUs, payload)
                        }
                    }
                    mc.releaseOutputBuffer(outIdx, false)
                }
            } catch (e: Exception) {
                if (running.get()) {
                    Log.w(TAG, "Encoder drain error: ${e.message}")
                    Handler(Looper.getMainLooper()).post { if (encoder === mc) endSharing() }
                }
                break
            }
        }
    }

    private fun stopCapture() {
        running.set(false)
        isProjectionReady = false
        fullDisplayConfirmed = false
        geometry = null
        displays.unregisterDisplayListener(this)
        AetherAccessibilityService.instance?.handlePointerEvent("cancel", 0f, 0f, "", false, 0f)
        cachedConfigNalus = null
        try { drainThread?.join(400) } catch (_: Exception) {}
        drainThread = null
        try { virtualDisplay?.release() } catch (_: Exception) {}
        virtualDisplay = null
        try { encoder?.stop() } catch (_: Exception) {}
        try { encoder?.release() } catch (_: Exception) {}
        encoder = null
        try { inputSurface?.release() } catch (_: Exception) {}
        inputSurface = null
        try { projection?.stop() } catch (_: Exception) {}
        projection = null
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            val ch = NotificationChannel(
                CHANNEL_ID,
                "AetherDesk 屏幕被控服务",
                NotificationManager.IMPORTANCE_LOW,
            )
            nm.createNotificationChannel(ch)
        }
    }

    private fun buildNotification(): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        val stop = PendingIntent.getService(this, 0,
            Intent(this, AetherHostProjectionService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        return builder
            .setContentTitle("AetherDesk 正在共享屏幕")
            .setContentText("已授权的设备可查看屏幕，开启无障碍后可操作本机")
            .setSmallIcon(android.R.drawable.ic_menu_view)
            .addAction(Notification.Action.Builder(null, "停止共享", stop).build())
            .setOngoing(true)
            .build()
    }
}
