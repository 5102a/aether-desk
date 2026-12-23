//! Bidirectional A2A (Agent2Agent) Hub UniFFI bridge for `aether-mobile-ffi`.
//!
//! Exposes two capabilities over AetherDesk's E2EE QUIC tunnel (`ALPN_AETHER_TUNNEL_V1`):
//! 1. **Outbound A2A Client**: Discover remote peer agents (`AgentCatalog`), invoke unary
//!    JSON-RPC 2.0 calls (`AgentRpc`), and subscribe to streaming task events (`AgentRpcStream`).
//! 2. **Inbound A2A Peer Host**: Expose local mobile/XR agents (such as Pico Space Pro's built-in
//!    spatial voice assistant) on the shared `EndpointPool` (`Role::Host`) so authorized desktop
//!    AetherDesk peers automatically discover and invoke them via their native Agent Hub registry.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use aether_core::agent_hub::access::{AccessTier, ALL_AGENTS};
use aether_core::agent_hub::{AgentHubService, ApprovalObserver};
use aether_core::app_config::{DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::audit::AuditLogger;
use aether_core::peer_acl::PeerAcl;
use aether_core::protocol::agent::{
    AgentCardWire, AgentCatalogRequest, AgentCatalogResponse, AgentRpcRequest, AgentRpcResponse,
    AgentStreamFrame,
};
use aether_core::protocol::approval::{
    AgentRpcRequestV2, AgentRpcResponseV2, ApprovalChallenge, ApprovalDecisionPayload,
    ApprovalMode, ApprovalState, ApprovalStatusEvent, ApprovalStatusQuery, ApprovalTicket,
    AuditChainAnchor, CallerKind, ConfirmationChannel, HitlErrorCode, RiskTier,
    AGENT_RPC_V2_VERSION, APPROVAL_GRANT_TTL_MS,
};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::SecretKey;
use aether_core::tunnel::{serve_tunnel_connection, TunnelClient, TunnelHostContext};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch, Semaphore};
use tracing::{debug, warn};

use crate::client_endpoint::{EndpointPool, Role};
use crate::{build_target_addr, os_kind_label, wait_mobile_stop, MobileError};

const MAX_CONCURRENT_BRIDGE_RPCS: usize = 8;
const STREAM_EVENT_IDLE_TIMEOUT: Duration = Duration::from_secs(180);

// ============================================================================
// UniFFI Data Records & Callbacks
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentCard {
    pub id: String,
    pub name: String,
    pub description: String,
    pub adapter: String,
    pub skills: Vec<String>,
    pub streaming: bool,
    pub auto_wake: bool,
    pub available: bool,
    pub model: String,
    pub card_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentCatalog {
    pub ok: bool,
    pub hub_enabled: bool,
    pub device_name: String,
    pub endpoint_id: String,
    pub os: String,
    pub arch: String,
    pub agents: Vec<MobileAgentCard>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentRpcResponse {
    pub ok: bool,
    pub jsonrpc_body: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileLocalAgentSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub skills: Vec<String>,
    pub model: String,
    pub expose_to_peers: bool,
}

#[uniffi::export(callback_interface)]
pub trait MobileAgentStreamCallback: Send + Sync {
    fn on_event(&self, data_json: String);
    fn on_end(&self);
    fn on_error(&self, message: String);
}

#[uniffi::export(callback_interface)]
pub trait MobileAgentHostCallback: Send + Sync {
    fn on_status(
        &self,
        running: bool,
        endpoint_id: String,
        local_addrs: Vec<String>,
        message: String,
    );
    /// Handle an incoming A2A JSON-RPC 2.0 request targeting `agent_id` and return the JSON-RPC
    /// 2.0 response payload string. Invoked on a blocking worker thread (safe for JVM/Kotlin work).
    fn on_agent_rpc(&self, agent_id: String, jsonrpc_body: String) -> String;
}

// ============================================================================
// HITL v2 UniFFI Data Records, Callbacks & Helpers
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileApprovalChallenge {
    pub challenge_id: String,
    pub request_id: String,
    pub task_id: String,
    pub trace_id: String,
    pub device_id: String,
    pub caller_peer: String,
    pub caller_kind: String,
    pub method: String,
    pub risk_tier: String,
    pub canonical_args_sha256: String,
    pub args_preview: String,
    pub requires_physical_confirm: bool,
    pub issued_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileApprovalTicket {
    pub ticket_id: String,
    pub challenge_id: String,
    pub request_id: String,
    pub task_id: String,
    pub caller_peer: String,
    pub method: String,
    pub risk_tier: String,
    pub canonical_args_sha256: String,
    pub channel: String,
    pub mode: String,
    pub issued_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub nonce: String,
    pub signature_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileApprovalDecision {
    pub challenge_id: String,
    pub request_id: String,
    pub mode: String,
    pub channel: String,
    pub approver_id: String,
    pub decided_at_unix_ms: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileApprovalStatusEvent {
    pub challenge_id: String,
    pub request_id: String,
    pub task_id: String,
    pub trace_id: String,
    pub state: String,
    pub ticket: Option<MobileApprovalTicket>,
    pub error_code: Option<i64>,
    pub message: Option<String>,
    pub updated_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentRpcContextV2 {
    pub request_id: String,
    pub agent_id: String,
    pub jsonrpc_body: String,
    pub caller_peer: String,
    pub caller_agent: Option<String>,
    pub caller_kind: String,
    pub trace_id: String,
    pub hop_count: u8,
    pub risk_tier: String,
    pub canonical_args_sha256: String,
    pub audit_anchor_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAgentRpcResponseV2 {
    pub protocol_version: u16,
    pub request_id: String,
    pub trace_id: String,
    pub ok: bool,
    pub jsonrpc_body: String,
    pub error_code: Option<i64>,
    pub error: Option<String>,
    pub challenge: Option<MobileApprovalChallenge>,
    pub audit_anchor_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAuditChainAnchor {
    pub trace_id: String,
    pub shard_name: String,
    pub tail_seq: u64,
    pub tail_hash: String,
    pub updated_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAuditVerifyResult {
    pub valid: bool,
    pub checked_entries: u64,
    pub tail_seq: u64,
    pub tail_hash: String,
    pub error: Option<String>,
}

/// HITL v2 host callback interface.
///
/// Threading contract: ALL callbacks (`on_status`, `on_agent_rpc_v2`, `on_approval_required`,
/// `on_cancel_rpc`) are dispatched by Rust via `tokio::task::spawn_blocking` on the
/// `aether-mobile-rt` blocking worker pool — **never** on the Android main/UI thread.
/// Implementations must NOT block indefinitely or touch Android UI/Compose state directly.
#[uniffi::export(callback_interface)]
pub trait MobileAgentHostCallbackV2: Send + Sync {
    fn on_status(
        &self,
        running: bool,
        endpoint_id: String,
        local_addrs: Vec<String>,
        message: String,
    );
    fn on_agent_rpc_v2(&self, ctx: MobileAgentRpcContextV2) -> String;
    fn on_approval_required(&self, challenge: MobileApprovalChallenge);
    fn on_cancel_rpc(&self, request_id: String, task_id: String, reason: String);
}

/// Return the canonical HITL JSON-RPC 2.0 error name for codes `-32005..-32011`.
#[uniffi::export]
pub fn hitl_error_code_name(code: i64) -> Option<String> {
    HitlErrorCode::from_code(code).map(|c| c.as_str().to_string())
}

/// Return the frozen approval challenge TTL in milliseconds (`T1`/`T2` => `120000`, `T3` => `60000`).
#[uniffi::export]
pub fn hitl_approval_ttl_ms(risk_tier: String) -> Option<u64> {
    parse_risk_tier(&risk_tier).ok()?.approval_ttl_ms()
}

/// Return the frozen one-time approval grant ticket lifetime in milliseconds (`15000`).
#[uniffi::export]
pub fn hitl_grant_ttl_ms() -> u64 {
    APPROVAL_GRANT_TTL_MS
}

fn caller_kind_str(kind: CallerKind) -> &'static str {
    match kind {
        CallerKind::LocalUser => "local_user",
        CallerKind::LocalSubagent => "local_subagent",
        CallerKind::RemotePeer => "remote_peer",
        CallerKind::UnverifiedPeer => "unverified_peer",
    }
}

fn approval_mode_str(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::ApproveOnce => "approve_once",
        ApprovalMode::Deny => "deny",
        ApprovalMode::Cancel => "cancel",
        ApprovalMode::Timeout => "timeout",
        ApprovalMode::Expire => "expire",
    }
}

fn confirmation_channel_str(channel: ConfirmationChannel) -> &'static str {
    match channel {
        ConfirmationChannel::PhysicalConfirm => "physical_confirm",
        ConfirmationChannel::VoiceHintOnly => "voice_hint_only",
    }
}

fn approval_state_str(state: ApprovalState) -> &'static str {
    match state {
        ApprovalState::Pending => "pending",
        ApprovalState::Approved => "approved",
        ApprovalState::Denied => "denied",
        ApprovalState::Expired => "expired",
        ApprovalState::Canceled => "canceled",
        ApprovalState::Consumed => "consumed",
    }
}

fn parse_risk_tier(raw: &str) -> Result<RiskTier, MobileError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "T0" | "T0_READ_ONLY" => Ok(RiskTier::T0ReadOnly),
        "T1" | "T1_UI_WRITE" => Ok(RiskTier::T1UiWrite),
        "T2" | "T2_REMOTE_CONTROL" => Ok(RiskTier::T2RemoteControl),
        "T3" | "T3_DESTRUCTIVE" => Ok(RiskTier::T3Destructive),
        other => Err(MobileError::Message {
            msg: format!("无效的 HITL 风险分级：{other}"),
        }),
    }
}

fn parse_approval_mode(raw: &str) -> Result<ApprovalMode, MobileError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "approve_once" | "approve" => Ok(ApprovalMode::ApproveOnce),
        "deny" => Ok(ApprovalMode::Deny),
        "cancel" => Ok(ApprovalMode::Cancel),
        "timeout" => Ok(ApprovalMode::Timeout),
        "expire" => Ok(ApprovalMode::Expire),
        other => Err(MobileError::Message {
            msg: format!("无效的审批决策模式：{other}"),
        }),
    }
}

fn parse_confirmation_channel(raw: &str) -> Result<ConfirmationChannel, MobileError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "physical_confirm" | "physical" => Ok(ConfirmationChannel::PhysicalConfirm),
        "voice_hint_only" | "voice" => Ok(ConfirmationChannel::VoiceHintOnly),
        other => Err(MobileError::Message {
            msg: format!("无效的确认渠道：{other}"),
        }),
    }
}

