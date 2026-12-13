package com.aetherdesk.sdk

import android.view.Surface
import com.aetherdesk.ffi.MobileDisplayInfo
import com.aetherdesk.ffi.MobileEncodedFrame
import com.aetherdesk.ffi.MobileViewerCallback
import com.aetherdesk.ffi.MobileViewerConnectInfo
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AetherStreamStateTest {
    @Test
    fun computesAspectRatioAndConnectionFlag() {
        val idle = AetherStreamState(slotId = "win-1", displayWidth = 2560, displayHeight = 1440)
        assertFalse(idle.isConnected)
        assertEquals(2560f / 1440f, idle.aspectRatio, 0.0001f)

        val connected = idle.copy(connectionState = AetherConnectionState.CONNECTED)
        assertTrue(connected.isConnected)
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsBlankHostIdInConnectTarget() {
        AetherConnectTarget(hostId = "   ")
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsOutOfRangeFpsInConnectTarget() {
        AetherConnectTarget(hostId = "peer-123", targetFps = 0)
    }

    @Test
    fun encodesPrimaryAndBackupRelaysInPriorityOrderWithTokenInheritance() {
        val shared = AetherConnectTarget(
            hostId = "peer-123",
            relayUrl = "https://primary.example.com",
            relayToken = "shared-tok",
            backupRelayUrls = listOf("https://backup.example.com", "https://primary.example.com"),
        )
        assertEquals(
            "https://primary.example.com,https://backup.example.com",
            shared.effectiveRelayUrlSpec(),
        )
        assertEquals("shared-tok", shared.effectiveRelayTokenSpec())

        val distinct = AetherConnectTarget(
            hostId = "peer-123",
            relayUrl = "https://primary.example.com",
            relayToken = "tok-primary",
            backupRelayUrls = listOf("https://backup1.example.com", "https://backup2.example.com"),
            backupRelayTokens = listOf("tok-backup1", ""),
        )
        assertEquals(
            "tok-primary,tok-backup1,tok-primary",
            distinct.effectiveRelayTokenSpec(),
        )

        // Duplicate, blank, case-variant, blank-primary, and multi-URL primary alignment.
        val dupAndBlank = AetherConnectTarget(
            hostId = "peer-123",
            relayUrl = "https://primary.example.com",
            relayToken = "tok-p",
            backupRelayUrls = listOf("https://PRIMARY.example.com", "", "https://backup.example.com"),
            backupRelayTokens = listOf("tok-dup", "tok-empty", "tok-b"),
        )
        assertEquals(
            "https://primary.example.com,https://backup.example.com",
            dupAndBlank.effectiveRelayUrlSpec(),
        )
        assertEquals("tok-p,tok-b", dupAndBlank.effectiveRelayTokenSpec())

        val blankPrimary = AetherConnectTarget(
            hostId = "peer-123",
            relayUrl = "",
            relayToken = "",
            backupRelayUrls = listOf("https://b1.example.com", "https://b2.example.com"),
            backupRelayTokens = listOf("t1", "t2"),
        )
        assertEquals("https://b1.example.com,https://b2.example.com", blankPrimary.effectiveRelayUrlSpec())
        assertEquals("t1,t2", blankPrimary.effectiveRelayTokenSpec())

        val multiPrimary = AetherConnectTarget(
            hostId = "peer-123",
            relayUrl = "https://p.example.com,https://b1.example.com",
            relayToken = "tok-p",
            backupRelayUrls = listOf("https://b2.example.com"),
            backupRelayTokens = listOf("tok-b2"),
        )
        assertEquals(
            "https://p.example.com,https://b1.example.com,https://b2.example.com",
            multiPrimary.effectiveRelayUrlSpec(),
        )
        assertEquals("tok-p,tok-p,tok-b2", multiPrimary.effectiveRelayTokenSpec())
    }

    private class FakeSession : SlotViewerSession {
        var disconnected = false
        val keys = mutableListOf<Pair<UShort, Boolean>>()
        val clipboard = mutableListOf<String>()
        val selectedDisplays = mutableListOf<UInt>()
        val keyframes = mutableListOf<UInt>()
        val privacyCalls = mutableListOf<Boolean>()

        override fun disconnect() { disconnected = true }
        override fun sendPointerMove(displayId: UInt, x: Float, y: Float, dx: Short, dy: Short) {}
        override fun sendMouseButton(displayId: UInt, x: Float, y: Float, button: String, pressed: Boolean) {}
        override fun sendMouseWheel(displayId: UInt, x: Float, y: Float, deltaX: Float, deltaY: Float) {}
        override fun sendKey(hidUsage: UShort, pressed: Boolean) { keys.add(hidUsage to pressed) }
        override fun sendShortcutSequence(hidUsages: List<UShort>) {}
        override fun sendSystemShortcut(name: String) {}
        override fun sendClipboardText(text: String) { clipboard.add(text) }
        override fun selectDisplay(displayId: UInt) { selectedDisplays.add(displayId) }
        override fun updateQuality(qualityPreset: String, targetFps: UShort) {}
        override fun setViewOnly(viewOnly: Boolean) {}
        override fun setPrivacyScreen(enabled: Boolean) { privacyCalls.add(enabled) }
        override fun requestKeyframe(displayId: UInt) { keyframes.add(displayId) }
        override fun sendPowerAction(action: String) {}
    }

    private class FakeVideoSink : SlotVideoSink {
        var frameCount = 0
        var resetCount = 0
        var released = false
        override fun attachSurface(newSurface: Surface?, width: Int, height: Int, codecName: String) {}
        override fun detachSurface() {}
        override fun resetCodec() { resetCount += 1 }
        override fun submitFrame(codecName: String, isKeyframe: Boolean, timestampUs: Long, annexB: ByteArray) {
            frameCount += 1
        }
        override fun release() { released = true }
    }

    private class FakeCore(
        private val onDial: ((MobileViewerCallback, FakeSession) -> Unit)? = null,
    ) : SlotViewerCore {
        val callbacks = mutableListOf<MobileViewerCallback>()
        val sessions = mutableListOf<FakeSession>()
        override fun connectViewer(
            hostId: String,
            directAddr: String,
            relayUrl: String,
            relayToken: String,
            qualityPreset: String,
            targetFps: UShort,
            viewOnly: Boolean,
            callback: MobileViewerCallback,
        ): SlotViewerSession {
            val s = FakeSession()
            callbacks.add(callback)
            sessions.add(s)
            onDial?.invoke(callback, s)
            return s
        }
    }

    private fun fakeFrame(id: UInt = 1u) = MobileEncodedFrame(
        frameId = id,
        displayId = 0u,
        codec = "h264",
        isKeyframe = true,
        timestampUs = 1000uL,
        payload = byteArrayOf(0, 0, 0, 1, 0x65),
    )

    @Test
    fun reconnectSuppressesStaleCallbacksInBothOrders() {
        val core = FakeCore()
        val sink = FakeVideoSink()
        val slot = AetherStreamSlot("win-1", core, sink, Dispatchers.Unconfined)

        // Order 1: B, B, A -> counts reach 1, then 2, and stay 2 after stale A callback.
        slot.connect(AetherConnectTarget(hostId = "host-A"))
        val cbA = core.callbacks[0]
        slot.connect(AetherConnectTarget(hostId = "host-B"))
        val cbB = core.callbacks[1]

        cbB.onVideoFrame(fakeFrame(1u))
        assertEquals(1, sink.frameCount)
        cbB.onVideoFrame(fakeFrame(2u))
        assertEquals(2, sink.frameCount)
        cbA.onVideoFrame(fakeFrame(99u))
        cbA.onDisconnected("stale A")
        assertEquals(2, sink.frameCount)
        assertEquals("host-B", slot.state.value.hostId)

        // Order 2: A, B, B -> counts stay 0 on stale A, then reach 1 and 2 on B.
        sink.frameCount = 0
        slot.connect(AetherConnectTarget(hostId = "host-A2"))
        val cbA2 = core.callbacks[2]
        slot.connect(AetherConnectTarget(hostId = "host-B2"))
        val cbB2 = core.callbacks[3]

        cbA2.onVideoFrame(fakeFrame(88u))
        assertEquals(0, sink.frameCount)
        cbB2.onVideoFrame(fakeFrame(3u))
        assertEquals(1, sink.frameCount)
        cbB2.onVideoFrame(fakeFrame(4u))
        assertEquals(2, sink.frameCount)
    }

    @Test
    fun startupSyncCallbacksDisconnectInputStopAndCrlfHandling() {
        val displays = listOf(
            MobileDisplayInfo(0u, "Main", 1920u, 1080u, 60u, true, false),
            MobileDisplayInfo(1u, "Side", 2560u, 1440u, 60u, false, false),
        )
        val info = MobileViewerConnectInfo("HostSync", "host-sync", "windows", "h264", 8u, 1920u, 1080u, displays)

        // 1. Synchronous onConnected before connectViewer returns replays selectDisplay/privacy/keyframe.
        val coreSync = FakeCore { cb, _ -> cb.onConnected(info) }
        val sink = FakeVideoSink()
        val slot = AetherStreamSlot("win-sync", coreSync, sink, Dispatchers.Unconfined)
        slot.connect(AetherConnectTarget(hostId = "host-sync", initialDisplayId = 1u, privacyScreenOverride = true))
        val sess = coreSync.sessions[0]
        assertEquals(listOf(1u), sess.selectedDisplays)
        assertEquals(listOf(true), sess.privacyCalls)
        assertEquals(listOf(1u), sess.keyframes)
        assertEquals(2560, slot.state.value.displayWidth)

        // Removing active display updates activeDisplayId and requests keyframe for remaining display.
        coreSync.callbacks[0].onDisplaysUpdated(listOf(displays[0]))
        assertEquals(0u, slot.state.value.activeDisplayId)
        assertEquals(0u, sess.keyframes.last())

        // CRLF sends a single Return keystroke (0x28), not two.
        assertTrue(slot.sendText("a\r\nb"))
        assertEquals(1, sess.keys.count { it == (0x28.toUShort() to true) })

        // Disconnect stops input immediately and resets codec.
        val resetsBefore = sink.resetCount
        slot.disconnect()
        val keysBefore = sess.keys.size
        slot.sendHidKey(0x04u, true)
        assertFalse(slot.sendText("x"))
        assertEquals(keysBefore, sess.keys.size)
        assertTrue(sess.disconnected)
        assertTrue(sink.resetCount > resetsBefore)

        // 2. Synchronous onDisconnected before connectViewer returns immediately disconnects session.
        val coreDead = FakeCore { cb, _ -> cb.onDisconnected("rejected") }
        val slotDead = AetherStreamSlot("win-dead", coreDead, FakeVideoSink(), Dispatchers.Unconfined)
        slotDead.connect(AetherConnectTarget(hostId = "host-dead"))
        assertTrue(coreDead.sessions[0].disconnected)
        assertEquals(AetherConnectionState.DISCONNECTED, slotDead.state.value.connectionState)
        assertFalse(slotDead.sendText("blocked"))

        // 3. viewOnly blocks clipboard fallback in sendText.
        val coreVo = FakeCore()
        val slotVo = AetherStreamSlot("win-vo", coreVo, FakeVideoSink(), Dispatchers.Unconfined)
        slotVo.connect(AetherConnectTarget(hostId = "host-vo", viewOnly = true))
        assertFalse(slotVo.sendText("中文"))
        assertTrue(coreVo.sessions[0].clipboard.isEmpty())
    }
}
