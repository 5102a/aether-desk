package com.aetherdesk.sdk

import com.aetherdesk.ffi.AetherMobileCore
import com.aetherdesk.ffi.MobileAgentCatalog
import com.aetherdesk.ffi.MobileAgentHostCallback
import com.aetherdesk.ffi.MobileAgentHostCallbackV2
import com.aetherdesk.ffi.MobileAgentHostSession
import com.aetherdesk.ffi.MobileAgentRpcContextV2
import com.aetherdesk.ffi.MobileAgentRpcResponse
import com.aetherdesk.ffi.MobileAgentRpcResponseV2
import com.aetherdesk.ffi.MobileAgentStreamCallback
import com.aetherdesk.ffi.MobileApprovalChallenge
import com.aetherdesk.ffi.MobileApprovalDecision
import com.aetherdesk.ffi.MobileApprovalStatusEvent
import com.aetherdesk.ffi.MobileApprovalTicket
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

    /**
     * Invoke a HITL v2 Agent RPC (`TunnelStreamKind::ApprovalRequest`, `0x1B`) on a remote peer.
     * Unapproved T1/T2/T3 requests return `errorCode = -32005` with an approval [MobileApprovalChallenge].
     */
    suspend fun callRemoteAgentRpcV2(
        target: AetherConnectTarget,
        agentId: String,
        jsonRpcBody: String,
        callerAgent: String? = null,
        traceId: String? = null,
        requestId: String? = null,
        hopCount: UByte = 1u,
        approvalTicket: MobileApprovalTicket? = null,
    ): MobileAgentRpcResponseV2 = withContext(Dispatchers.IO) {
        val (relayUrls, relayTokens) = target.relaySpecs()
        core.callRemoteAgentRpcV2(
            hostId = target.hostId.trim(),
            directAddr = target.directAddr.trim(),
            relayUrl = relayUrls,
            relayToken = relayTokens,
            agentId = agentId.trim(),
            jsonrpcBody = jsonRpcBody,
            callerAgent = callerAgent,
            traceId = traceId,
            requestId = requestId,
            hopCount = hopCount,
            approvalTicket = approvalTicket,
        )
    }

    /**
     * Submit a remote approval decision (`deny` or `cancel` only; physical approval stays local)
     * over `TunnelStreamKind::ApprovalDecision` (`0x1C`).
     */
    suspend fun sendRemoteApprovalDecision(
        target: AetherConnectTarget,
        decision: MobileApprovalDecision,
    ): MobileApprovalStatusEvent = withContext(Dispatchers.IO) {
        val (relayUrls, relayTokens) = target.relaySpecs()
        core.sendRemoteApprovalDecision(
            hostId = target.hostId.trim(),
            directAddr = target.directAddr.trim(),
            relayUrl = relayUrls,
            relayToken = relayTokens,
            decision = decision,
        )
    }

    /**
     * Query challenge state (and owner's approved single-use ticket) over `0x1D ApprovalStatus`.
     */
    suspend fun queryRemoteApprovalStatus(
        target: AetherConnectTarget,
        challengeId: String,
        requestId: String,
    ): MobileApprovalStatusEvent = withContext(Dispatchers.IO) {
        val (relayUrls, relayTokens) = target.relaySpecs()
        core.queryRemoteApprovalStatus(
            hostId = target.hostId.trim(),
            directAddr = target.directAddr.trim(),
            relayUrl = relayUrls,
            relayToken = relayTokens,
            challengeId = challengeId,
            requestId = requestId,
        )
    }

    /**
     * Start a HITL v2 A2A Hub host with chained audit logging and background-dispatched callbacks.
     *
     * All [AetherAgentHostCallbackV2] methods are invoked on the Rust `aether-mobile-rt`
     * blocking worker pool (`spawn_blocking`), never on the Android main thread.
     * When [auditLogPath] is `null`, defaults to `<dataDir>/audit/audit.jsonl`.
     * Passing an empty string disables the audit sink so T2/T3 fail closed (`-32008`).
     */
    fun startLocalAgentHostV2(
        allowedPeerIds: List<String>,
        agents: List<MobileLocalAgentSpec>,
        relayUrl: String = "",
        relayToken: String = "",
        auditLogPath: String? = null,
        callback: AetherAgentHostCallbackV2,
    ): MobileAgentHostSession {
        return core.startAgentHubHostV2(
            relayUrl = relayUrl,
            relayToken = relayToken,
            allowedPeerIds = allowedPeerIds,
            agents = agents,
            auditLogPath = auditLogPath,
            callback = object : MobileAgentHostCallbackV2 {
                override fun onStatus(
                    running: Boolean,
                    endpointId: String,
                    localAddrs: List<String>,
                    message: String,
                ) = callback.onStatus(running, endpointId, localAddrs, message)

                override fun onAgentRpcV2(ctx: MobileAgentRpcContextV2): String =
                    callback.onAgentRpcV2(ctx)

                override fun onApprovalRequired(challenge: MobileApprovalChallenge) =
                    callback.onApprovalRequired(challenge)

                override fun onCancelRpc(requestId: String, taskId: String, reason: String) =
                    callback.onCancelRpc(requestId, taskId, reason)
            },
        )
    }
}
