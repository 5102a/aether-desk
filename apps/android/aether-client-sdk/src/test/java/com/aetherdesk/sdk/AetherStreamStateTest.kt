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
            "tok-primary,tok-backup1,",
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
        var failKeyframe = false
        var afterPress: (() -> Unit)? = null
        val buttons = mutableListOf<Boolean>()
        val power = mutableListOf<String>()
        val viewOnlyCalls = mutableListOf<Boolean>()
        val keys = mutableListOf<Pair<UShort, Boolean>>()
        val clipboard = mutableListOf<String>()
        val selectedDisplays = mutableListOf<UInt>()
        val keyframes = mutableListOf<UInt>()
        val privacyCalls = mutableListOf<Boolean>()

        override fun disconnect() { disconnected = true }
        override fun sendPointerMove(displayId: UInt, x: Float, y: Float, dx: Short, dy: Short) {}
        override fun sendMouseButton(displayId: UInt, x: Float, y: Float, button: String, pressed: Boolean) { buttons.add(pressed); if (pressed) afterPress?.invoke() }
        override fun sendMouseWheel(displayId: UInt, x: Float, y: Float, deltaX: Float, deltaY: Float) {}
        override fun sendKey(hidUsage: UShort, pressed: Boolean) { keys.add(hidUsage to pressed); if (pressed) afterPress?.invoke() }
        override fun sendShortcutSequence(hidUsages: List<UShort>) {}
        override fun sendSystemShortcut(name: String) {}
        override fun sendClipboardText(text: String) { clipboard.add(text) }
        override fun selectDisplay(displayId: UInt) { selectedDisplays.add(displayId) }
        override fun updateQuality(qualityPreset: String, targetFps: UShort) {}
        override fun setViewOnly(viewOnly: Boolean) { viewOnlyCalls.add(viewOnly) }
        override fun setPrivacyScreen(enabled: Boolean) { privacyCalls.add(enabled) }
        override fun requestKeyframe(displayId: UInt) { check(!failKeyframe); keyframes.add(displayId) }
        override fun sendPowerAction(action: String) { power.add(action) }
    }

    private class FakeVideoSink : SlotVideoSink {
        var frameCount = 0
        var resetCount = 0
        var releaseCount = 0
        override fun attachSurface(newSurface: Surface?, width: Int, height: Int, codecName: String) {}
        override fun detachSurface() {}
        override fun resetCodec() { resetCount += 1 }
        override fun submitFrame(codecName: String, isKeyframe: Boolean, timestampUs: Long, annexB: ByteArray) {
            frameCount += 1
        }
        override fun release() { releaseCount += 1 }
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

    @Test
    fun relayCredentialsStayPairedAcrossCrLfAndDeduplication() {
        val target = AetherConnectTarget(
            hostId = "host",
            relayUrl = "https://p\r\nhttps://P\r\nhttps://b",
            relayToken = "primary\r\nduplicate\r\nbackup",
        )
        assertEquals("https://p,https://b", target.effectiveRelayUrlSpec())
        assertEquals("primary,backup", target.effectiveRelayTokenSpec())
        assertFalse(target.toString().contains("primary"))
        assertFalse(target.copy(backupRelayTokens = listOf("secret")).toString().contains("secret"))
        assertEquals("", AetherConnectTarget("host", relayToken = "unbound").effectiveRelayTokenSpec())
    }

    @Test
    fun caseSensitiveRelayPathsAndQueriesKeepTheirOwnCredentials() {
        val target = AetherConnectTarget(
            hostId = "host",
            relayUrl = "HTTPS://Relay.example:8443/A,https://relay.example:8443/A,https://relay.example:8443/a",
            relayToken = "upper,duplicate,lower",
            backupRelayUrls = listOf("https://relay.example?route=A", "https://RELAY.example?route=a"),
            backupRelayTokens = listOf("first", "second"),
        )
        val urls = "HTTPS://Relay.example:8443/A,https://relay.example:8443/a," +
            "https://relay.example?route=A,https://RELAY.example?route=a"
        assertEquals(urls, target.effectiveRelayUrlSpec())
        assertEquals("upper,lower,first,second", target.effectiveRelayTokenSpec())
    }

    @Test
    fun caseDistinctBackupsPreserveSharedPrimariesAndEmptySlots() {
        val target = AetherConnectTarget(
            "host", relayUrl = "https://a/A,https://a/a", relayToken = "p",
            backupRelayUrls = listOf("https://A/a", "https://a/B", "https://a/b"),
            backupRelayTokens = listOf("duplicate", "b"),
        )
        assertEquals("https://a/A,https://a/a,https://a/B,https://a/b", target.effectiveRelayUrlSpec())
        assertEquals("p,p,b,", target.effectiveRelayTokenSpec())
    }

    @Test
    fun rustWhitespaceCannotBindOrForwardAnOrphanCredential() {
        val empty = AetherConnectTarget(
            "host", relayUrl = " \u0085\u00a0", relayToken = "private",
            backupRelayUrls = listOf("\u0085https://backup\u0085"),
        )
        assertEquals("https://backup", empty.effectiveRelayUrlSpec())
        assertEquals("", empty.effectiveRelayTokenSpec())
        val bound = empty.copy(
            relayUrl = "\u0085https://primary\u0085", relayToken = "\u0085p\u0085",
            backupRelayTokens = listOf("\u0085b\u0085"),
        )
        assertEquals("https://primary,https://backup", bound.effectiveRelayUrlSpec())
        assertEquals("p,b", bound.effectiveRelayTokenSpec())
        assertEquals("\u001cp,b", bound.copy(relayToken = "\u001cp").effectiveRelayTokenSpec())
    }

    @Test
    fun unboundTokensDoNotFollowBackupOrEmptyUrlSlots() {
        val target = AetherConnectTarget(
            "host", relayToken = "unbound", backupRelayUrls = listOf("https://b"),
        )
        assertEquals("", target.effectiveRelayTokenSpec())
        val multi = target.copy(relayUrl = "https://a,,https://c", relayToken = "a,unused,c")
        assertEquals("a,c,", multi.effectiveRelayTokenSpec())
        val anonymous = target.copy(relayUrl = "https://a", relayToken = "", backupRelayTokens = listOf("b"))
        assertEquals(",b", anonymous.effectiveRelayTokenSpec())
    }

    @Test
    fun explicitPrimarySlotsNeverFillBlanksOrShortLists() {
        val target = AetherConnectTarget("host", relayUrl = "https://a,https://b,https://c")
        for ((raw, expected) in listOf(
            "p,,c" to "p,,c",
            "p;b" to "p,b,",
            "\r\nb\r\nc" to ",b,c",
            "p\r\n" to "p,,",
            "p,p,p" to "p,p,p",
        )) {
            assertEquals(expected, target.copy(relayToken = raw).effectiveRelayTokenSpec())
        }
        val leading = target.copy(relayUrl = "\r\nhttps://b\r\nhttps://c", relayToken = "unused,b,c")
        assertEquals("b,c", leading.effectiveRelayTokenSpec())
    }

    @Test
    fun backupSlotsShareOnlyWhenNoBackupTokensAreSpecified() {
        val target = AetherConnectTarget(
            "host", relayUrl = "https://a,https://b", relayToken = "p",
            backupRelayUrls = listOf("https://c", "https://d"),
        )
        assertEquals("p", target.effectiveRelayTokenSpec())
        assertEquals("p,p,c,", target.copy(backupRelayTokens = listOf("c")).effectiveRelayTokenSpec())
        assertEquals("p,p,,d", target.copy(backupRelayTokens = listOf("", "d")).effectiveRelayTokenSpec())
        assertEquals("p,b,,", target.copy(relayToken = "p,b").effectiveRelayTokenSpec())
        assertEquals("c,", target.copy(relayUrl = "", backupRelayTokens = listOf("c", "")).effectiveRelayTokenSpec())
    }

    @Test
    fun rejectsDelimitedBackupEntriesThatWouldShiftCredentials() {
        val target = AetherConnectTarget("host", relayUrl = "https://p", relayToken = "primary")
        for (invalid in listOf(
            target.copy(relayToken = "one,two"),
            target.copy(backupRelayUrls = listOf("https://a,https://b")),
            target.copy(backupRelayUrls = listOf("https://a"), backupRelayTokens = listOf("a;b")),
            target.copy(backupRelayUrls = listOf("https://a"), backupRelayTokens = listOf("a", "b")),
        )) {
            org.junit.Assert.assertThrows(IllegalArgumentException::class.java) {
                invalid.effectiveRelayTokenSpec()
            }
        }
    }

    private fun connected() = MobileViewerConnectInfo(
        "Host", "host", "windows", "h264", 8u, 1920u, 1080u, emptyList(),
    )

    @Test
    fun inputWaitsForHandshakeAndRespectsViewOnlyChangedDuringDial() {
        lateinit var slot: AetherStreamSlot
        val core = FakeCore { _, _ -> slot.setViewOnly(true) }
        slot = AetherStreamSlot("slot", core, FakeVideoSink(), Dispatchers.Unconfined)
        slot.connect(AetherConnectTarget("host"))
        val s = core.sessions.single()
        slot.sendHidKey(4u, true)
        assertTrue(s.keys.isEmpty())
        core.callbacks.single().onConnected(connected())
        assertEquals(listOf(true), s.viewOnlyCalls)
        slot.sendClipboardText("blocked")
        slot.sendMouseClick(0f, 0f)
        slot.sendPowerAction("lock")
        slot.sendHidKey(4u, true)
        assertTrue(s.clipboard.isEmpty() && s.buttons.isEmpty() && s.power.isEmpty() && s.keys.isEmpty())
        slot.setViewOnly(false)
        slot.sendMouseClick(0f, 0f)
        assertEquals(listOf(true, false), s.buttons)
        slot.release()
    }

    @Test
    fun staleClickAndTextCannotContinueAfterSessionChanges() {
        val core = FakeCore { cb, _ -> cb.onConnected(connected()) }
        val slot = AetherStreamSlot("slot", core, FakeVideoSink(), Dispatchers.Unconfined)
        slot.connect(AetherConnectTarget("first"))
        val first = core.sessions.single()
        first.afterPress = { slot.connect(AetherConnectTarget("second")) }
        slot.sendMouseClick(0f, 0f)
        val second = core.sessions.last()
        assertTrue(first.disconnected)
        assertTrue(second.buttons.isEmpty())
        second.afterPress = { slot.disconnect() }
        assertFalse(slot.sendText("ab"))
        assertEquals(1, second.keys.size)
        slot.release()
    }

    @Test
    fun failedInitialCommandsCloseOpenedSessionAndResetDecoder() {
        val core = FakeCore { cb, s ->
            s.failKeyframe = true
            cb.onConnected(connected())
        }
        val sink = FakeVideoSink()
        val slot = AetherStreamSlot("slot", core, sink, Dispatchers.Unconfined)
        slot.connect(AetherConnectTarget("host"))
        assertEquals(AetherConnectionState.ERROR, slot.state.value.connectionState)
        assertTrue(core.sessions.single().disconnected)
        assertEquals(2, sink.resetCount)
        slot.release()
        slot.release()
        slot.disconnect()
        assertEquals(1, sink.releaseCount)
        assertEquals(2, sink.resetCount)
    }
}
