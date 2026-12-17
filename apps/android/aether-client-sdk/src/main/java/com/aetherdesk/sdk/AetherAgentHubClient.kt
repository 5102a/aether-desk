package com.aetherdesk.sdk

import com.aetherdesk.ffi.AetherMobileCore
import com.aetherdesk.ffi.MobileAgentCatalog
import com.aetherdesk.ffi.MobileAgentHostCallback
import com.aetherdesk.ffi.MobileAgentHostSession
import com.aetherdesk.ffi.MobileAgentRpcResponse
import com.aetherdesk.ffi.MobileAgentStreamCallback
import com.aetherdesk.ffi.MobileLocalAgentSpec
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * High-level Kotlin facade over [AetherMobileCore] for bidirectional AetherDesk A2A Hub operations
 * over end-to-end encrypted QUIC tunnels (`ALPN_AETHER_TUNNEL_V1`).
 */
class AetherAgentHubClient(
    private val core: AetherMobileCore,
) {
    suspend fun discoverRemoteAgents(
        target: AetherConnectTarget,
        skillFilter: String? = null,
    ): MobileAgentCatalog = withContext(Dispatchers.IO) {
        val (relayUrls, relayTokens) = target.relaySpecs()
        core.queryRemoteAgentCatalog(
            hostId = target.hostId.trim(),
            directAddr = target.directAddr.trim(),
            relayUrl = relayUrls,
            relayToken = relayTokens,
            skillFilter = skillFilter?.trim()?.takeIf { it.isNotEmpty() },
        )
    }

    suspend fun callRemoteAgentRpc(
        target: AetherConnectTarget,
        agentId: String,
        jsonRpcBody: String,
        callerAgent: String? = null,
    ): MobileAgentRpcResponse = withContext(Dispatchers.IO) {
        val (relayUrls, relayTokens) = target.relaySpecs()
        core.callRemoteAgentRpc(
            hostId = target.hostId.trim(),
            directAddr = target.directAddr.trim(),
            relayUrl = relayUrls,
            relayToken = relayTokens,
            agentId = agentId.trim(),
            jsonrpcBody = jsonRpcBody,
            callerAgent = callerAgent,
        )
    }

    suspend fun streamRemoteAgentRpc(
        target: AetherConnectTarget,
        agentId: String,
        jsonRpcBody: String,
        callerAgent: String? = null,
        onEvent: (String) -> Unit,
        onEnd: () -> Unit = {},
        onError: (String) -> Unit = {},
    ) = withContext(Dispatchers.IO) {
        val (relayUrls, relayTokens) = target.relaySpecs()
        core.callRemoteAgentRpcStream(
            hostId = target.hostId.trim(),
            directAddr = target.directAddr.trim(),
            relayUrl = relayUrls,
            relayToken = relayTokens,
            agentId = agentId.trim(),
            jsonrpcBody = jsonRpcBody,
            callerAgent = callerAgent,
            callback = object : MobileAgentStreamCallback {
                override fun onEvent(dataJson: String) = onEvent(dataJson)
                override fun onEnd() = onEnd()
                override fun onError(message: String) = onError(message)
            },
        )
    }

    fun startLocalAgentHost(
        allowedPeerIds: List<String>,
        agents: List<MobileLocalAgentSpec>,
        relayUrl: String = "",
        relayToken: String = "",
        onStatus: (running: Boolean, endpointId: String, localAddrs: List<String>, message: String) -> Unit = { _, _, _, _ -> },
        onAgentRpc: (agentId: String, jsonRpcBody: String) -> String,
    ): MobileAgentHostSession {
        return core.startAgentHubHost(
            relayUrl = relayUrl,
            relayToken = relayToken,
            allowedPeerIds = allowedPeerIds,
            agents = agents,
            callback = object : MobileAgentHostCallback {
                override fun onStatus(
                    running: Boolean,
                    endpointId: String,
                    localAddrs: List<String>,
                    message: String,
                ) {
                    onStatus(running, endpointId, localAddrs, message)
                }

                override fun onAgentRpc(agentId: String, jsonrpcBody: String): String {
                    return onAgentRpc(agentId, jsonrpcBody)
                }
            },
        )
    }
}
