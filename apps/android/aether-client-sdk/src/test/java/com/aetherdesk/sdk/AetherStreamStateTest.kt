package com.aetherdesk.sdk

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
    }
}