fn to_mobile_challenge(ch: ApprovalChallenge) -> MobileApprovalChallenge {
    MobileApprovalChallenge {
        challenge_id: ch.challenge_id,
        request_id: ch.request_id,
        task_id: ch.task_id,
        trace_id: ch.trace_id,
        device_id: ch.device_id,
        caller_peer: ch.caller_peer,
        caller_kind: caller_kind_str(ch.caller_kind).to_string(),
        method: ch.method,
        risk_tier: ch.risk_tier.as_str().to_string(),
        canonical_args_sha256: ch.canonical_args_sha256,
        args_preview: ch.args_preview,
        requires_physical_confirm: ch.requires_physical_confirm,
        issued_at_unix_ms: ch.issued_at_unix_ms,
        expires_at_unix_ms: ch.expires_at_unix_ms,
        state: approval_state_str(ch.state).to_string(),
    }
}

fn to_mobile_ticket(t: ApprovalTicket) -> MobileApprovalTicket {
    MobileApprovalTicket {
        ticket_id: t.ticket_id,
        challenge_id: t.challenge_id,
        request_id: t.request_id,
        task_id: t.task_id,
        caller_peer: t.caller_peer,
        method: t.method,
        risk_tier: t.risk_tier.as_str().to_string(),
        canonical_args_sha256: t.canonical_args_sha256,
        channel: confirmation_channel_str(t.channel).to_string(),
        mode: approval_mode_str(t.mode).to_string(),
        issued_at_unix_ms: t.issued_at_unix_ms,
        expires_at_unix_ms: t.expires_at_unix_ms,
        nonce: t.nonce,
        signature_hex: t.signature_hex,
    }
}

fn from_mobile_ticket(t: MobileApprovalTicket) -> Result<ApprovalTicket, MobileError> {
    Ok(ApprovalTicket {
        ticket_id: t.ticket_id,
        challenge_id: t.challenge_id,
        request_id: t.request_id,
        task_id: t.task_id,
        caller_peer: t.caller_peer,
        method: t.method,
        risk_tier: parse_risk_tier(&t.risk_tier)?,
        canonical_args_sha256: t.canonical_args_sha256,
        channel: parse_confirmation_channel(&t.channel)?,
        mode: parse_approval_mode(&t.mode)?,
        issued_at_unix_ms: t.issued_at_unix_ms,
        expires_at_unix_ms: t.expires_at_unix_ms,
        nonce: t.nonce,
        signature_hex: t.signature_hex,
    })
}

fn from_mobile_decision(d: MobileApprovalDecision) -> Result<ApprovalDecisionPayload, MobileError> {
    Ok(ApprovalDecisionPayload {
        challenge_id: d.challenge_id,
        request_id: d.request_id,
        mode: parse_approval_mode(&d.mode)?,
        channel: parse_confirmation_channel(&d.channel)?,
        approver_id: d.approver_id,
        decided_at_unix_ms: d.decided_at_unix_ms,
        reason: d.reason,
    })
}

fn to_mobile_status_event(ev: ApprovalStatusEvent) -> MobileApprovalStatusEvent {
    MobileApprovalStatusEvent {
        challenge_id: ev.challenge_id,
        request_id: ev.request_id,
        task_id: ev.task_id,
        trace_id: ev.trace_id,
        state: approval_state_str(ev.state).to_string(),
        ticket: ev.ticket.map(to_mobile_ticket),
        error_code: ev.error_code,
        message: ev.message,
        updated_at_unix_ms: ev.updated_at_unix_ms,
    }
}

fn to_mobile_rpc_response_v2(resp: AgentRpcResponseV2) -> MobileAgentRpcResponseV2 {
    MobileAgentRpcResponseV2 {
        protocol_version: resp.protocol_version,
        request_id: resp.request_id,
        trace_id: resp.trace_id,
        ok: resp.ok,
        jsonrpc_body: resp.jsonrpc_body,
        error_code: resp.error_code,
        error: resp.error,
        challenge: resp.challenge.map(to_mobile_challenge),
        audit_anchor_hash: resp.audit_anchor_hash,
    }
}

fn to_mobile_audit_anchor(anchor: AuditChainAnchor) -> MobileAuditChainAnchor {
    MobileAuditChainAnchor {
        trace_id: anchor.trace_id,
        shard_name: anchor.shard_name,
        tail_seq: anchor.tail_seq,
        tail_hash: anchor.tail_hash,
        updated_at_unix_ms: anchor.updated_at_unix_ms,
    }
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn status_error_event(
    challenge_id: String,
    request_id: String,
    code: HitlErrorCode,
    message: String,
) -> MobileApprovalStatusEvent {
    MobileApprovalStatusEvent {
        challenge_id,
        request_id,
        task_id: String::new(),
        trace_id: String::new(),
        state: "denied".to_string(),
        ticket: None,
        error_code: Some(code.code()),
        message: Some(message),
        updated_at_unix_ms: now_unix_ms(),
    }
}

#[derive(Clone)]
enum HostCallbackAdapter {
    V1(Arc<dyn MobileAgentHostCallback>),
    V2(Arc<dyn MobileAgentHostCallbackV2>),
}

impl HostCallbackAdapter {
    fn on_status_blocking(
        &self,
        rt: &Runtime,
        running: bool,
        endpoint_id: String,
        local_addrs: Vec<String>,
        message: String,
    ) {
        let this = self.clone();
        rt.spawn_blocking(move || match this {
            HostCallbackAdapter::V1(cb) => cb.on_status(running, endpoint_id, local_addrs, message),
            HostCallbackAdapter::V2(cb) => cb.on_status(running, endpoint_id, local_addrs, message),
        });
    }
}

struct FfiApprovalObserver {
    rt: Arc<Runtime>,
    callback: Arc<dyn MobileAgentHostCallbackV2>,
}

impl ApprovalObserver for FfiApprovalObserver {
    fn on_approval_required(&self, challenge: &ApprovalChallenge) {
        let cb = Arc::clone(&self.callback);
        let mobile_ch = to_mobile_challenge(challenge.clone());
        self.rt.spawn_blocking(move || {
            cb.on_approval_required(mobile_ch);
        });
    }

    fn on_cancel_rpc(&self, request_id: &str, task_id: &str, reason: &str) {
        let cb = Arc::clone(&self.callback);
        let req_id = request_id.to_string();
        let tid = task_id.to_string();
        let msg = reason.to_string();
        self.rt.spawn_blocking(move || {
            cb.on_cancel_rpc(req_id, tid, msg);
        });
    }
}

// ============================================================================
// Wire Conversion Helpers
// ============================================================================

pub(crate) fn to_mobile_agent_card(wire: AgentCardWire) -> MobileAgentCard {
    MobileAgentCard {
        id: wire.id,
        name: wire.name,
        description: wire.description,
        adapter: wire.adapter,
        skills: wire.skills,
        streaming: wire.streaming,
        auto_wake: wire.auto_wake,
        available: wire.available,
        model: wire.model,
        card_json: wire.card_json,
    }
}

pub(crate) fn to_mobile_agent_catalog(resp: AgentCatalogResponse) -> MobileAgentCatalog {
    MobileAgentCatalog {
        ok: resp.ok,
        hub_enabled: resp.hub_enabled,
        device_name: resp.device_name,
        endpoint_id: resp.endpoint_id,
        os: os_kind_label(resp.os),
        arch: resp.arch,
        agents: resp.agents.into_iter().map(to_mobile_agent_card).collect(),
        error: resp.error,
    }
}

pub(crate) fn to_mobile_agent_rpc_response(resp: AgentRpcResponse) -> MobileAgentRpcResponse {
    MobileAgentRpcResponse {
        ok: resp.ok,
        jsonrpc_body: resp.jsonrpc_body,
        error: resp.error,
    }
}

// ============================================================================
// Outbound A2A Helpers (used by MobileTunnelSession and AetherMobileCore)
// ============================================================================

pub(crate) async fn tunnel_query_agent_catalog(
    client: &TunnelClient,
    skill_filter: Option<String>,
) -> Result<MobileAgentCatalog, MobileError> {
    let resp = tokio::time::timeout(
        Duration::from_secs(12),
        client.query_agent_catalog(AgentCatalogRequest { skill_filter }),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "查询远端 Agent 列表超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("查询远端 Agent 列表失败：{e}"),
    })?;
    Ok(to_mobile_agent_catalog(resp))
}

pub(crate) async fn tunnel_call_agent_rpc(
    client: &TunnelClient,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    trace_id: Option<String>,
    hop_count: u8,
) -> Result<MobileAgentRpcResponse, MobileError> {
    let resp = tokio::time::timeout(
        Duration::from_secs(180),
        client.call_agent_rpc(AgentRpcRequest {
            agent_id,
            jsonrpc_body,
            caller_agent,
            trace_id,
            hop_count,
        }),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "远端 Agent RPC 调用超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("远端 Agent RPC 调用失败：{e}"),
    })?;
    Ok(to_mobile_agent_rpc_response(resp))
}

