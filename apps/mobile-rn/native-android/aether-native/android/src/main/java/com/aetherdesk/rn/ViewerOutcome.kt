package com.aetherdesk.rn

import com.aetherdesk.sdk.AetherConnectionState
import com.aetherdesk.sdk.AetherStreamState
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

// Rust allows 22s for the initial dial alone. Leave room for endpoint setup and the handshake.
internal suspend fun awaitViewerOutcome(states: Flow<AetherStreamState>, hostId: String): AetherStreamState? =
    withTimeoutOrNull(45_000L) {
        states.first {
            it.hostId == hostId && when (it.connectionState) {
                AetherConnectionState.CONNECTED, AetherConnectionState.ERROR, AetherConnectionState.DISCONNECTED -> true
                else -> false
            }
        }
    }
