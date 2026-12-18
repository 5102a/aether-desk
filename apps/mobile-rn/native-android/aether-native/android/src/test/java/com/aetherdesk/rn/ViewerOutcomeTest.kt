package com.aetherdesk.rn

import com.aetherdesk.sdk.AetherConnectionState
import com.aetherdesk.sdk.AetherStreamState
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class ViewerOutcomeTest {
    @Test fun preservesImmediateFailureAndIgnoresOtherHosts() = runBlocking {
        val failure = AetherStreamState("main", "new", AetherConnectionState.DISCONNECTED, lastError = "refused")
        val stale = failure.copy(hostId = "old", connectionState = AetherConnectionState.CONNECTED)
        assertEquals(failure, awaitViewerOutcome(flowOf(stale, failure), "new"))
        val ready = stale.copy(hostId = "new")
        assertEquals(ready, awaitViewerOutcome(flowOf(ready.copy(connectionState = AetherConnectionState.CONNECTING), ready), "new"))
    }
}