pub(crate) async fn tunnel_call_agent_rpc_stream(
    client: &TunnelClient,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    trace_id: Option<String>,
    hop_count: u8,
    callback: Arc<dyn MobileAgentStreamCallback>,
) -> Result<(), MobileError> {
    let (tx, mut rx) = mpsc::unbounded_channel::<AgentStreamFrame>();
    let cb_pump = Arc::clone(&callback);
    // Use a dedicated blocking worker for ordered UniFFI callbacks so Tokio workers never block.
    let (cb_tx, cb_rx) = std::sync::mpsc::channel::<AgentStreamFrame>();
    let blocking_dispatch = tokio::task::spawn_blocking(move || {
        for frame in cb_rx {
            match frame {
                AgentStreamFrame::Event { data_json } => cb_pump.on_event(data_json),
                AgentStreamFrame::End => {
                    cb_pump.on_end();
                    break;
                }
                AgentStreamFrame::Error { message } => {
                    cb_pump.on_error(message);
                    break;
                }
            }
        }
    });

    let cb_tx_pump = cb_tx.clone();
    let pump = tokio::spawn(async move {
        let mut terminated = false;
        while let Some(frame) = rx.recv().await {
            let is_terminal = matches!(
                frame,
                AgentStreamFrame::End | AgentStreamFrame::Error { .. }
            );
            let _ = cb_tx_pump.send(frame);
            if is_terminal {
                terminated = true;
                break;
            }
        }
        terminated
    });

    let stream_res = tokio::time::timeout(
        STREAM_EVENT_IDLE_TIMEOUT,
        client.call_agent_rpc_stream(
            AgentRpcRequest {
                agent_id,
                jsonrpc_body,
                caller_agent,
                trace_id,
                hop_count,
            },
            tx,
        ),
    )
    .await;

    let terminated = pump.await.unwrap_or(false);
    let final_result = match stream_res {
        Ok(Ok(())) => {
            if !terminated {
                let _ = cb_tx.send(AgentStreamFrame::End);
            }
            Ok(())
        }
        Ok(Err(e)) => {
            let msg = format!("远端 Agent 流式调用失败：{e}");
            if !terminated {
                let _ = cb_tx.send(AgentStreamFrame::Error {
                    message: msg.clone(),
                });
            }
            Err(MobileError::Message { msg })
        }
        Err(_) => {
            let msg = "远端 Agent 流式调用超时".to_string();
            if !terminated {
                let _ = cb_tx.send(AgentStreamFrame::Error {
                    message: msg.clone(),
                });
            }
            Err(MobileError::Message { msg })
        }
    };
    drop(cb_tx);
    let _ = blocking_dispatch.await;
    final_result
}

pub(crate) fn core_query_remote_agent_catalog(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    transport: TransportConfig,
    skill_filter: Option<String>,
) -> Result<MobileAgentCatalog, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_query_agent_catalog(&client, skill_filter).await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat FFI parameters alongside Tokio runtime and pool.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_call_remote_agent_rpc(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    transport: TransportConfig,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
) -> Result<MobileAgentRpcResponse, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result =
            tunnel_call_agent_rpc(&client, agent_id, jsonrpc_body, caller_agent, None, 1).await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat FFI parameters alongside Tokio runtime, pool, and stream callback.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_call_remote_agent_rpc_stream(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    transport: TransportConfig,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    callback: Box<dyn MobileAgentStreamCallback>,
) -> Result<(), MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    let cb: Arc<dyn MobileAgentStreamCallback> = Arc::from(callback);
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_call_agent_rpc_stream(
            &client,
            agent_id,
            jsonrpc_body,
            caller_agent,
            None,
            1,
            cb,
        )
        .await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat HITL v2 parameters alongside Tokio runtime and pool.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn tunnel_call_agent_rpc_v2(
    client: &TunnelClient,
    local_peer_id: &str,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    trace_id: Option<String>,
    request_id: Option<String>,
    hop_count: u8,
    approval_ticket: Option<MobileApprovalTicket>,
) -> Result<MobileAgentRpcResponseV2, MobileError> {
    let ticket = match approval_ticket {
        Some(t) => Some(from_mobile_ticket(t)?),
        None => None,
    };
    let req_id = request_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("req-{}", &generate_ephemeral_token()[..16]));
    let tr_id = trace_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("trace-{}", &generate_ephemeral_token()[..16]));
    let resp = tokio::time::timeout(
        Duration::from_secs(180),
        client.call_agent_rpc_v2(AgentRpcRequestV2 {
            protocol_version: AGENT_RPC_V2_VERSION,
            request_id: req_id,
            agent_id,
            jsonrpc_body,
            caller_peer: local_peer_id.to_string(),
            caller_agent,
            caller_kind: CallerKind::RemotePeer,
            trace_id: tr_id,
            hop_count,
            approval_ticket: ticket,
            peer_supports_v2: true,
        }),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "远端 Agent RPC v2 调用超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("远端 Agent RPC v2 调用失败：{e}"),
    })?;
    Ok(to_mobile_rpc_response_v2(resp))
}

pub(crate) async fn tunnel_send_approval_decision(
    client: &TunnelClient,
    decision: MobileApprovalDecision,
) -> Result<MobileApprovalStatusEvent, MobileError> {
    let payload = from_mobile_decision(decision)?;
    let ev = tokio::time::timeout(
        Duration::from_secs(15),
        client.send_approval_decision(payload),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "提交审批决策超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("提交审批决策失败：{e}"),
    })?;
    Ok(to_mobile_status_event(ev))
}

pub(crate) async fn tunnel_query_approval_status(
    client: &TunnelClient,
    challenge_id: String,
    request_id: String,
) -> Result<MobileApprovalStatusEvent, MobileError> {
    let ev = tokio::time::timeout(
        Duration::from_secs(15),
        client.query_approval_status(ApprovalStatusQuery {
            challenge_id,
            request_id,
        }),
    )
    .await
    .map_err(|_| MobileError::Message {
        msg: "查询审批状态超时".to_string(),
    })?
    .map_err(|e| MobileError::Message {
        msg: format!("查询审批状态失败：{e}"),
    })?;
    Ok(to_mobile_status_event(ev))
}

// reason: Internal UniFFI helper forwards flat HITL v2 parameters alongside Tokio runtime and pool.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_call_remote_agent_rpc_v2(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    local_peer_id: &str,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    transport: TransportConfig,
    agent_id: String,
    jsonrpc_body: String,
    caller_agent: Option<String>,
    trace_id: Option<String>,
    request_id: Option<String>,
    hop_count: u8,
    approval_ticket: Option<MobileApprovalTicket>,
) -> Result<MobileAgentRpcResponseV2, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    let local_peer = local_peer_id.to_string();
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_call_agent_rpc_v2(
            &client,
            &local_peer,
            agent_id,
            jsonrpc_body,
            caller_agent,
            trace_id,
            request_id,
            hop_count,
            approval_ticket,
        )
        .await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat FFI parameters alongside Tokio runtime and pool.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_send_remote_approval_decision(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    transport: TransportConfig,
    decision: MobileApprovalDecision,
) -> Result<MobileApprovalStatusEvent, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_send_approval_decision(&client, decision).await;
        client.close();
        endpoint.release().await;
        result
    })
}

// reason: Internal UniFFI helper forwards flat FFI parameters alongside Tokio runtime and pool.
#[allow(clippy::too_many_arguments)]
pub(crate) fn core_query_remote_approval_status(
    rt: &Runtime,
    pool: &Arc<EndpointPool>,
    host_id: String,
    direct_addr: String,
    relay_url: String,
    transport: TransportConfig,
    challenge_id: String,
    request_id: String,
) -> Result<MobileApprovalStatusEvent, MobileError> {
    let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
    rt.block_on(async move {
        let endpoint = pool.acquire(&transport, Role::Client, None).await?;
        let conn = match tokio::time::timeout(
            Duration::from_secs(15),
            endpoint.connect_tunnel(target_addr),
        )
        .await
        {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: format!("连接 A2A 节点失败：{e}"),
                });
            }
            Err(_) => {
                endpoint.release().await;
                return Err(MobileError::Message {
                    msg: "连接 A2A 节点超时".to_string(),
                });
            }
        };
        let client = TunnelClient::new(conn);
        let result = tunnel_query_approval_status(&client, challenge_id, request_id).await;
        client.close();
        endpoint.release().await;
        result
    })
}

// ============================================================================
// Inbound A2A Peer Host Session (`MobileAgentHostSession`)
// ============================================================================

#[derive(uniffi::Object)]
pub struct MobileAgentHostSession {
    _runtime: Arc<Runtime>,
    stop_tx: watch::Sender<bool>,
    endpoint_id: String,
    bridge_base_url: String,
    bridge_token: String,
    hub: Arc<AgentHubService>,
    shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>>,
    desired_allowed_peers: Arc<Mutex<Vec<String>>>,
    peer_acl: Arc<RwLock<PeerAcl>>,
    local_addrs: Arc<Mutex<Vec<String>>>,
}

fn default_peer_acl(peer_ids: &[String]) -> PeerAcl {
    let mut acl = PeerAcl::default();
    for id in peer_ids {
        let key = id.trim();
        if !key.is_empty() {
            acl.insert(key, PeerPermissions::default(), None);
        }
    }
    acl
}

#[uniffi::export]
impl MobileAgentHostSession {
    pub fn endpoint_id(&self) -> String {
        self.endpoint_id.clone()
    }

