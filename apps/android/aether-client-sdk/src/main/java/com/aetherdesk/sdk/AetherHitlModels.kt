package com.aetherdesk.sdk

import com.aetherdesk.ffi.MobileAgentRpcContextV2
import com.aetherdesk.ffi.MobileApprovalChallenge

/**
 * Frozen HITL T+0/T+1/T+2 constants matching `crates/aether-protocol/src/approval.rs`.
 */
object AetherHitlConstants {
    const val AGENT_RPC_V2_VERSION: UShort = 2u
    const val APPROVAL_TTL_T1_T2_MS: Long = 120_000L
    const val APPROVAL_TTL_T3_MS: Long = 60_000L
    const val APPROVAL_GRANT_TTL_MS: Long = 15_000L
    const val MAX_PENDING_APPROVALS_PER_DEVICE: Int = 8
    const val AUDIT_PREVIEW_MAX_CHARS: Int = 512

    /** Actual Rust/UniFFI background thread pool name dispatching HITL v2 callbacks. */
    const val CALLBACK_THREAD_NAME: String = "aether-mobile-rt"
}

/**
 * Canonical JSON-RPC 2.0 HITL error codes (`-32005..-32011`).
 */
enum class AetherHitlErrorCode(val code: Long, val canonicalName: String) {
    APPROVAL_REQUIRED(-32005L, "APPROVAL_REQUIRED"),
    APPROVAL_DENIED(-32006L, "APPROVAL_DENIED"),
    APPROVAL_EXPIRED(-32007L, "APPROVAL_EXPIRED"),
    AUDIT_SINK_UNAVAILABLE(-32008L, "AUDIT_SINK_UNAVAILABLE"),
    REQUEST_CANCELED_OR_TIMED_OUT(-32009L, "REQUEST_CANCELED_OR_TIMED_OUT"),
    UPSTREAM_OR_CALLBACK_ERROR(-32010L, "UPSTREAM_OR_CALLBACK_ERROR"),
    APPROVAL_BYPASS_REJECTED(-32011L, "APPROVAL_BYPASS_REJECTED");

    companion object {
        fun fromCode(code: Long?): AetherHitlErrorCode? = entries.firstOrNull { it.code == code }
    }
}

/**
 * Pure Kotlin callback interface for HITL v2 Agent Hub hosting.
 *
 * Threading contract: ALL methods are invoked from Rust via `tokio::task::spawn_blocking` on the
 * `aether-mobile-rt` worker pool — NEVER on the Android main/UI thread. Implementations must NOT
 * block indefinitely or mutate Android UI / Compose state directly; dispatch UI updates to your
 * host main executor / StateFlow.
 */
interface AetherAgentHostCallbackV2 {
    fun onStatus(
        running: Boolean,
        endpointId: String,
        localAddrs: List<String>,
        message: String,
    )

    fun onAgentRpcV2(ctx: MobileAgentRpcContextV2): String

    fun onApprovalRequired(challenge: MobileApprovalChallenge)

    fun onCancelRpc(requestId: String, taskId: String, reason: String)
}
