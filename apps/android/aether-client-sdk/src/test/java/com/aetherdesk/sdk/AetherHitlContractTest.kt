package com.aetherdesk.sdk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AetherHitlContractTest {
    @Test
    fun errorCodeMappingMatchesFrozenCanonicalTable() {
        val expected = mapOf(
            -32005L to "APPROVAL_REQUIRED",
            -32006L to "APPROVAL_DENIED",
            -32007L to "APPROVAL_EXPIRED",
            -32008L to "AUDIT_SINK_UNAVAILABLE",
            -32009L to "REQUEST_CANCELED_OR_TIMED_OUT",
            -32010L to "UPSTREAM_OR_CALLBACK_ERROR",
            -32011L to "APPROVAL_BYPASS_REJECTED",
        )
        assertEquals(expected.size, AetherHitlErrorCode.entries.size)
        for ((code, name) in expected) {
            val mapped = AetherHitlErrorCode.fromCode(code)
            assertEquals(name, mapped?.canonicalName)
            assertEquals(code, mapped?.code)
        }
        assertNull(AetherHitlErrorCode.fromCode(-32001L))
        assertNull(AetherHitlErrorCode.fromCode(null))
    }

    @Test
    fun frozenTtlQueueAndThreadConstantsMatchContract() {
        assertEquals(2.toUShort(), AetherHitlConstants.AGENT_RPC_V2_VERSION)
        assertEquals(120_000L, AetherHitlConstants.APPROVAL_TTL_T1_T2_MS)
        assertEquals(60_000L, AetherHitlConstants.APPROVAL_TTL_T3_MS)
        assertEquals(15_000L, AetherHitlConstants.APPROVAL_GRANT_TTL_MS)
        assertEquals(8, AetherHitlConstants.MAX_PENDING_APPROVALS_PER_DEVICE)
        assertEquals(512, AetherHitlConstants.AUDIT_PREVIEW_MAX_CHARS)
        assertEquals("aether-mobile-rt", AetherHitlConstants.CALLBACK_THREAD_NAME)
    }
}