    pub fn local_addrs(&self) -> Vec<String> {
        self.local_addrs
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Update allowed peers immediately AND persist in `desired_allowed_peers` so calls made
    /// before `EndpointPool::acquire` finishes are never silently dropped.
    pub fn set_allowed_peers(&self, peer_ids: Vec<String>) {
        let previous = match self.desired_allowed_peers.lock() {
            Ok(mut desired) => std::mem::replace(&mut *desired, peer_ids.clone()),
            Err(_) => Vec::new(),
        };
        // HUB-05: the explicit allowlist is the paired-peer authorization for this Host; mirror it
        // into Hub grants so allowlisted peers keep their pre-HUB-05 capability while unknown
        // peers keep the fail-closed ReadOnly default.
        for old in &previous {
            let still_allowed = peer_ids
                .iter()
                .any(|p| p.trim().eq_ignore_ascii_case(old.trim()));
            if !old.trim().is_empty() && !still_allowed {
                self.hub.revoke_access(old);
            }
        }
        for peer in &peer_ids {
            if !peer.trim().is_empty() {
                self.hub.grant_access(peer, AccessTier::Approve, ALL_AGENTS);
            }
        }
        if let Ok(mut acl) = self.peer_acl.write() {
            *acl = default_peer_acl(&peer_ids);
        }
        if let Ok(guard) = self.shared_endpoint.lock() {
            if let Some(ep) = guard.as_ref() {
                ep.set_allowed_peer_ids(peer_ids);
            }
        }
    }

    pub fn register_agent(&self, spec: MobileLocalAgentSpec) -> bool {
        let cfg = to_local_agent_config(&spec, &self.bridge_base_url, &self.bridge_token);
        self.hub.register_local_agent(cfg)
    }

    pub fn unregister_agent(&self, agent_id: String) -> bool {
        self.hub.unregister_local_agent(&agent_id)
    }

    /// Submit a trusted local human approval decision (`approve_once`, `deny`, or `cancel`).
    /// Enforces T1/T2/T3 TTL, FIFO ordering, physical confirmation for T2/T3, and fail-closed audit.
    pub fn submit_approval_decision(
        &self,
        decision: MobileApprovalDecision,
    ) -> MobileApprovalStatusEvent {
        let cid = decision.challenge_id.clone();
        let req_id = decision.request_id.clone();
        match from_mobile_decision(decision) {
            Ok(payload) => to_mobile_status_event(self.hub.on_approval_decision(payload)),
            Err(e) => status_error_event(
                cid,
                req_id,
                HitlErrorCode::ApprovalBypassRejected,
                e.to_string(),
            ),
        }
    }

    /// Query the current status (and issued one-time ticket once approved) of a local challenge.
    pub fn query_approval_status(
        &self,
        challenge_id: String,
        request_id: String,
    ) -> MobileApprovalStatusEvent {
        to_mobile_status_event(self.hub.on_approval_status(ApprovalStatusQuery {
            challenge_id,
            request_id,
        }))
    }

    /// Snapshot pending HITL approval challenges in strict FIFO order.
    pub fn list_pending_approvals(&self) -> Vec<MobileApprovalChallenge> {
        self.hub
            .approval_gate()
            .pending_fifo()
            .into_iter()
            .map(to_mobile_challenge)
            .collect()
    }

    /// Cancel any pending approval challenge or unconsumed ticket associated with `task_id`.
    /// Dispatches `on_cancel_rpc` on the `aether-mobile-rt` blocking pool when configured.
    pub fn cancel_approval_by_task(&self, task_id: String) -> Option<MobileApprovalStatusEvent> {
        self.hub
            .cancel_approval_by_task(&task_id)
            .map(to_mobile_status_event)
    }

    /// Path of the active chained JSONL audit log, or `None` when configured without an audit sink.
    pub fn audit_log_path(&self) -> Option<String> {
        self.hub
            .audit_logger()
            .map(|l| l.path().to_string_lossy().to_string())
    }

    /// Return the minimal cross-peer audit chain tail anchor (`trace_id` + chain tail hash only).
    pub fn audit_tail_anchor(&self, trace_id: String) -> Option<MobileAuditChainAnchor> {
        self.hub
            .audit_logger()
            .and_then(|l| l.tail_anchor(&trace_id))
            .map(to_mobile_audit_anchor)
    }

    /// Verify integrity of the persisted SHA-256 audit hash chain across retained shards.
    pub fn verify_audit_chain(&self) -> Result<MobileAuditVerifyResult, MobileError> {
        let Some(logger) = self.hub.audit_logger() else {
            return Err(MobileError::Message {
                msg: format!(
                    "{}: audit sink not configured",
                    HitlErrorCode::AuditSinkUnavailable.code()
                ),
            });
        };
        let res = logger.verify_chain().map_err(|e| MobileError::Message {
            msg: format!("{}: {e}", HitlErrorCode::AuditSinkUnavailable.code()),
        })?;
        Ok(MobileAuditVerifyResult {
            valid: res.valid,
            checked_entries: res.checked_entries as u64,
            tail_seq: res.tail_seq,
            tail_hash: res.tail_hash,
            error: res.error,
        })
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for MobileAgentHostSession {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

fn generate_ephemeral_token() -> String {
    let bytes = SecretKey::generate().to_bytes();
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn json_escape_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn to_local_agent_config(
    spec: &MobileLocalAgentSpec,
    bridge_base_url: &str,
    bridge_token: &str,
) -> LocalAgentConfig {
    let slug: String = spec
        .id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let final_id = if slug.is_empty() {
        "spatial-assistant".to_string()
    } else {
        slug
    };
    LocalAgentConfig {
        id: final_id.clone(),
        name: if spec.name.trim().is_empty() {
            final_id.clone()
        } else {
            spec.name.trim().to_string()
        },
        description: spec.description.trim().to_string(),
        adapter: LocalAgentAdapter::A2aHttp,
        enabled: true,
        expose_to_peers: spec.expose_to_peers,
        executable: String::new(),
        endpoint_url: format!("{bridge_base_url}/a2a/{final_id}/rpc"),
        auth_token: bridge_token.to_string(),
        default_cwd: String::new(),
        model: spec.model.trim().to_string(),
        extra_args: Vec::new(),
        skills: if spec.skills.is_empty() {
            vec!["spatial".to_string(), "voice".to_string()]
        } else {
            spec.skills.clone()
        },
        auto_approve: false,
    }
}

// reason: Internal UniFFI host starter threads runtime, endpoint pool, identity, and flat FFI config arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_agent_hub_host_impl(
    rt: Arc<Runtime>,
    pool: Arc<EndpointPool>,
    secret_key: SecretKey,
    device_name: String,
    artifacts_dir: PathBuf,
    audit_log_path: Option<PathBuf>,
    transport: TransportConfig,
    allowed_peer_ids: Vec<String>,
    agents: Vec<MobileLocalAgentSpec>,
    callback: Box<dyn MobileAgentHostCallback>,
) -> Result<Arc<MobileAgentHostSession>, MobileError> {
    start_agent_hub_host_internal(
        rt,
        pool,
        secret_key,
        device_name,
        artifacts_dir,
        audit_log_path,
        transport,
        allowed_peer_ids,
        agents,
        HostCallbackAdapter::V1(Arc::from(callback)),
    )
}

// reason: Internal UniFFI HITL v2 host starter threads runtime, endpoint pool, identity, audit path, and callback.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_agent_hub_host_v2_impl(
    rt: Arc<Runtime>,
    pool: Arc<EndpointPool>,
    secret_key: SecretKey,
    device_name: String,
    artifacts_dir: PathBuf,
    audit_log_path: Option<PathBuf>,
    transport: TransportConfig,
    allowed_peer_ids: Vec<String>,
    agents: Vec<MobileLocalAgentSpec>,
    callback: Box<dyn MobileAgentHostCallbackV2>,
) -> Result<Arc<MobileAgentHostSession>, MobileError> {
    start_agent_hub_host_internal(
        rt,
        pool,
        secret_key,
        device_name,
        artifacts_dir,
        audit_log_path,
        transport,
        allowed_peer_ids,
        agents,
        HostCallbackAdapter::V2(Arc::from(callback)),
    )
}

// reason: Shared host starter avoids duplicating QUIC accept loop and loopback HTTP bridge across v1/v2.
#[allow(clippy::too_many_arguments)]
fn start_agent_hub_host_internal(
    rt: Arc<Runtime>,
    pool: Arc<EndpointPool>,
    secret_key: SecretKey,
    device_name: String,
    artifacts_dir: PathBuf,
    audit_log_path: Option<PathBuf>,
    transport: TransportConfig,
    allowed_peer_ids: Vec<String>,
    agents: Vec<MobileLocalAgentSpec>,
    cb: HostCallbackAdapter,
) -> Result<Arc<MobileAgentHostSession>, MobileError> {
    let mut transport = transport;
    transport.allowed_peer_ids = allowed_peer_ids.clone();

    let endpoint_id = secret_key.public().to_string();
    let bridge_token = generate_ephemeral_token();

    // Bind the private loopback HTTP bridge synchronously so we know the exact ephemeral port.
    let (listener, bound_addr) = rt.block_on(async {
        let l = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| MobileError::Message {
                msg: format!("初始化本地 A2A 桥接监听失败：{e}"),
            })?;
        let addr = l.local_addr().map_err(|e| MobileError::Message {
            msg: format!("读取本地 A2A 桥接端口失败：{e}"),
        })?;
        Ok::<_, MobileError>((l, addr))
    })?;
    let bridge_base_url = format!("http://{bound_addr}");

    let mut desk_cfg = DeskAppConfig {
        device_name: device_name.clone(),
        ..Default::default()
    };
    desk_cfg.agent_hub.enabled = true;
    desk_cfg.agent_hub.expose_to_peers = true;
    desk_cfg.agent_hub.auto_wake_agents = true;
    desk_cfg.agent_hub.local_http_port = 0;
    desk_cfg.agent_hub.agents = agents
        .iter()
        .map(|a| to_local_agent_config(a, &bridge_base_url, &bridge_token))
        .collect();

    let audit_logger = audit_log_path.map(AuditLogger::new);
    let hub = AgentHubService::new(
        endpoint_id.clone(),
        &desk_cfg,
        Some(secret_key),
        artifacts_dir,
        audit_logger,
    );
    if let HostCallbackAdapter::V2(ref cb_v2) = cb {
        hub.set_approval_observer(Some(Arc::new(FfiApprovalObserver {
            rt: Arc::clone(&rt),
            callback: Arc::clone(cb_v2),
        })));
    }
    // HUB-05: explicitly allowlisted mobile peers are authorized paired peers on this Host;
    // unknown peers still fall back to the fail-closed ReadOnly default.
    for peer in &allowed_peer_ids {
        if !peer.trim().is_empty() {
            hub.grant_access(peer, AccessTier::Approve, ALL_AGENTS);
        }
    }

    let (stop_tx, stop_rx) = watch::channel(false);
    let shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>> = Arc::new(Mutex::new(None));
    let peer_acl: Arc<RwLock<PeerAcl>> = Arc::new(RwLock::new(default_peer_acl(&allowed_peer_ids)));
    let desired_allowed_peers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(allowed_peer_ids));
    let local_addrs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let bridge_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_BRIDGE_RPCS));

    // Spawn the bounded loopback HTTP-to-Kotlin callback bridge.
    let mut http_stop = stop_rx.clone();
    let cb_http = cb.clone();
    let token_http = bridge_token.clone();
    let sem_http = Arc::clone(&bridge_sem);
    rt.spawn(async move {
        loop {
            let accepted = tokio::select! {
                biased;
                _ = wait_mobile_stop(&mut http_stop) => break,
                res = listener.accept() => res,
            };
            let Ok((stream, _)) = accepted else { break };
            let _ = stream.set_nodelay(true);
            let cb_conn = cb_http.clone();
            let tok_conn = token_http.clone();
            let sem_conn = Arc::clone(&sem_http);
            tokio::spawn(async move {
                if let Err(e) =
                    handle_loopback_a2a_bridge(stream, &tok_conn, cb_conn, sem_conn).await
                {
                    debug!(error = %e, "mobile A2A loopback bridge conn ended");
                }
            });
        }
    });

    // Spawn the QUIC Host accept loop serving `ALPN_AETHER_TUNNEL_V1` with `AgentHubService`.
    let pool_loop = Arc::clone(&pool);
    let ep_slot = Arc::clone(&shared_endpoint);
    let desired_slot = Arc::clone(&desired_allowed_peers);
    let addrs_slot = Arc::clone(&local_addrs);
    let hub_loop = Arc::clone(&hub);
    let peer_acl_loop = Arc::clone(&peer_acl);
    let cb_loop = cb;
    let rt_loop = Arc::clone(&rt);
    let ep_id_loop = endpoint_id.clone();
    let dev_loop = device_name;
    let stop_tx_loop = stop_tx.clone();
    let mut quic_stop = stop_rx;
    rt.spawn(async move {
        cb_loop.on_status_blocking(
            &rt_loop,
            true,
            ep_id_loop.clone(),
            Vec::new(),
            "正在启动 A2A Hub 节点…".to_string(),
        );
        let endpoint = match pool_loop
            .acquire(&transport, Role::Host, Some(quic_stop.clone()))
            .await
        {
            Ok(ep) => ep,
            Err(e) => {
                // Stop loopback bridge listener immediately so it never leaks on startup failure.
                let _ = stop_tx_loop.send(true);
                cb_loop.on_status_blocking(
                    &rt_loop,
                    false,
                    ep_id_loop,
                    Vec::new(),
                    format!("A2A 节点启动失败：{e}"),
                );
                return;
            }
        };
        // Re-apply latest desired_allowed_peers in case set_allowed_peers raced with acquire().
        let latest_peers = desired_slot.lock().map(|g| g.clone()).unwrap_or_default();
        endpoint.set_allowed_peer_ids(latest_peers);
        if let Ok(mut g) = ep_slot.lock() {
            *g = Some(endpoint.clone());
        }
        hub_loop.set_shared_endpoint(Some(endpoint.clone()));

        let relay_online = tokio::select! {
            online = endpoint.wait_online(Duration::from_secs(5)) => online,
            _ = wait_mobile_stop(&mut quic_stop) => {
                hub_loop.set_shared_endpoint(None);
                if let Ok(mut g) = ep_slot.lock() {
                    *g = None;
                }
                endpoint.release().await;
                cb_loop.on_status_blocking(
                    &rt_loop,
                    false,
                    ep_id_loop,
                    Vec::new(),
                    "A2A 节点已停止".to_string(),
                );
                return;
            }
        };

        let addrs: Vec<String> = endpoint
            .endpoint_addr()
            .ip_addrs()
            .map(|a| a.to_string())
            .collect();
        if let Ok(mut g) = addrs_slot.lock() {
            *g = addrs.clone();
        }
        cb_loop.on_status_blocking(
            &rt_loop,
            true,
            ep_id_loop.clone(),
            addrs,
            if relay_online {
                "A2A Hub 节点已就绪（局域网 + 中继）".to_string()
            } else {
                "A2A Hub 节点已就绪（局域网直连）".to_string()
            },
        );

        let caps = TunnelCapabilities {
            allow_port_forward: false,
            allow_lan_forward_targets: false,
            allow_remote_terminal: false,
            allow_file_transfer: false,
        };
        let tunnel_ctx = TunnelHostContext::new(dev_loop, Arc::new(RwLock::new(caps)), None)
            .with_peer_acl(Arc::clone(&peer_acl_loop))
            .with_agent_hub(Arc::clone(&hub_loop));

        let mut inbound = tokio::task::JoinSet::new();
        let (host_lifetime, _) = watch::channel(());

        loop {
            while inbound.try_join_next().is_some() {}
            let conn = tokio::select! {
                biased;
                _ = wait_mobile_stop(&mut quic_stop) => break,
                accepted = endpoint.accept_authorized() => match accepted {
                    Ok(c) => c,
                    Err(e) => {
                        warn!(error = %e, "mobile A2A host accept loop ended");
                        break;
                    }
                }
            };
            if conn.is_tunnel() {
                let ctx_c = tunnel_ctx.clone();
                let mut shutdown = host_lifetime.subscribe();
                inbound.spawn(async move {
                    tokio::select! {
                        _ = serve_tunnel_connection(conn.clone(), ctx_c) => {},
                        _ = shutdown.changed() => conn.close(0, b"mobile a2a host stopped"),
                    }
                });
            } else {
                conn.close(0, b"desktop capture not hosted on A2A-only node");
            }
        }

        let _ = stop_tx_loop.send(true);
        hub_loop.set_shared_endpoint(None);
        if let Ok(mut g) = ep_slot.lock() {
            *g = None;
        }
        endpoint.set_allowed_peer_ids(Vec::new());
        drop(host_lifetime);
        let _ = tokio::time::timeout(Duration::from_secs(4), async {
            while inbound.join_next().await.is_some() {}
        })
        .await;
        endpoint.release().await;
        cb_loop.on_status_blocking(
            &rt_loop,
            false,
            ep_id_loop,
            Vec::new(),
            "A2A 节点已停止".to_string(),
        );
    });

    Ok(Arc::new(MobileAgentHostSession {
        _runtime: rt,
        stop_tx,
        endpoint_id,
        bridge_base_url,
        bridge_token,
        hub,
        shared_endpoint,
        desired_allowed_peers,
        peer_acl,
        local_addrs,
    }))
}

