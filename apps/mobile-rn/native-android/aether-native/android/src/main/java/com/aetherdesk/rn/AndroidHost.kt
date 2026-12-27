package com.aetherdesk.rn

import android.app.Activity
import android.content.Intent
import android.media.projection.MediaProjectionManager
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import com.aetherdesk.ffi.MobileHostCallback
import com.aetherdesk.ffi.MobileHostSession
import com.aetherdesk.host.AetherAccessibilityService
import com.aetherdesk.host.AetherHostProjectionService as Projection
import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.BaseActivityEventListener
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.WritableMap

/** All transitions, including callbacks from Tokio, are serialized on the UI thread. */
internal class AndroidHost(
    private val context: ReactApplicationContext,
    private val publish: (WritableMap) -> Unit,
) : BaseActivityEventListener() {
    private val main = Handler(Looper.getMainLooper())
    private var requestCode = 0x3A00
    private var active: Share? = null
    @Volatile private var authorized = HostAuthorization()

    private inner class Share(
        var peers: Set<String>,
        @Volatile var grants: HostAuthorization,
        val relayUrl: String,
        val relayToken: String,
        var pending: Promise?,
    ) : MobileHostCallback {
        var session: MobileHostSession? = null
        var pendingPeerId: String? = null
        @Volatile var capturePeerId: String? = null

        fun canInject() = Projection.isProjectionReady && grants == authorized &&
            grants.canControl(capturePeerId, epochSeconds())

        val checkExpiry = object : Runnable {
            override fun run() {
                if (active !== this@Share) return
                applyRemovals(grants)
                if (active === this@Share && grants.hasExpiry(peers)) main.postDelayed(this, 1000)
            }
        }

        fun applyRemovals(next: HostAuthorization) {
            val remaining = next.viewers(epochSeconds())
            if (remaining.isEmpty() || !next.onlyRemovesFrom(grants) || !peers.containsAll(remaining)) {
                stop("配对已失效或权限已变化，请重新共享")
                return
            }
            if (remaining != peers) session?.setAllowedPeers(remaining.toList())
            peers = remaining
            grants = next
        }

        var awaitingConsent = true
        var peer: WritableMap? = null
        var starting = true

        fun dispatch(block: () -> Unit) {
            main.post { if (active === this) block() }
        }

        override fun onStatusChanged(running: Boolean, relayOnline: Boolean, peerName: String?, message: String) {
            dispatch {
                if (!running) {
                    stop(message)
                } else if (starting) {
                    // The first callback precedes binding the Rust endpoint.
                    starting = false
                } else if (peerName == null) {
                    val addresses = pairingAddresses(session?.directAddrs().orEmpty(), lanInterfaces())
                    val status = Arguments.createMap().apply {
                        putString("state", "listening")
                        putBoolean("relay_online", relayOnline)
                        putArray("direct_addrs", Arguments.fromList(addresses))
                    }
                    pending?.resolve(status.copy())
                    pending = null
                    publish(status)
                }
            }
        }

        override fun onPeerConnected(peerId: String, peerName: String, peerOs: String) {
            dispatch {
                pendingPeerId = peerId.trim().lowercase()
                peer = Arguments.createMap().apply {
                    putString("state", "connected")
                    putString("peer_id", peerId)
                    putString("client_name", peerName)
                    putString("client_os", peerOs)
                }
            }
        }

        override fun onCaptureStart(width: UInt, height: UInt, targetFps: UShort, bitrateKbps: UInt) {
            dispatch {
                val id = pendingPeerId
                pendingPeerId = null
                if (grants != authorized || !grants.canView(id, epochSeconds())) {
                    stop("当前设备无权查看屏幕")
                    return@dispatch
                }
                capturePeerId = id
                session?.setInputEnabled(grants.canControl(id, epochSeconds()))
                peer?.let(publish)
                Projection.requestKeyframe()
            }
        }

        override fun onCaptureStop() {
            dispatch {
                capturePeerId = null
                pendingPeerId = null
                session?.setInputEnabled(false)
                cancelGesture()
                peer = null
            }
        }

        override fun onRequestKeyframe() = dispatch { Projection.requestKeyframe() }

        override fun onPointerEvent(kind: String, normX: Float, normY: Float, button: String, pressed: Boolean, deltaY: Float) {
            if (kind == "move") return // Android gestures use button down/up coordinates.
            dispatch {
                if (canInject()) {
                    AetherAccessibilityService.instance?.handlePointerEvent(kind, normX, normY, button, pressed, deltaY)
                }
            }
        }

        override fun onKeyEvent(hidUsage: UShort, pressed: Boolean) {
            dispatch {
                if (canInject()) {
                    AetherAccessibilityService.instance?.handleKeyEvent(hidUsage.toInt(), pressed)
                }
            }
        }
    }

    fun openSettings(promise: Promise) = context.runOnUiQueueThread {
        try {
            val activity = checkNotNull(context.currentActivity) { "请先返回应用" }
            activity.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            promise.resolve(true)
        } catch (e: Exception) {
            promise.reject("ACCESSIBILITY_SETTINGS_ERROR", e)
        }
    }

    fun start(peers: Set<String>, relay: String, token: String, promise: Promise) {
        main.post {
            val snapshot = authorized
            if (active != null || !snapshot.canStart(peers, epochSeconds())) {
                promise.reject("HOST_START_ERROR", "请先添加授权设备或停止已有共享")
                return@post
            }
            val share = Share(peers, snapshot, relay, token, promise)
            active = share
            if (snapshot.hasExpiry(peers)) main.postDelayed(share.checkExpiry, 1000)
            try {
                val activity = checkNotNull(context.currentActivity) { "请先返回应用" }
                val manager = checkNotNull(activity.getSystemService(MediaProjectionManager::class.java))
                requestCode = if (requestCode == 0x3AFF) 0x3A00 else requestCode + 1
                // Gestures target display coordinates, never a different app behind a shared window.
                activity.startActivityForResult(Projection.consentIntent(manager), requestCode)
            } catch (e: Exception) {
                stop(e.message ?: "无法申请屏幕共享")
            }
        }
    }

    override fun onActivityResult(activity: Activity, requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != this.requestCode) return
        val share = active ?: return
        if (!share.awaitingConsent) return
        share.awaitingConsent = false
        if (resultCode != Activity.RESULT_OK || data == null) {
            stop("已取消屏幕共享授权")
            return
        }
        Projection.onProjectionChanged = { width, height ->
            if (active === share) {
                if (width == 0) stop("屏幕共享已结束") else connect(share, width, height)
            }
        }
        try {
            activity.startForegroundService(Intent(activity, Projection::class.java).apply {
                action = Projection.ACTION_START
                putExtra(Projection.EXTRA_RESULT_CODE, resultCode)
                putExtra(Projection.EXTRA_RESULT_DATA, data)
            })
        } catch (e: Exception) {
            stop(e.message ?: "无法启动屏幕共享")
        }
    }

    private fun connect(share: Share, width: Int, height: Int) {
        try {
            val session = AetherRuntimeHolder.getClient(context).core.startHost(
                width.toUInt(), height.toUInt(), share.relayUrl, share.relayToken, share.peers.toList(), share,
            )
            share.session = session
            session.setInputEnabled(false)
            Projection.frameSink = { codec, key, pts, bytes ->
                if (share.grants == authorized && share.grants.canView(share.capturePeerId, epochSeconds())) {
                    session.pushEncodedVideoFrame(codec, key, pts.toULong(), bytes)
                }
            }
        } catch (e: Exception) {
            stop(e.message ?: "启动被控失败")
        }
    }

    fun updatePermissions(grants: HostAuthorization) {
        authorized = grants
        main.post {
            active?.takeIf { it.grants != grants }?.applyRemovals(grants)
        }
    }

    fun shutdown(promise: Promise? = null) {
        main.post {
            stop("屏幕共享已关闭")
            promise?.resolve(stopped())
        }
    }

    private fun stopped() = Arguments.createMap().apply { putString("state", "stopped") }

    private fun cancelGesture() {
        AetherAccessibilityService.instance?.handlePointerEvent("cancel", 0f, 0f, "", false, 0f)
    }

    private fun stop(reason: String) {
        val share = active ?: return
        active = null
        share.capturePeerId = null
        main.removeCallbacks(share.checkExpiry)
        cancelGesture()
        Projection.frameSink = null
        Projection.onProjectionChanged = null
        context.stopService(Intent(context, Projection::class.java))
        share.session?.let {
            it.stop()
            it.close()
        }
        share.pending?.reject("HOST_STOPPED", reason)
        publish(stopped())
    }
}