async fn handle_loopback_a2a_bridge(
    mut stream: TcpStream,
    expected_token: &str,
    callback: HostCallbackAdapter,
    concurrency: Arc<Semaphore>,
) -> anyhow::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if buf.len() > 32 * 1024 {
            write_http(&mut stream, "431 Request Header Fields Too Large", b"{}").await?;
            return Ok(());
        }
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut tmp)).await??;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/").split('?').next().unwrap_or("/");

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let auth_ok = headers
        .get("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .is_some_and(|tok| constant_time_eq(tok.trim().as_bytes(), expected_token.as_bytes()));
    if !auth_ok {
        write_http(
            &mut stream,
            "401 Unauthorized",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"unauthorized"}}"#,
        )
        .await?;
        return Ok(());
    }

    if headers
        .get("transfer-encoding")
        .is_some_and(|te| te.to_ascii_lowercase().contains("chunked"))
    {
        write_http(
            &mut stream,
            "501 Not Implemented",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"chunked transfer encoding not supported"}}"#,
        )
        .await?;
        return Ok(());
    }

    let Some(content_len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    else {
        write_http(
            &mut stream,
            "411 Length Required",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"missing Content-Length"}}"#,
        )
        .await?;
        return Ok(());
    };
    if content_len > 8 * 1024 * 1024 {
        write_http(
            &mut stream,
            "413 Payload Too Large",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"body too large"}}"#,
        )
        .await?;
        return Ok(());
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let to_read = (content_len - body.len()).min(tmp.len());
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut tmp[..to_read]))
            .await??;
        if n == 0 {
            write_http(
                &mut stream,
                "400 Bad Request",
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"truncated HTTP request body"}}"#,
            )
            .await?;
            return Ok(());
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    // Expected path: `/a2a/<agent_id>/rpc`
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    if method != "POST" || segs.len() != 3 || segs[0] != "a2a" || segs[2] != "rpc" {
        write_http(
            &mut stream,
            "404 Not Found",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32601,"message":"route not found"}}"#,
        )
        .await?;
        return Ok(());
    }

    let Ok(_permit) = concurrency.acquire_owned().await else {
        write_http(
            &mut stream,
            "503 Service Unavailable",
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32010,"message":"bridge shutting down"}}"#,
        )
        .await?;
        return Ok(());
    };

    let agent_id = segs[1].to_string();
    let rpc_body = String::from_utf8_lossy(&body).to_string();
    let reply = match callback {
        HostCallbackAdapter::V1(cb) => {
            tokio::task::spawn_blocking(move || cb.on_agent_rpc(agent_id, rpc_body)).await
        }
        HostCallbackAdapter::V2(cb) => {
            let ctx = MobileAgentRpcContextV2 {
                request_id: headers
                    .get("x-aether-request-id")
                    .cloned()
                    .unwrap_or_default(),
                agent_id,
                jsonrpc_body: rpc_body,
                caller_peer: headers
                    .get("x-aether-caller-peer")
                    .cloned()
                    .unwrap_or_default(),
                caller_agent: headers
                    .get("x-aether-caller-agent")
                    .filter(|s| !s.is_empty())
                    .cloned(),
                caller_kind: headers
                    .get("x-aether-caller-kind")
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| "remote_peer".to_string()),
                trace_id: headers
                    .get("x-aether-trace-id")
                    .cloned()
                    .unwrap_or_default(),
                hop_count: headers
                    .get("x-aether-hop-count")
                    .and_then(|v| v.parse::<u8>().ok())
                    .unwrap_or(0),
                risk_tier: headers
                    .get("x-aether-risk-tier")
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| "T0".to_string()),
                canonical_args_sha256: headers
                    .get("x-aether-canonical-args-sha256")
                    .cloned()
                    .unwrap_or_default(),
                audit_anchor_hash: headers
                    .get("x-aether-audit-anchor")
                    .filter(|s| !s.is_empty())
                    .cloned(),
            };
            tokio::task::spawn_blocking(move || cb.on_agent_rpc_v2(ctx)).await
        }
    }
    .unwrap_or_else(|e| {
        let escaped = json_escape_str(&format!("agent callback panicked: {e}"));
        format!(r#"{{"jsonrpc":"2.0","id":null,"error":{{"code":-32010,"message":{escaped}}}}}"#)
    });
    write_http(&mut stream, "200 OK", reply.as_bytes()).await?;
    Ok(())
}

async fn write_http(stream: &mut TcpStream, status: &str, body: &[u8]) -> anyhow::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         Cache-Control: no-store\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AetherMobileCore;

    struct EchoHostCallback {
        ready_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<String>>>>,
        rpc_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl MobileAgentHostCallback for EchoHostCallback {
        fn on_status(
            &self,
            running: bool,
            _endpoint_id: String,
            local_addrs: Vec<String>,
            _message: String,
        ) {
            if running && !local_addrs.is_empty() {
                if let Some(tx) = self.ready_tx.lock().ok().and_then(|mut g| g.take()) {
                    let _ = tx.send(local_addrs);
                }
            }
        }

        fn on_agent_rpc(&self, agent_id: String, jsonrpc_body: String) -> String {
            self.rpc_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            format!(
                r#"{{"jsonrpc":"2.0","id":"1","result":{{"id":"task_mobile_1","contextId":"ctx_1","status":{{"state":"completed","message":{{"role":"agent","parts":[{{"kind":"text","text":"mobile:{agent_id}:ok ({} bytes)"}}]}},"timestamp":"0"}}}}}}"#,
                jsonrpc_body.len()
            )
        }
    }

    #[test]
    fn mobile_agent_host_and_client_roundtrip_over_quic() {
        let base =
            std::env::temp_dir().join(format!("aether-mobile-a2a-test-{}", std::process::id()));
        let host_dir = base.join("host");
        let client_dir = base.join("client");
        let unauth_dir = base.join("unauth");
        let _ = std::fs::remove_dir_all(&base);

        let host_core =
            AetherMobileCore::new_loopback(host_dir.to_string_lossy().into(), "Pico-Test".into())
                .expect("host core");
        let client_core =
            AetherMobileCore::new_loopback(client_dir.to_string_lossy().into(), "PC-Test".into())
                .expect("client core");
        let unauth_core =
            AetherMobileCore::new_loopback(unauth_dir.to_string_lossy().into(), "Stranger".into())
                .expect("unauth core");

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let rpc_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // Start with empty allowlist, then call set_allowed_peers immediately (exercises pre-acquire sync).
        let host_session = host_core
            .start_agent_hub_host(
                String::new(),
                String::new(),
                Vec::new(),
                vec![MobileLocalAgentSpec {
                    id: "spatial-assistant".into(),
                    name: "Spatial Voice Assistant".into(),
                    description: "Pico Space Pro built-in Pi-Core voice agent".into(),
                    skills: vec!["spatial".into(), "voice".into(), "acp".into()],
                    model: "pi-core".into(),
                    expose_to_peers: true,
                }],
                Box::new(EchoHostCallback {
                    ready_tx: Mutex::new(Some(ready_tx)),
                    rpc_calls: Arc::clone(&rpc_calls),
                }),
            )
            .expect("start mobile agent host");
        host_session.set_allowed_peers(vec![client_core.local_endpoint_id()]);

        let addrs = ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("host local addrs ready");
        let direct_addr = addrs
            .iter()
            .find(|a| a.starts_with("127.0.0.1:") || !a.contains('['))
            .cloned()
            .unwrap_or_else(|| addrs[0].clone());

        // Unauthorized peer must be rejected.
        assert!(unauth_core
            .query_remote_agent_catalog(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                None,
            )
            .is_err());

        let catalog = client_core
            .query_remote_agent_catalog(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                None,
            )
            .expect("query catalog over QUIC");
        assert!(catalog.ok && catalog.hub_enabled);
        assert_eq!(catalog.agents.len(), 1);
        assert_eq!(catalog.agents[0].id, "spatial-assistant");

        // T2 mutating RPC (`message/send`) over v1 `AgentRpc (0x18)` must be rejected with -32011
        // and must NOT invoke the host callback (v2 FFI approval API is scheduled for T+2).
        let t2_rpc_body = r#"{"jsonrpc":"2.0","id":"1","method":"message/send","params":{"message":{"role":"user","parts":[{"kind":"text","text":"switch to cinema"}]}}}"#;
        let t2_resp = client_core
            .call_remote_agent_rpc(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_rpc_body.into(),
                Some("codex".into()),
            )
            .expect("v1 T2 RPC framed response over QUIC");
        let expected_bypass_code =
            aether_core::protocol::approval::HitlErrorCode::ApprovalBypassRejected.code();
        assert_eq!(expected_bypass_code, -32011);
        assert!(
            !t2_resp.ok,
            "v1 T2 message/send must be rejected, got ok=true: {t2_resp:?}"
        );
        assert!(
            t2_resp
                .jsonrpc_body
                .contains(&format!(r#""code":{expected_bypass_code}"#)),
            "expected JSON-RPC error code -32011, got: {}",
            t2_resp.jsonrpc_body
        );
        assert!(
            t2_resp.error.is_some(),
            "expected non-empty error summary on v1 rejection: {t2_resp:?}"
        );
        assert_eq!(
            rpc_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "rejected v1 T2 request must not invoke host callback"
        );

        // T0 read-only RPC (`workspace.get_state`) over v1 `AgentRpc (0x18)` must complete a full
        // QUIC -> Host -> loopback HTTP bridge -> host callback roundtrip.
        let t0_rpc_body =
            r#"{"jsonrpc":"2.0","id":"2","method":"workspace.get_state","params":{}}"#;
        let t0_resp = client_core
            .call_remote_agent_rpc(
                host_core.local_endpoint_id(),
                direct_addr,
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t0_rpc_body.into(),
                Some("codex".into()),
            )
            .expect("v1 T0 RPC roundtrip over QUIC");
        assert!(
            t0_resp.ok,
            "T0 read-only RPC must succeed over v1: {t0_resp:?}"
        );
        assert!(t0_resp.jsonrpc_body.contains("mobile:spatial-assistant:ok"));
        assert_eq!(
            rpc_calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "allowed T0 request must invoke host callback exactly once"
        );

        host_session.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn loopback_bridge_rejects_unauthorized_missing_len_and_truncated_body() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let sem = Arc::new(Semaphore::new(2));
            let cb = HostCallbackAdapter::V1(Arc::new(EchoHostCallback {
                ready_tx: Mutex::new(None),
                rpc_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }));

            let server = tokio::spawn(async move {
                for _ in 0..3 {
                    let (stream, _) = listener.accept().await.unwrap();
                    let _ = handle_loopback_a2a_bridge(
                        stream,
                        "secret-token",
                        cb.clone(),
                        Arc::clone(&sem),
                    )
                    .await;
                }
            });

            // 1. Unauthorized -> 401
            let mut s1 = TcpStream::connect(addr).await.unwrap();
            s1.write_all(b"POST /a2a/test/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            let mut r1 = String::new();
            s1.read_to_string(&mut r1).await.unwrap();
            assert!(r1.starts_with("HTTP/1.1 401"));

            // 2. Missing Content-Length -> 411
            let mut s2 = TcpStream::connect(addr).await.unwrap();
            s2.write_all(
                b"POST /a2a/test/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-token\r\n\r\n",
            )
            .await
            .unwrap();
            let mut r2 = String::new();
            s2.read_to_string(&mut r2).await.unwrap();
            assert!(r2.starts_with("HTTP/1.1 411"));

            // 3. Truncated body (EOF before Content-Length) -> 400
            let mut s3 = TcpStream::connect(addr).await.unwrap();
            s3.write_all(
                b"POST /a2a/test/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-token\r\nContent-Length: 50\r\n\r\n{partial",
            )
            .await
            .unwrap();
            s3.shutdown().await.unwrap();
            let mut r3 = String::new();
            s3.read_to_string(&mut r3).await.unwrap();
            assert!(r3.starts_with("HTTP/1.1 400"));

            server.await.unwrap();
        });
    }

    struct V2TestHostCallback {
        ready_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<String>>>>,
        rpc_calls: Arc<std::sync::atomic::AtomicUsize>,
        rpc_threads: Arc<Mutex<Vec<String>>>,
        rpc_contexts: Arc<Mutex<Vec<MobileAgentRpcContextV2>>>,
        challenges: Arc<Mutex<Vec<MobileApprovalChallenge>>>,
        challenge_threads: Arc<Mutex<Vec<String>>>,
        cancels: Arc<Mutex<Vec<(String, String, String)>>>,
        cancel_threads: Arc<Mutex<Vec<String>>>,
        status_threads: Arc<Mutex<Vec<String>>>,
        challenge_tx: Mutex<Option<std::sync::mpsc::Sender<MobileApprovalChallenge>>>,
        cancel_tx: Mutex<Option<std::sync::mpsc::Sender<(String, String, String)>>>,
    }

    impl MobileAgentHostCallbackV2 for V2TestHostCallback {
        fn on_status(
            &self,
            running: bool,
            _endpoint_id: String,
            local_addrs: Vec<String>,
            _message: String,
        ) {
            if let Ok(mut g) = self.status_threads.lock() {
                g.push(
                    std::thread::current()
                        .name()
                        .unwrap_or("unnamed")
                        .to_string(),
                );
            }
            if running && !local_addrs.is_empty() {
                if let Some(tx) = self.ready_tx.lock().ok().and_then(|mut g| g.take()) {
                    let _ = tx.send(local_addrs);
                }
            }
        }

        fn on_agent_rpc_v2(&self, ctx: MobileAgentRpcContextV2) -> String {
            self.rpc_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Ok(mut g) = self.rpc_threads.lock() {
                g.push(
                    std::thread::current()
                        .name()
                        .unwrap_or("unnamed")
                        .to_string(),
                );
            }
            if let Ok(mut g) = self.rpc_contexts.lock() {
                g.push(ctx.clone());
            }
            format!(
                r#"{{"jsonrpc":"2.0","id":"1","result":{{"id":"task_v2","contextId":"ctx_v2","status":{{"state":"completed","message":{{"role":"agent","parts":[{{"kind":"text","text":"v2:{}:tier={}"}}]}},"timestamp":"0"}}}}}}"#,
                ctx.agent_id, ctx.risk_tier
            )
        }

        fn on_approval_required(&self, challenge: MobileApprovalChallenge) {
            if let Ok(mut g) = self.challenge_threads.lock() {
                g.push(
                    std::thread::current()
                        .name()
                        .unwrap_or("unnamed")
                        .to_string(),
                );
            }
            if let Ok(mut g) = self.challenges.lock() {
                g.push(challenge.clone());
            }
            if let Some(tx) = self.challenge_tx.lock().ok().and_then(|mut g| g.take()) {
                let _ = tx.send(challenge);
            }
        }

        fn on_cancel_rpc(&self, request_id: String, task_id: String, reason: String) {
            if let Ok(mut g) = self.cancel_threads.lock() {
                g.push(
                    std::thread::current()
                        .name()
                        .unwrap_or("unnamed")
                        .to_string(),
                );
            }
            if let Ok(mut g) = self.cancels.lock() {
                g.push((request_id.clone(), task_id.clone(), reason.clone()));
            }
            if let Some(tx) = self.cancel_tx.lock().ok().and_then(|mut g| g.take()) {
                let _ = tx.send((request_id, task_id, reason));
            }
        }
    }

    struct V2TestHarness {
        cb: Box<V2TestHostCallback>,
        ready_rx: std::sync::mpsc::Receiver<Vec<String>>,
        ch_rx: std::sync::mpsc::Receiver<MobileApprovalChallenge>,
        cancel_rx: std::sync::mpsc::Receiver<(String, String, String)>,
        rpc_calls: Arc<std::sync::atomic::AtomicUsize>,
        rpc_threads: Arc<Mutex<Vec<String>>>,
        challenge_threads: Arc<Mutex<Vec<String>>>,
        cancel_threads: Arc<Mutex<Vec<String>>>,
        status_threads: Arc<Mutex<Vec<String>>>,
        rpc_contexts: Arc<Mutex<Vec<MobileAgentRpcContextV2>>>,
    }

    fn make_v2_cb() -> V2TestHarness {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (ch_tx, ch_rx) = std::sync::mpsc::channel();
        let (cancel_tx, cancel_rx) = std::sync::mpsc::channel();
        let rpc_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rpc_threads = Arc::new(Mutex::new(Vec::new()));
        let challenge_threads = Arc::new(Mutex::new(Vec::new()));
        let cancel_threads = Arc::new(Mutex::new(Vec::new()));
        let status_threads = Arc::new(Mutex::new(Vec::new()));
        let rpc_contexts = Arc::new(Mutex::new(Vec::new()));
        let cb = Box::new(V2TestHostCallback {
            ready_tx: Mutex::new(Some(ready_tx)),
            rpc_calls: Arc::clone(&rpc_calls),
            rpc_threads: Arc::clone(&rpc_threads),
            rpc_contexts: Arc::clone(&rpc_contexts),
            challenges: Arc::new(Mutex::new(Vec::new())),
            challenge_threads: Arc::clone(&challenge_threads),
            cancels: Arc::new(Mutex::new(Vec::new())),
            cancel_threads: Arc::clone(&cancel_threads),
            status_threads: Arc::clone(&status_threads),
            challenge_tx: Mutex::new(Some(ch_tx)),
            cancel_tx: Mutex::new(Some(cancel_tx)),
        });
        V2TestHarness {
            cb,
            ready_rx,
            ch_rx,
            cancel_rx,
            rpc_calls,
            rpc_threads,
            challenge_threads,
            cancel_threads,
            status_threads,
            rpc_contexts,
        }
    }

    #[test]
    fn hitl_error_code_and_ttl_helpers_match_frozen_contract() {
        assert_eq!(
            hitl_error_code_name(-32005).as_deref(),
            Some("APPROVAL_REQUIRED")
        );
        assert_eq!(
            hitl_error_code_name(-32006).as_deref(),
            Some("APPROVAL_DENIED")
        );
        assert_eq!(
            hitl_error_code_name(-32007).as_deref(),
            Some("APPROVAL_EXPIRED")
        );
        assert_eq!(
            hitl_error_code_name(-32008).as_deref(),
            Some("AUDIT_SINK_UNAVAILABLE")
        );
        assert_eq!(
            hitl_error_code_name(-32009).as_deref(),
            Some("REQUEST_CANCELED_OR_TIMED_OUT")
        );
        assert_eq!(
            hitl_error_code_name(-32010).as_deref(),
            Some("UPSTREAM_OR_CALLBACK_ERROR")
        );
        assert_eq!(
            hitl_error_code_name(-32011).as_deref(),
            Some("APPROVAL_BYPASS_REJECTED")
        );
        assert_eq!(hitl_error_code_name(-32001), None);
        assert_eq!(hitl_approval_ttl_ms("T0".into()), None);
        assert_eq!(hitl_approval_ttl_ms("T1".into()), Some(120_000));
        assert_eq!(hitl_approval_ttl_ms("T2".into()), Some(120_000));
        assert_eq!(hitl_approval_ttl_ms("T3".into()), Some(60_000));
        assert_eq!(hitl_grant_ttl_ms(), 15_000);
    }

    #[test]
    fn hitl_v2_ffi_roundtrip_negatives_and_background_thread_contract() {
        let base = std::env::temp_dir().join(format!(
            "aether-mobile-hitl-v2-test-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let host_core = AetherMobileCore::new_loopback(
            base.join("host").to_string_lossy().into(),
            "Pico-V2".into(),
        )
        .expect("host core");
        let owner_core = AetherMobileCore::new_loopback(
            base.join("owner").to_string_lossy().into(),
            "Owner".into(),
        )
        .expect("owner core");
        let other_core = AetherMobileCore::new_loopback(
            base.join("other").to_string_lossy().into(),
            "Other".into(),
        )
        .expect("other core");

        let V2TestHarness {
            cb,
            ready_rx,
            ch_rx,
            cancel_rx,
            rpc_calls,
            rpc_threads,
            challenge_threads,
            cancel_threads,
            status_threads,
            rpc_contexts,
        } = make_v2_cb();
        let host_session = host_core
            .start_agent_hub_host_v2(
                String::new(),
                String::new(),
                vec![
                    owner_core.local_endpoint_id(),
                    other_core.local_endpoint_id(),
                ],
                vec![MobileLocalAgentSpec {
                    id: "spatial-assistant".into(),
                    name: "Spatial Assistant".into(),
                    description: "HITL v2 test agent".into(),
                    skills: vec!["spatial".into()],
                    model: "pi-core".into(),
                    expose_to_peers: true,
                }],
                None,
                cb,
            )
            .expect("start v2 host");
        let addrs = ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("host ready");
        let direct_addr = addrs
            .iter()
            .find(|a| a.starts_with("127.0.0.1:") || !a.contains('['))
            .cloned()
            .unwrap_or_else(|| addrs[0].clone());

        let t2_body = r#"{"jsonrpc":"2.0","id":"1","method":"message/send","params":{"message":{"role":"user","parts":[{"kind":"text","text":"open cinema"}]}}}"#;

        // 1. Unapproved T2 RPC returns -32005 + input-required + challenge; fires on_approval_required.
        let r_unapproved = owner_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-v2-1".into()),
                Some("req-v2-1".into()),
                1,
                None,
            )
            .expect("v2 unapproved call");
        assert!(!r_unapproved.ok);
        assert_eq!(r_unapproved.error_code, Some(-32005));
        assert!(r_unapproved.jsonrpc_body.contains("input-required"));
        let challenge = r_unapproved.challenge.expect("challenge returned");
        assert_eq!(challenge.risk_tier, "T2");
        assert!(challenge.requires_physical_confirm);
        let observed_ch = ch_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("on_approval_required fired");
        assert_eq!(observed_ch.challenge_id, challenge.challenge_id);
        assert_eq!(rpc_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(host_session.list_pending_approvals().len(), 1);

        // 2. Voice confirmation cannot approve T2 (-32011).
        let voice_attempt = host_session.submit_approval_decision(MobileApprovalDecision {
            challenge_id: challenge.challenge_id.clone(),
            request_id: challenge.request_id.clone(),
            mode: "approve_once".into(),
            channel: "voice_hint_only".into(),
            approver_id: "host-user".into(),
            decided_at_unix_ms: now_unix_ms(),
            reason: None,
        });
        assert_eq!(voice_attempt.error_code, Some(-32011));
        assert!(voice_attempt.ticket.is_none());

        // 3. Cross-peer 0x1C decision (deny/cancel/approve_once/timeout) & 0x1D query rejected (-32011).
        for mode in ["deny", "cancel", "approve_once", "timeout"] {
            let ev = other_core
                .send_remote_approval_decision(
                    host_core.local_endpoint_id(),
                    direct_addr.clone(),
                    String::new(),
                    String::new(),
                    MobileApprovalDecision {
                        challenge_id: challenge.challenge_id.clone(),
                        request_id: challenge.request_id.clone(),
                        mode: mode.into(),
                        channel: "voice_hint_only".into(),
                        approver_id: other_core.local_endpoint_id(),
                        decided_at_unix_ms: now_unix_ms(),
                        reason: None,
                    },
                )
                .expect("0x1C response");
            assert_eq!(ev.error_code, Some(-32011), "cross-peer mode {mode}");
            assert!(ev.ticket.is_none());
        }
        let other_status = other_core
            .query_remote_approval_status(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                challenge.challenge_id.clone(),
                challenge.request_id.clone(),
            )
            .expect("0x1D non-owner response");
        assert_eq!(other_status.error_code, Some(-32011));
        assert!(other_status.ticket.is_none());

        // 4. Local host physical approval issues single-use ticket (approve_once, 15s TTL).
        let approved = host_session.submit_approval_decision(MobileApprovalDecision {
            challenge_id: challenge.challenge_id.clone(),
            request_id: challenge.request_id.clone(),
            mode: "approve_once".into(),
            channel: "physical_confirm".into(),
            approver_id: "host-user".into(),
            decided_at_unix_ms: now_unix_ms(),
            reason: None,
        });
        assert_eq!(approved.state, "approved");
        let ticket = approved.ticket.expect("signed one-time ticket");
        assert_eq!(ticket.mode, "approve_once");
        assert_eq!(ticket.channel, "physical_confirm");
        assert_eq!(
            ticket
                .expires_at_unix_ms
                .saturating_sub(ticket.issued_at_unix_ms),
            15_000
        );

        // 5. Forged ticket rejected (-32011).
        let mut forged = ticket.clone();
        forged.signature_hex = "0".repeat(64);
        let r_forged = owner_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-v2-1".into()),
                Some("req-v2-1".into()),
                1,
                Some(forged),
            )
            .expect("forged ticket response");
        assert_eq!(r_forged.error_code, Some(-32011));
        assert_eq!(rpc_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        // 6. Cross-peer use of owner's valid ticket rejected (-32011).
        let r_cross = other_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-v2-1".into()),
                Some("req-v2-1".into()),
                1,
                Some(ticket.clone()),
            )
            .expect("cross-peer ticket response");
        assert_eq!(r_cross.error_code, Some(-32011));
        assert_eq!(rpc_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        // 7. Owner executes T2 RPC with valid ticket -> invokes on_agent_rpc_v2 with full metadata.
        let r_ok = owner_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-v2-1".into()),
                Some("req-v2-1".into()),
                1,
                Some(ticket.clone()),
            )
            .expect("approved v2 RPC");
        assert!(r_ok.ok, "approved call must succeed: {r_ok:?}");
        assert!(r_ok.jsonrpc_body.contains("v2:spatial-assistant:tier=T2"));
        assert!(r_ok.audit_anchor_hash.is_some());
        assert_eq!(rpc_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let ctx = rpc_contexts.lock().unwrap()[0].clone();
        assert_eq!(ctx.request_id, "req-v2-1");
        assert_eq!(ctx.trace_id, "trace-v2-1");
        assert_eq!(ctx.risk_tier, "T2");
        assert_eq!(ctx.caller_peer, owner_core.local_endpoint_id());
        assert_eq!(ctx.caller_agent.as_deref(), Some("codex"));
        assert_eq!(ctx.canonical_args_sha256.len(), 64);

        // 8. Replaying the consumed single-use ticket rejected (-32011).
        let r_replay = owner_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-v2-1".into()),
                Some("req-v2-1".into()),
                1,
                Some(ticket),
            )
            .expect("replayed ticket response");
        assert_eq!(r_replay.error_code, Some(-32011));
        assert_eq!(rpc_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 9. Cancel semantics: pending challenge canceled by owner via 0x1C fires on_cancel_rpc.
        let r_pending_cancel = owner_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr.clone(),
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-v2-cancel".into()),
                Some("req-v2-cancel".into()),
                1,
                None,
            )
            .expect("challenge for cancel");
        let ch_cancel = r_pending_cancel.challenge.expect("challenge to cancel");
        let canceled = owner_core
            .send_remote_approval_decision(
                host_core.local_endpoint_id(),
                direct_addr,
                String::new(),
                String::new(),
                MobileApprovalDecision {
                    challenge_id: ch_cancel.challenge_id,
                    request_id: ch_cancel.request_id,
                    mode: "cancel".into(),
                    channel: "voice_hint_only".into(),
                    approver_id: owner_core.local_endpoint_id(),
                    decided_at_unix_ms: now_unix_ms(),
                    reason: Some("user dismissed".into()),
                },
            )
            .expect("owner cancel");
        assert_eq!(canceled.state, "canceled");
        assert_eq!(canceled.error_code, Some(-32009));
        let (c_req, c_task, _c_reason) = cancel_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("on_cancel_rpc fired");
        assert_eq!(c_req, "req-v2-cancel");
        assert_eq!(c_task, ch_cancel.task_id);

        // 10. Expired challenge returns -32007.
        let missing = host_session.query_approval_status("nonexistent".into(), "req-x".into());
        assert_eq!(missing.error_code, Some(-32007));

        // 11. Audit log exists, hash chain verifies cleanly, and tail anchor matches.
        assert!(host_session.audit_log_path().is_some());
        let verified = host_session
            .verify_audit_chain()
            .expect("verify audit chain");
        assert!(verified.valid, "audit chain must be valid: {verified:?}");
        assert!(verified.checked_entries >= 4);
        assert_eq!(
            host_session
                .audit_tail_anchor("trace-v2-1".into())
                .expect("tail anchor")
                .tail_hash,
            verified.tail_hash
        );

        // 12. Verify ALL callbacks ran on background `aether-mobile-rt` threads, not main thread.
        for (label, list) in [
            ("on_status", status_threads),
            ("on_agent_rpc_v2", rpc_threads),
            ("on_approval_required", challenge_threads),
            ("on_cancel_rpc", cancel_threads),
        ] {
            let names = list.lock().unwrap().clone();
            assert!(!names.is_empty(), "{label} should have been invoked");
            for name in &names {
                assert_eq!(
                    name, "aether-mobile-rt",
                    "{label} must run on aether-mobile-rt worker pool, got {name}"
                );
            }
        }

        host_session.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn hitl_v2_ffi_audit_unavailable_fails_closed_32008() {
        let base = std::env::temp_dir().join(format!(
            "aether-mobile-hitl-audit-fail-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let bad_audit_dir = base.join("audit-is-a-directory");
        std::fs::create_dir_all(&bad_audit_dir).expect("create blocking audit dir");

        let host_core = AetherMobileCore::new_loopback(
            base.join("host").to_string_lossy().into(),
            "Pico-Fail".into(),
        )
        .expect("host core");
        let client_core = AetherMobileCore::new_loopback(
            base.join("client").to_string_lossy().into(),
            "Client".into(),
        )
        .expect("client core");
        let V2TestHarness {
            cb,
            ready_rx,
            ch_rx,
            rpc_calls,
            ..
        } = make_v2_cb();
        let host_session = host_core
            .start_agent_hub_host_v2(
                String::new(),
                String::new(),
                vec![client_core.local_endpoint_id()],
                vec![MobileLocalAgentSpec {
                    id: "spatial-assistant".into(),
                    name: "Spatial Assistant".into(),
                    description: "Fail-closed audit test".into(),
                    skills: vec!["spatial".into()],
                    model: "pi-core".into(),
                    expose_to_peers: true,
                }],
                Some(bad_audit_dir.to_string_lossy().into()),
                cb,
            )
            .expect("start v2 host with unwritable audit path");
        let addrs = ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("host ready");
        let direct_addr = addrs
            .iter()
            .find(|a| a.starts_with("127.0.0.1:") || !a.contains('['))
            .cloned()
            .unwrap_or_else(|| addrs[0].clone());

        let t2_body = r#"{"jsonrpc":"2.0","id":"1","method":"message/send","params":{"message":{"role":"user","parts":[{"kind":"text","text":"delete files"}]}}}"#;
        let resp = client_core
            .call_remote_agent_rpc_v2(
                host_core.local_endpoint_id(),
                direct_addr,
                String::new(),
                String::new(),
                "spatial-assistant".into(),
                t2_body.into(),
                Some("codex".into()),
                Some("trace-audit-fail".into()),
                Some("req-audit-fail".into()),
                1,
                None,
            )
            .expect("fail-closed response");
        assert!(!resp.ok);
        assert_eq!(resp.error_code, Some(-32008));
        assert!(resp.challenge.is_none());
        assert_eq!(rpc_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(ch_rx.try_recv().is_err(), "no approval challenge on -32008");

        host_session.stop();
        let _ = std::fs::remove_dir_all(&base);
    }
}
