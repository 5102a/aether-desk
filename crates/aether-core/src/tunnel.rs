//! Headless non-GUI tunnel engine over `ALPN_AETHER_TUNNEL_V1`.
//!
//! Provides multiplexed TCP port forwarding (local & reverse), streaming remote command execution
//! (`exec`), interactive native PTY terminals (`portable-pty`), and SHA-256 verified bidirectional
//! file transfers over the exact same Ed25519-authenticated `iroh` QUIC connection.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::power::{
    is_valid_operation_id as is_valid_power_operation_id, PowerActionCoordinator,
    PowerActionExecutor, SystemPowerExecutor,
};
use aether_platform::current_os;
use aether_platform::privacy::PrivacyCurtainController;
use aether_protocol::agent::{
    AgentArtifactFetchRequest, AgentArtifactFrame, AgentArtifactHeader, AgentCatalogRequest,
    AgentCatalogResponse, AgentRpcRequest, AgentRpcResponse, AgentStreamFrame,
};
use aether_protocol::approval::{
    AgentRpcRequestV2, AgentRpcResponseV2, ApprovalDecisionPayload, ApprovalMode, ApprovalState,
    ApprovalStatusEvent, ApprovalStatusQuery, CallerKind, ConfirmationChannel, HitlErrorCode,
    AGENT_RPC_V2_VERSION,
};
use aether_protocol::control::{
    DirectPunchOffer, PathMode, PrivacyScreenConfig, PrivacyScreenStatus, RemotePowerAction,
};
use aether_protocol::tunnel::{
    is_valid_operation_id, AssistPairResponse, AuditLogEntry, AuditQueryRequest,
    AuditQueryResponse, BulkChannelOffer, BulkChannelPurpose, BulkChannelRequest, ExecEvent,
    ExecRequest, FileHashAlg, FilePullHeader, FilePullRequest, FilePushRequest, FileRawPullHeader,
    FileRawPullRequest, FileRawPushRequest, FileStreamFrame, FsEntry, FsListRequest,
    FsListResponse, FsMkdirRequest, FsRemoveRequest, FsRenameRequest, OperationAction,
    OperationQueryRequest, OperationRecord, OperationResponse, OperationStatus,
    OperationSubmitRequest, PeerPermissions, PowerActionRequest, PowerActionResponse,
    PowerActionWire, PtyClientMessage, PtyOpenRequest, PtyServerMessage,
    ReverseForwardAcceptHeader, ReverseForwardBindRequest, ReverseForwardBindResponse,
    TcpForwardRequest, TunnelCapabilities, TunnelInfoResponse, TunnelPingRequest,
    TunnelPingResponse, TunnelStatusResponse, TunnelStreamKind, TunnelVersionResponse,
    FILE_TRANSFER_CHUNK_BYTES, MAX_TUNNEL_FRAME_BYTES,
};
use aether_transport::direct_p2p::DirectPunchPrepared;
use aether_transport::iroh_backend::{
    read_framed_message, write_framed_message, AetherConnection, RecvStream, SendStream, VarInt,
};
use aether_transport::p2p_boost::discover_physical_ips;
use aether_transport::session::LinkMetrics;
use aether_transport::EndpointId;
use bytes::Bytes;
#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, OnceCell};
use tracing::{debug, info, warn};

use crate::audit::{sha256_hex, AuditLogger};
use crate::bulk_tcp::{
    build_bulk_tcp_candidates, dial_bulk_tcp, generate_bulk_crypto, pipe_tcp_and_bulk_tcp,
    recv_file_from_bulk_tcp, split_aead_tcp, stream_file_to_bulk_tcp, BulkTcpHub,
};
use crate::operation_ledger::{ClaimOutcome, OperationLedger};
use crate::peer_acl::PeerAcl;
use crate::CoreError;

/// Raw zero-copy file streaming chunk size (512 KiB) pipelined over a dedicated disk I/O thread.
const RAW_FILE_CHUNK_BYTES: usize = 512 * 1024;
/// QUIC stream reset error code emitted when a raw file transfer aborts mid-stream.
const STREAM_RESET_FILE_ABORT: u32 = 0xF11E;
/// TCP <-> QUIC port forwarding copy buffer size (256 KiB).
const TCP_FORWARD_BUF_BYTES: usize = 256 * 1024;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Host-side runtime context shared across all concurrent tunnel connections.
#[derive(Clone)]
pub struct TunnelHostContext {
    pub device_name: String,
    pub capabilities: Arc<RwLock<TunnelCapabilities>>,
    pub audit_tx: Option<mpsc::UnboundedSender<String>>,
    pub privacy: PrivacyCurtainController,
    pub audit_logger: Option<AuditLogger>,
    pub allow_power_control: Arc<AtomicBool>,
    /// Atomic per-peer authorization snapshot (permissions + expiries).
    pub peer_acl: Arc<RwLock<PeerAcl>>,
    pub agent_hub: Option<Arc<crate::agent_hub::AgentHubService>>,
    operation_ledger: OperationLedger,
    pub power_executor: Arc<dyn PowerActionExecutor>,
    pub power_coordinator: Arc<Mutex<PowerActionCoordinator>>,
    bulk_hub: Arc<OnceCell<Arc<BulkTcpHub>>>,
}

impl TunnelHostContext {
    pub fn new(
        device_name: impl Into<String>,
        capabilities: Arc<RwLock<TunnelCapabilities>>,
        audit_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> Self {
        Self {
            device_name: device_name.into(),
            capabilities,
            audit_tx,
            privacy: PrivacyCurtainController::new(),
            audit_logger: None,
            allow_power_control: Arc::new(AtomicBool::new(false)),
            peer_acl: Arc::new(RwLock::new(PeerAcl::default())),
            agent_hub: None,
            operation_ledger: OperationLedger::new(),
            power_executor: Arc::new(SystemPowerExecutor),
            power_coordinator: Arc::new(Mutex::new(PowerActionCoordinator::new())),
            bulk_hub: Arc::new(OnceCell::new()),
        }
    }

    pub fn with_privacy(mut self, privacy: PrivacyCurtainController) -> Self {
        self.privacy = privacy;
        self
    }

    pub fn with_audit_logger(mut self, logger: AuditLogger) -> Self {
        self.audit_logger = Some(logger);
        self
    }

    pub fn with_allow_power_control(mut self, allow: Arc<AtomicBool>) -> Self {
        self.allow_power_control = allow;
        self
    }

    pub fn with_peer_acl(mut self, peer_acl: Arc<RwLock<PeerAcl>>) -> Self {
        self.peer_acl = peer_acl;
        self
    }

    /// Shared host-side idempotent operation ledger (observable for diagnostics/tests).
    pub fn operation_ledger(&self) -> OperationLedger {
        self.operation_ledger.clone()
    }

    pub fn with_agent_hub(mut self, agent_hub: Arc<crate::agent_hub::AgentHubService>) -> Self {
        self.agent_hub = Some(agent_hub);
        self
    }

    pub fn with_power_executor(mut self, executor: Arc<dyn PowerActionExecutor>) -> Self {
        self.power_executor = executor;
        self
    }

    async fn ensure_bulk_hub(&self, loopback: bool) -> Result<Arc<BulkTcpHub>, CoreError> {
        self.bulk_hub
            .get_or_try_init(|| async {
                if loopback {
                    BulkTcpHub::bind_loopback().await
                } else {
                    BulkTcpHub::bind().await
                }
            })
            .await
            .cloned()
    }

    pub fn current_capabilities(&self) -> TunnelCapabilities {
        self.capabilities.read().map(|g| *g).unwrap_or_default()
    }

    /// Resolve the peer's live authorization against the atomic ACL snapshot. Missing peers are
    /// denied (fail-closed), as are expired legacy grants.
    pub fn peer_authorization(&self, peer_id: &str) -> Result<PeerPermissions, &'static str> {
        self.peer_authorization_at(peer_id, crate::app_config::now_unix_secs())
    }

    pub fn peer_authorization_at(
        &self,
        peer_id: &str,
        now_unix: u64,
    ) -> Result<PeerPermissions, &'static str> {
        let acl = self
            .peer_acl
            .read()
            .map_err(|_| "peer authorization state unavailable")?;
        acl.resolve(peer_id, now_unix)
    }

    pub fn is_peer_expired(&self, peer_id: &str) -> bool {
        let acl = match self.peer_acl.read() {
            Ok(acl) => acl,
            Err(_) => return true,
        };
        acl.is_expired(peer_id, crate::app_config::now_unix_secs())
    }

    pub fn record_structured_audit(
        &self,
        peer_id: &str,
        action: &str,
        detail: impl Into<String>,
        allowed: bool,
    ) {
        let peer_tag = audit_peer_tag(peer_id);
        let d = crate::audit::sanitize_audit_text(&detail.into(), 160);
        if let Some(logger) = &self.audit_logger {
            logger.record(&peer_tag, action, d.clone(), allowed);
        }
        self.log_audit(format!(
            "[{}] {} ({}): {}",
            if allowed { "OK" } else { "DENY" },
            action,
            peer_tag,
            d
        ));
    }

    fn log_audit(&self, msg: impl Into<String>) {
        let text = msg.into();
        info!(audit = %text, "tunnel host event");
        if let Some(tx) = &self.audit_tx {
            let _ = tx.send(text);
        }
    }
}

/// Privacy-safe peer tag for structured audit records (never persists the full endpoint id).
/// Already-formed `peer#<digest>` tags are returned unchanged so dispatch and handlers can share
/// one canonical tag without double hashing.
pub fn audit_peer_tag(peer_id: &str) -> String {
    let trimmed = peer_id.trim();
    if trimmed.eq_ignore_ascii_case("local") {
        return "local".to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("peer#") {
        if rest.len() == 12 && rest.chars().all(|c| c.is_ascii_hexdigit()) {
            return format!("peer#{}", rest.to_ascii_lowercase());
        }
    }
    let digest = sha256_hex(trimmed.to_ascii_lowercase().as_bytes());
    format!("peer#{}", &digest[..12])
}

fn audit_value_summary(label: &str, value: &str) -> String {
    let digest = sha256_hex(value.as_bytes());
    format!("{label}#{}", &digest[..12])
}

fn audit_path_summary(path: &str) -> String {
    let digest = sha256_hex(path.as_bytes());
    format!("len={} sha256={}", path.chars().count(), &digest[..12])
}

fn audit_command_summary(command: &str) -> String {
    let digest = sha256_hex(command.as_bytes());
    format!("len={} sha256={}", command.chars().count(), &digest[..12])
}

/// Keep only the path-free prefix of a human-readable denial reason for structured audit records.
/// Human-facing responses can keep full details, while persisted audit lines must never leak raw
/// absolute paths (the path itself is recorded separately as a hashed `audit_path_summary`).
fn audit_reason_head(reason: &str) -> &str {
    reason.split('：').next().unwrap_or(reason).trim()
}

/// Resolve a peer's effective permissions from explicit ACL maps.
///
/// A peer missing from the map is denied (fail-closed) and an expired grant (`now >= expires_at`)
/// is rejected.
pub fn resolve_peer_authorization(
    permissions: &HashMap<String, PeerPermissions>,
    expiries: &HashMap<String, Option<u64>>,
    peer_id: &str,
    now_unix: u64,
) -> Result<PeerPermissions, &'static str> {
    let key = peer_id.trim().to_ascii_lowercase();
    let perms = permissions
        .get(&key)
        .copied()
        .ok_or("peer is not in the authorized peer list")?;
    if expiries
        .get(&key)
        .copied()
        .flatten()
        .is_some_and(|exp| now_unix >= exp)
    {
        return Err("peer authorization has expired");
    }
    Ok(perms)
}

fn tunnel_stream_kind_label(kind: TunnelStreamKind) -> &'static str {
    match kind {
        TunnelStreamKind::Info => "info",
        TunnelStreamKind::TcpForward => "tcp_forward",
        TunnelStreamKind::ReverseForwardBind => "reverse_forward_bind",
        TunnelStreamKind::ReverseForwardAccept => "reverse_forward_accept",
        TunnelStreamKind::Exec => "exec",
        TunnelStreamKind::PtyShell => "pty",
        TunnelStreamKind::FilePush => "file_push",
        TunnelStreamKind::FilePull => "file_pull",
        TunnelStreamKind::FilePushRaw => "file_push_raw",
        TunnelStreamKind::FilePullRaw => "file_pull_raw",
        TunnelStreamKind::BulkChannelNegotiate => "bulk_channel",
        TunnelStreamKind::DirectUpgrade => "direct_upgrade",
        TunnelStreamKind::Version => "version",
        TunnelStreamKind::FsList => "fs_list",
        TunnelStreamKind::FsMkdir => "fs_mkdir",
        TunnelStreamKind::FsRemove => "fs_remove",
        TunnelStreamKind::FsRename => "fs_rename",
        TunnelStreamKind::Ping => "ping",
        TunnelStreamKind::PrivacyScreen => "privacy_screen",
        TunnelStreamKind::PowerAction => "power_action",
        TunnelStreamKind::AuditQuery => "audit_query",
        TunnelStreamKind::AssistPair => "assist_pair",
        TunnelStreamKind::AgentCatalog => "agent_catalog",
        TunnelStreamKind::AgentRpc => "agent_rpc",
        TunnelStreamKind::AgentRpcStream => "agent_rpc_stream",
        TunnelStreamKind::AgentArtifactFetch => "agent_artifact_fetch",
        TunnelStreamKind::ApprovalRequest => "approval_request",
        TunnelStreamKind::ApprovalDecision => "approval_decision",
        TunnelStreamKind::ApprovalStatus => "approval_status",
        TunnelStreamKind::OperationSubmit => "operation_submit",
        TunnelStreamKind::OperationQuery => "operation_query",
    }
}

/// Serve an authorized incoming `ALPN_AETHER_TUNNEL_V1` connection until it closes.
///
/// Each bidirectional QUIC stream carries an independent request (info, TCP forward, reverse bind,
/// command exec, interactive PTY shell, file push, or file pull) and runs concurrently.
pub async fn serve_tunnel_connection(conn: AetherConnection, ctx: TunnelHostContext) {
    // Compute the canonical privacy-safe audit tag once per connection. Dispatch and every stream
    // handler share this same `peer#<hash>` value; full endpoint ids stay in memory only.
    let conn = Arc::new(conn);
    // Remember an admission failure even across a later re-pair. The dispatch
    // gate can still audit the attempted stream type without reading its payload.
    let admission = ctx
        .peer_acl
        .write()
        .map_err(|_| "peer authorization state unavailable")
        .and_then(|mut acl| acl.register_tunnel(&conn));
    let peer_tag = audit_peer_tag(&conn.remote_id().to_string());
    ctx.log_audit(format!("已接入无画面隧道客户端 {peer_tag}"));

    loop {
        let (send, recv) = match conn.accept_raw_bi().await {
            Ok(pair) => pair,
            Err(e) => {
                debug!(peer = %peer_tag, error = %e, "tunnel accept_raw_bi ended");
                break;
            }
        };

        let conn_clone = conn.as_ref().clone();
        let ctx_clone = ctx.clone();
        let peer_tag = peer_tag.clone();
        tokio::spawn(async move {
            if let Err(err) =
                dispatch_host_stream(conn_clone, send, recv, ctx_clone, &peer_tag, admission).await
            {
                debug!(peer = %peer_tag, error = %err, "tunnel stream ended with error");
            }
        });
    }

    ctx.log_audit(format!("无画面隧道客户端 {peer_tag} 已断开"));
}

async fn dispatch_host_stream(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: TunnelHostContext,
    peer_tag: &str,
    admission: Result<(), &'static str>,
) -> Result<(), CoreError> {
    let mut tag = [0u8; 1];
    recv.read_exact(&mut tag)
        .await
        .map_err(|e| CoreError::Tunnel(format!("failed reading tunnel stream tag: {e}")))?;

    let kind = match TunnelStreamKind::try_from(tag[0]) {
        Ok(k) => k,
        Err(err) => {
            // Forward-compatibility: close only this single unsupported feature stream so a newer
            // client probing an unimplemented tunnel feature never breaks the rest of the session.
            debug!(
                peer = %peer_tag,
                tag = tag[0],
                "closing unsupported tunnel stream kind cleanly for cross-version compatibility"
            );
            let _ = send.finish();
            return Err(err.into());
        }
    };
    // Recheck the live ACL even for streams on an existing connection.
    let peer_full = conn.remote_id().to_string();
    if conn.is_closed() {
        return Err(CoreError::PermissionDenied("connection closed".into()));
    }
    let peer_perms = match admission.and_then(|()| ctx.peer_authorization(&peer_full)) {
        Ok(perms) => perms,
        Err(reason) => {
            ctx.record_structured_audit(
                peer_tag,
                "stream_access_denied",
                format!("{}: {reason}", tunnel_stream_kind_label(kind)),
                false,
            );
            let _ = send.finish();
            return Err(CoreError::PermissionDenied(reason.to_string()));
        }
    };
    match kind {
        TunnelStreamKind::Info => handle_host_info(&mut send, &ctx).await,
        TunnelStreamKind::TcpForward => {
            tokio::select! {
                biased;
                _ = conn.closed() => Ok(()),
                r = handle_host_tcp_forward(send, recv, &ctx, peer_tag, peer_perms) => r,
            }
        }
        TunnelStreamKind::ReverseForwardBind => {
            handle_host_reverse_bind(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::ReverseForwardAccept => Err(CoreError::Tunnel(
            "unexpected client-initiated ReverseForwardAccept".into(),
        )),
        TunnelStreamKind::Exec => tokio::select! {
            biased;
            _ = conn.closed() => Ok(()),
            r = handle_host_exec(send, recv, &ctx, peer_tag, peer_perms) => r,
        },
        TunnelStreamKind::PtyShell => tokio::select! {
            biased;
            _ = conn.closed() => Ok(()),
            r = handle_host_pty(send, recv, &ctx, peer_tag, peer_perms) => r,
        },
        TunnelStreamKind::FilePush => {
            handle_host_file_push(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::FilePull => {
            handle_host_file_pull(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::FilePushRaw => {
            handle_host_file_push_raw(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::FilePullRaw => {
            handle_host_file_pull_raw(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::BulkChannelNegotiate => {
            // The encrypted TCP socket can outlive QUIC unless explicitly scoped to it.
            tokio::select! {
                biased;
                _ = conn.closed() => Ok(()),
                r = handle_host_bulk_negotiate(conn.clone(), send, recv, &ctx, peer_tag, peer_perms) => r,
            }
        }
        TunnelStreamKind::DirectUpgrade => {
            handle_host_direct_upgrade(conn, send, recv, &ctx, peer_tag).await
        }
        TunnelStreamKind::Version => handle_host_version(&mut send).await,
        TunnelStreamKind::FsList => {
            handle_host_fs_list(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::FsMkdir => {
            handle_host_fs_mkdir(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::FsRemove => {
            handle_host_fs_remove(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::FsRename => {
            handle_host_fs_rename(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::Ping => handle_host_ping(send, recv, &ctx).await,
        TunnelStreamKind::PrivacyScreen => {
            handle_host_privacy_screen(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::PowerAction => {
            handle_host_power_action(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::AuditQuery => {
            handle_host_audit_query(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::ApprovalRequest => {
            handle_host_approval_request(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::ApprovalDecision => {
            handle_host_approval_decision(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::ApprovalStatus => {
            handle_host_approval_status(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::AssistPair => {
            // Keep the wire tag reserved. Never redeem a legacy code or mutate the ACL.
            ctx.record_structured_audit(peer_tag, "assist_pair", "retired", false);
            write_framed_message(
                &mut send,
                &AssistPairResponse {
                    ok: false,
                    host_name: String::new(),
                    expires_in_secs: 0,
                    error: Some("Pair on the host device instead".into()),
                },
            )
            .await?;
            let _ = send.finish();
            Ok(())
        }
        TunnelStreamKind::AgentCatalog => {
            handle_host_agent_catalog(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::AgentRpc => {
            handle_host_agent_rpc(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::AgentRpcStream => {
            handle_host_agent_rpc_stream(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::AgentArtifactFetch => {
            handle_host_agent_artifact_fetch(send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::OperationSubmit => {
            handle_host_operation_submit(conn, send, recv, &ctx, peer_tag, peer_perms).await
        }
        TunnelStreamKind::OperationQuery => {
            handle_host_operation_query(conn, send, recv, &ctx).await
        }
    }
}

async fn handle_host_agent_catalog(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: AgentCatalogRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before AgentCatalogRequest".into()))?;
    let peer_full = conn.remote_id().to_string();
    if !peer_perms.agent_hub {
        ctx.record_structured_audit(&peer_full, "agent_catalog", "permission denied", false);
        let resp = AgentCatalogResponse {
            ok: false,
            hub_enabled: false,
            device_name: ctx.device_name.clone(),
            endpoint_id: String::new(),
            os: current_os(),
            arch: std::env::consts::ARCH.to_string(),
            agents: Vec::new(),
            error: Some("权限不足：当前授权设备未开启 Agent Hub 访问权限".into()),
        };
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }
    let resp = match &ctx.agent_hub {
        Some(hub) => {
            let cat = hub.build_exposed_catalog(req.skill_filter.as_deref());
            ctx.log_audit(format!(
                "AgentCatalog({peer_tag}): hub_enabled={}, exposed_agents={}",
                cat.hub_enabled,
                cat.agents.len()
            ));
            cat
        }
        None => AgentCatalogResponse {
            ok: true,
            hub_enabled: false,
            device_name: ctx.device_name.clone(),
            endpoint_id: String::new(),
            os: current_os(),
            arch: std::env::consts::ARCH.to_string(),
            agents: Vec::new(),
            error: Some("Agent Hub 未在该 Host 上初始化".into()),
        },
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

fn extract_jsonrpc_error(body: &str) -> Option<(Option<i64>, String)> {
    let val = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let err = val.get("error")?;
    let code = err.get("code").and_then(serde_json::Value::as_i64);
    let message = err
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("AgentRpc returned a JSON-RPC error")
        .to_string();
    Some((code, message))
}

async fn handle_host_agent_rpc(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: AgentRpcRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before AgentRpcRequest".into()))?;
    let peer_full = conn.remote_id().to_string();
    if !peer_perms.agent_hub {
        ctx.record_structured_audit(
            &peer_full,
            "agent_rpc",
            format!(
                "agent={} denied",
                audit_value_summary("agent", &req.agent_id)
            ),
            false,
        );
        let resp = AgentRpcResponse {
            ok: false,
            jsonrpc_body: String::new(),
            error: Some("权限不足：当前授权设备未开启 Agent Hub 权限".into()),
        };
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }
    let resp = match &ctx.agent_hub {
        Some(hub) => {
            ctx.log_audit(format!(
                "AgentRpc({peer_tag}) -> agent={} (hop={})",
                req.agent_id, req.hop_count
            ));
            let body = hub
                .handle_local_a2a_rpc(
                    &req.agent_id,
                    &req.jsonrpc_body,
                    &peer_full,
                    req.caller_agent.as_deref(),
                    req.trace_id.as_deref(),
                    req.hop_count,
                    None,
                )
                .await;
            let (ok, error) = match extract_jsonrpc_error(&body) {
                Some((_code, msg)) => (false, Some(msg)),
                None => (true, None),
            };
            AgentRpcResponse {
                ok,
                jsonrpc_body: body,
                error,
            }
        }
        None => AgentRpcResponse {
            ok: false,
            jsonrpc_body: String::new(),
            error: Some("Agent Hub 未在该 Host 上运行".into()),
        },
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_agent_rpc_stream(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: AgentRpcRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before AgentRpcRequest (stream)".into()))?;
    let peer_full = conn.remote_id().to_string();
    if !peer_perms.agent_hub {
        ctx.record_structured_audit(
            &peer_full,
            "agent_rpc_stream",
            format!(
                "agent={} denied",
                audit_value_summary("agent", &req.agent_id)
            ),
            false,
        );
        write_framed_message(
            &mut send,
            &AgentStreamFrame::Error {
                message: "权限不足：当前授权设备未开启 Agent Hub 权限".into(),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let Some(hub) = ctx.agent_hub.clone() else {
        write_framed_message(
            &mut send,
            &AgentStreamFrame::Error {
                message: "Agent Hub 未在该 Host 上运行".into(),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    };
    ctx.log_audit(format!(
        "AgentRpcStream({peer_tag}) -> agent={} (hop={})",
        req.agent_id, req.hop_count
    ));
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let hub_run = Arc::clone(&hub);
    let peer_c = peer_full.clone();
    let worker = tokio::spawn(async move {
        hub_run
            .handle_local_a2a_rpc(
                &req.agent_id,
                &req.jsonrpc_body,
                &peer_c,
                req.caller_agent.as_deref(),
                req.trace_id.as_deref(),
                req.hop_count,
                Some(tx),
            )
            .await
    });
    let mut write_failed = false;
    while let Some(ev) = rx.recv().await {
        if write_framed_message(&mut send, &AgentStreamFrame::Event { data_json: ev })
            .await
            .is_err()
        {
            write_failed = true;
            break;
        }
    }
    if !write_failed {
        match worker.await {
            Ok(body) if extract_jsonrpc_error(&body).is_some() => {
                let _ = write_framed_message(&mut send, &AgentStreamFrame::Error { message: body })
                    .await;
            }
            Ok(_) => {
                let _ = write_framed_message(&mut send, &AgentStreamFrame::End).await;
            }
            Err(join_err) => {
                let err_body = serde_json::to_string(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": serde_json::Value::Null,
                    "error": {
                        "code": HitlErrorCode::UpstreamOrCallbackError.code(),
                        "message": format!("agent RPC stream task failed: {join_err}")
                    }
                }))
                .unwrap_or_default();
                let _ =
                    write_framed_message(&mut send, &AgentStreamFrame::Error { message: err_body })
                        .await;
            }
        }
    } else {
        let _ = worker.await;
    }
    let _ = send.finish();
    Ok(())
}

fn v2_error_response(
    request_id: &str,
    trace_id: &str,
    code: HitlErrorCode,
    message: impl Into<String>,
) -> AgentRpcResponseV2 {
    let message = message.into();
    let body = serde_json::to_string(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "error": {"code": code.code(), "message": message}
    }))
    .unwrap_or_default();
    AgentRpcResponseV2 {
        protocol_version: AGENT_RPC_V2_VERSION,
        request_id: request_id.to_string(),
        trace_id: trace_id.to_string(),
        ok: false,
        jsonrpc_body: body,
        error_code: Some(code.code()),
        error: Some(message),
        challenge: None,
        audit_anchor_hash: None,
    }
}

async fn handle_host_approval_request(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let mut req: AgentRpcRequestV2 = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before AgentRpcRequestV2".into()))?;
    let peer_full = conn.remote_id().to_string();
    if !peer_perms.agent_hub {
        ctx.record_structured_audit(
            &peer_full,
            "approval_request",
            format!(
                "agent={} denied (agent_hub permission)",
                audit_value_summary("agent", &req.agent_id)
            ),
            false,
        );
        let resp = v2_error_response(
            &req.request_id,
            &req.trace_id,
            HitlErrorCode::ApprovalBypassRejected,
            "peer lacks Agent Hub permission for HITL v2 RPC",
        );
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }
    // Bind caller identity to the authenticated QUIC peer. Remote peers cannot impersonate the
    // local user or another device by claiming a different caller_peer/caller_kind on the wire.
    req.caller_peer = peer_full.clone();
    if req.caller_kind != CallerKind::UnverifiedPeer {
        req.caller_kind = CallerKind::RemotePeer;
    }
    let resp = match &ctx.agent_hub {
        Some(hub) => {
            ctx.log_audit(format!(
                "ApprovalRequest({peer_tag}) -> agent={} (hop={})",
                req.agent_id, req.hop_count
            ));
            hub.on_agent_rpc_v2(req).await
        }
        None => v2_error_response(
            &req.request_id,
            &req.trace_id,
            HitlErrorCode::UpstreamOrCallbackError,
            "Agent Hub is not initialized on this Host",
        ),
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

fn approval_status_error(
    challenge_id: &str,
    request_id: &str,
    code: HitlErrorCode,
    message: impl Into<String>,
) -> ApprovalStatusEvent {
    ApprovalStatusEvent {
        challenge_id: challenge_id.to_string(),
        request_id: request_id.to_string(),
        task_id: String::new(),
        trace_id: String::new(),
        state: match code {
            HitlErrorCode::ApprovalExpired => ApprovalState::Expired,
            HitlErrorCode::ApprovalDenied => ApprovalState::Denied,
            HitlErrorCode::RequestCanceledOrTimedOut => ApprovalState::Canceled,
            _ => ApprovalState::Denied,
        },
        ticket: None,
        error_code: Some(code.code()),
        message: Some(message.into()),
        updated_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    }
}

async fn handle_host_approval_decision(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let decision: ApprovalDecisionPayload = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before ApprovalDecisionPayload".into()))?;
    let peer_full = conn.remote_id().to_string();
    let event = if !peer_perms.agent_hub {
        ctx.record_structured_audit(
            &peer_full,
            "approval_decision",
            format!(
                "challenge={} denied (agent_hub permission)",
                audit_value_summary("challenge", &decision.challenge_id)
            ),
            false,
        );
        approval_status_error(
            &decision.challenge_id,
            &decision.request_id,
            HitlErrorCode::ApprovalBypassRejected,
            "peer lacks Agent Hub permission for approval decision",
        )
    } else if !matches!(decision.mode, ApprovalMode::Deny | ApprovalMode::Cancel)
        || decision.channel == ConfirmationChannel::PhysicalConfirm
    {
        ctx.record_structured_audit(
            &peer_full,
            "approval_decision",
            format!(
                "challenge={} denied (remote peers may only deny or cancel without physical confirmation)",
                audit_value_summary("challenge", &decision.challenge_id)
            ),
            false,
        );
        approval_status_error(
            &decision.challenge_id,
            &decision.request_id,
            HitlErrorCode::ApprovalBypassRejected,
            "remote peer may only deny or cancel without physical confirmation",
        )
    } else if let Some(hub) = &ctx.agent_hub {
        ctx.log_audit(format!(
            "ApprovalDecision({peer_tag}) challenge={} mode={:?}",
            decision.challenge_id, decision.mode
        ));
        let event = hub.on_approval_decision_for_peer(decision, &peer_full);
        if event.error_code == Some(HitlErrorCode::ApprovalBypassRejected.code()) {
            ctx.record_structured_audit(
                &peer_full,
                "approval_decision",
                format!(
                    "challenge={} rejected (bypass/non-owner)",
                    audit_value_summary("challenge", &event.challenge_id)
                ),
                false,
            );
        }
        event
    } else {
        approval_status_error(
            &decision.challenge_id,
            &decision.request_id,
            HitlErrorCode::UpstreamOrCallbackError,
            "Agent Hub is not initialized on this Host",
        )
    };
    write_framed_message(&mut send, &event).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_approval_status(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let query: ApprovalStatusQuery = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before ApprovalStatusQuery".into()))?;
    let peer_full = conn.remote_id().to_string();
    let event = if !peer_perms.agent_hub {
        ctx.record_structured_audit(
            &peer_full,
            "approval_status",
            format!(
                "challenge={} denied (agent_hub permission)",
                audit_value_summary("challenge", &query.challenge_id)
            ),
            false,
        );
        approval_status_error(
            &query.challenge_id,
            &query.request_id,
            HitlErrorCode::ApprovalBypassRejected,
            "peer lacks Agent Hub permission for approval status",
        )
    } else if let Some(hub) = &ctx.agent_hub {
        ctx.log_audit(format!(
            "ApprovalStatus({peer_tag}) challenge={}",
            query.challenge_id
        ));
        let mut event = hub.on_approval_status_for_peer(query, &peer_full);
        if event.error_code == Some(HitlErrorCode::ApprovalBypassRejected.code()) {
            ctx.record_structured_audit(
                &peer_full,
                "approval_status",
                format!(
                    "challenge={} rejected (bypass/non-owner)",
                    audit_value_summary("challenge", &event.challenge_id)
                ),
                false,
            );
        }
        // OKR6: the authenticated QUIC peer is by definition remote, so 0x1D is state-only. The
        // Hub and ApprovalGate already withhold the ticket; the transport strips it once more so
        // no signed ticket can ever cross the wire.
        if event.ticket.take().is_some() {
            ctx.record_structured_audit(
                &peer_full,
                "approval_status",
                format!(
                    "challenge={} ticket withheld (remote peer)",
                    audit_value_summary("challenge", &event.challenge_id)
                ),
                false,
            );
        }
        event
    } else {
        approval_status_error(
            &query.challenge_id,
            &query.request_id,
            HitlErrorCode::UpstreamOrCallbackError,
            "Agent Hub is not initialized on this Host",
        )
    };
    write_framed_message(&mut send, &event).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_agent_artifact_fetch(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: AgentArtifactFetchRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before AgentArtifactFetchRequest".into()))?;
    if !peer_perms.agent_hub || !peer_perms.file_transfer {
        ctx.record_structured_audit(
            peer_tag,
            "agent_artifact_fetch",
            format!(
                "artifact={} denied",
                audit_value_summary("artifact", &req.artifact_id)
            ),
            false,
        );
        let hdr = AgentArtifactHeader {
            ok: false,
            name: String::new(),
            mime_type: String::new(),
            size_bytes: 0,
            blake3_hex: String::new(),
            error: Some("权限不足：未开启 Agent Hub 或文件传输权限".into()),
        };
        write_framed_message(&mut send, &hdr).await?;
        let _ = send.finish();
        return Ok(());
    }

    let Some(item) = ctx
        .agent_hub
        .as_ref()
        .and_then(|hub| hub.artifacts().lookup(&req.artifact_id))
    else {
        let hdr = AgentArtifactHeader {
            ok: false,
            name: String::new(),
            mime_type: String::new(),
            size_bytes: 0,
            blake3_hex: String::new(),
            error: Some(format!("artifact '{}' not found", req.artifact_id)),
        };
        write_framed_message(&mut send, &hdr).await?;
        let _ = send.finish();
        return Ok(());
    };

    let bytes = match tokio::fs::read(&item.local_path).await {
        Ok(b) => b,
        Err(e) => {
            let hdr = AgentArtifactHeader {
                ok: false,
                name: item.name,
                mime_type: item.mime_type,
                size_bytes: 0,
                blake3_hex: String::new(),
                error: Some(format!("failed reading staged artifact: {e}")),
            };
            write_framed_message(&mut send, &hdr).await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    let blake3_hex = blake3::hash(&bytes).to_hex().to_string();
    let hdr = AgentArtifactHeader {
        ok: true,
        name: item.name.clone(),
        mime_type: item.mime_type.clone(),
        size_bytes: bytes.len() as u64,
        blake3_hex: blake3_hex.clone(),
        error: None,
    };
    write_framed_message(&mut send, &hdr).await?;
    for chunk in bytes.chunks(FILE_TRANSFER_CHUNK_BYTES) {
        write_framed_message(&mut send, &AgentArtifactFrame::Chunk(chunk.to_vec())).await?;
    }
    write_framed_message(&mut send, &AgentArtifactFrame::Finish { blake3_hex }).await?;
    let _ = send.finish();
    ctx.record_structured_audit(
        peer_tag,
        "agent_artifact_fetch",
        format!(
            "artifact={} ({} bytes)",
            audit_value_summary("artifact", &req.artifact_id),
            bytes.len()
        ),
        true,
    );
    Ok(())
}

fn now_unix_ms() -> u64 {
    now_unix_us() / 1_000
}

fn now_unix_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

async fn handle_host_ping(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
) -> Result<(), CoreError> {
    let req: TunnelPingRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before TunnelPingRequest".into()))?;
    let resp = TunnelPingResponse {
        echoed_client_unix_us: req.client_unix_us,
        host_unix_us: now_unix_us(),
        device_name: ctx.device_name.clone(),
        os: current_os(),
        privacy_active: ctx.privacy.is_active(),
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_fs_list(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FsListRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FsListRequest".into()))?;
    let caps = ctx.current_capabilities();
    if !caps.allow_file_transfer || !peer_perms.file_transfer {
        ctx.record_structured_audit(
            peer_tag,
            "fs_list",
            format!("path={}", audit_path_summary(&req.path)),
            false,
        );
        write_framed_message(
            &mut send,
            &FsListResponse {
                ok: false,
                resolved_path: String::new(),
                parent_path: None,
                entries: Vec::new(),
                error: Some("被控端未开启文件浏览/传输权限".into()),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }

    let raw = req.path.trim();
    let dir = if raw.is_empty() || raw == "~" {
        PathBuf::from(host_home_dir())
    } else {
        expand_tilde(raw)
    };
    let resolved = std::fs::canonicalize(&dir).unwrap_or(dir);
    let parent_path = resolved.parent().map(|p| p.to_string_lossy().to_string());

    let mut entries = Vec::new();
    match std::fs::read_dir(&resolved) {
        Ok(rd) => {
            for item in rd.flatten().take(2000) {
                let name = item.file_name().to_string_lossy().to_string();
                let path = item.path().to_string_lossy().to_string();
                let meta = item.metadata().ok();
                let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let modified_unix_secs = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                entries.push(FsEntry {
                    name,
                    path,
                    is_dir,
                    size_bytes,
                    modified_unix_secs,
                });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            write_framed_message(
                &mut send,
                &FsListResponse {
                    ok: true,
                    resolved_path: resolved.to_string_lossy().to_string(),
                    parent_path,
                    entries,
                    error: None,
                },
            )
            .await?;
        }
        Err(e) => {
            write_framed_message(
                &mut send,
                &FsListResponse {
                    ok: false,
                    resolved_path: resolved.to_string_lossy().to_string(),
                    parent_path,
                    entries: Vec::new(),
                    error: Some(format!("读取目录失败: {e}")),
                },
            )
            .await?;
        }
    }
    let _ = send.finish();
    Ok(())
}

async fn handle_host_fs_mkdir(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FsMkdirRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FsMkdirRequest".into()))?;
    let caps = ctx.current_capabilities();
    if !caps.allow_file_transfer || !peer_perms.file_transfer {
        ctx.record_structured_audit(
            peer_tag,
            "fs_mkdir",
            format!("path={}", audit_path_summary(&req.path)),
            false,
        );
        write_framed_message(
            &mut send,
            &TunnelStatusResponse::err("被控端未开启文件权限"),
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let target = expand_tilde(req.path.trim());
    let resp = match tokio::fs::create_dir_all(&target).await {
        Ok(()) => {
            ctx.record_structured_audit(
                peer_tag,
                "fs_mkdir",
                format!("path={}", audit_path_summary(&target.display().to_string())),
                true,
            );
            TunnelStatusResponse::ok()
        }
        Err(e) => TunnelStatusResponse::err(format!("创建目录失败: {e}")),
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_fs_remove(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FsRemoveRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FsRemoveRequest".into()))?;
    let caps = ctx.current_capabilities();
    if !caps.allow_file_transfer || !peer_perms.file_transfer {
        ctx.record_structured_audit(
            peer_tag,
            "fs_remove",
            format!("path={}", audit_path_summary(&req.path)),
            false,
        );
        write_framed_message(
            &mut send,
            &TunnelStatusResponse::err("被控端未开启文件权限"),
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let target = expand_tilde(req.path.trim());
    // Safety guard: never allow deleting filesystem root.
    if target.parent().is_none() || target.as_os_str().is_empty() {
        write_framed_message(&mut send, &TunnelStatusResponse::err("禁止删除根目录")).await?;
        let _ = send.finish();
        return Ok(());
    }
    let res = match tokio::fs::metadata(&target).await {
        Ok(m) if m.is_dir() => {
            if req.recursive {
                tokio::fs::remove_dir_all(&target).await
            } else {
                tokio::fs::remove_dir(&target).await
            }
        }
        Ok(_) => tokio::fs::remove_file(&target).await,
        Err(e) => Err(e),
    };
    let resp = match res {
        Ok(()) => {
            ctx.record_structured_audit(
                peer_tag,
                "fs_remove",
                format!("path={}", audit_path_summary(&target.display().to_string())),
                true,
            );
            TunnelStatusResponse::ok()
        }
        Err(e) => TunnelStatusResponse::err(format!("删除失败: {e}")),
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_fs_rename(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FsRenameRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FsRenameRequest".into()))?;
    let caps = ctx.current_capabilities();
    if !caps.allow_file_transfer || !peer_perms.file_transfer {
        ctx.record_structured_audit(
            peer_tag,
            "fs_rename",
            format!("path={}", audit_path_summary(&req.from)),
            false,
        );
        write_framed_message(
            &mut send,
            &TunnelStatusResponse::err("被控端未开启文件权限"),
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let from = expand_tilde(req.from.trim());
    let to = expand_tilde(req.to.trim());
    let resp = match tokio::fs::rename(&from, &to).await {
        Ok(()) => {
            ctx.record_structured_audit(
                peer_tag,
                "fs_rename",
                format!(
                    "from={} to={}",
                    audit_path_summary(&from.display().to_string()),
                    audit_path_summary(&to.display().to_string())
                ),
                true,
            );
            TunnelStatusResponse::ok()
        }
        Err(e) => TunnelStatusResponse::err(format!("重命名/移动失败: {e}")),
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_privacy_screen(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let cfg: PrivacyScreenConfig = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before PrivacyScreenConfig".into()))?;
    if !peer_perms.privacy_screen {
        ctx.record_structured_audit(peer_tag, "privacy_screen", "denied by peer ACL", false);
        write_framed_message(
            &mut send,
            &PrivacyScreenStatus {
                active: ctx.privacy.is_active(),
                blocking_local_input: false,
                mode_summary: "无权限".into(),
                error: Some("当前对端无权控制防窥屏".into()),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let status = ctx.privacy.apply(cfg);
    ctx.record_structured_audit(
        peer_tag,
        "privacy_screen",
        format!("active={} mode={}", status.active, status.mode_summary),
        status.error.is_none(),
    );
    write_framed_message(&mut send, &status).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_power_action(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let wire: PowerActionWire = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before PowerActionWire".into()))?;
    let authorized = ctx.allow_power_control.load(Ordering::Relaxed) && peer_perms.power_control;
    if let Some(action) = wire.legacy_action() {
        if !authorized {
            ctx.record_structured_audit(peer_tag, "power_action", format!("{action:?}"), false);
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(
                    "被控端未开启「允许远端电源操作」权限（默认出于安全关闭）",
                ),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
        let resp = match ctx.power_executor.execute(action) {
            Ok(report) => {
                ctx.record_structured_audit(
                    peer_tag,
                    "power_action",
                    format!("{action:?}: {}", report.detail),
                    true,
                );
                TunnelStatusResponse {
                    ok: true,
                    error: Some(report.detail),
                }
            }
            Err(e) => {
                ctx.record_structured_audit(
                    peer_tag,
                    "power_action",
                    format!("{action:?} err: {e}"),
                    false,
                );
                TunnelStatusResponse::err(e)
            }
        };
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }
    let PowerActionWire::V2(request) = wire else {
        return Err(CoreError::Tunnel(
            "unexpected power action wire variant".into(),
        ));
    };
    let resp = {
        let mut coordinator = ctx
            .power_coordinator
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        coordinator.submit(
            &request,
            authorized,
            ctx.power_executor.as_ref(),
            now_unix_ms(),
        )
    };
    // Audit `allowed` means input validation and authorization passed, not that the action
    // executed; `disposition`/`outcome`/`executed` carry the result.
    let allowed = authorized && is_valid_power_operation_id(&request.operation_id);
    let audit_operation_id = if is_valid_power_operation_id(&resp.operation_id) {
        resp.operation_id.as_str()
    } else {
        "<invalid>"
    };
    let detail = format!(
        "op={} action={:?} disposition={:?} outcome={:?} executed={} duplicate={} detail={} error={}",
        audit_operation_id,
        resp.action,
        resp.disposition,
        resp.outcome,
        resp.executed,
        resp.duplicate,
        resp.detail.as_deref().unwrap_or(""),
        resp.error.as_deref().unwrap_or("")
    );
    ctx.record_structured_audit(peer_tag, "power_action_v2", detail, allowed);
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_audit_query(
    _conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: AuditQueryRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before AuditQueryRequest".into()))?;
    let entries = if !peer_perms.audit_read {
        ctx.record_structured_audit(
            peer_tag,
            "audit_query",
            format!("denied (peer={peer_tag}, missing audit_read permission)"),
            false,
        );
        Vec::new()
    } else {
        ctx.log_audit(format!(
            "AuditQuery({peer_tag}) limit={}",
            req.limit.clamp(1, 500)
        ));
        ctx.audit_logger
            .as_ref()
            .map(|l| l.read_recent(req.limit.clamp(1, 500) as usize))
            .unwrap_or_default()
    };
    write_framed_message(&mut send, &AuditQueryResponse { entries }).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_version(send: &mut SendStream) -> Result<(), CoreError> {
    let resp = TunnelVersionResponse {
        app_version: crate::version::APP_VERSION.to_string(),
        git_sha: crate::version::GIT_SHA.to_string(),
        build_target: crate::version::BUILD_TARGET.to_string(),
        release_target: crate::version::current_release_target().to_string(),
        os: current_os(),
        arch: std::env::consts::ARCH.to_string(),
    };
    write_framed_message(send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_direct_upgrade(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
) -> Result<(), CoreError> {
    let client_offer: DirectPunchOffer = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF reading DirectUpgrade client offer".into()))?;
    let prep = DirectPunchPrepared::prepare(&[], conn.is_loopback_only())
        .await
        .map_err(|e| CoreError::Tunnel(format!("prepare direct P2P failed: {e}")))?;
    write_framed_message(&mut send, &prep.offer).await?;
    let _ = send.finish();

    let base_rtt = Duration::from_secs_f32((conn.link_metrics(0.0).rtt_ms / 1000.0).max(0.0));
    let local_secret = conn.local_secret_key().clone();
    let remote_id = conn.remote_id();
    let ctx_log = ctx.clone();
    let peer_label = peer_tag.to_string();
    tokio::spawn(async move {
        match prep
            .punch_and_establish_with_rtt(
                true,
                &local_secret,
                remote_id,
                client_offer,
                Some(base_rtt),
            )
            .await
        {
            Ok(link) => {
                let remote_addr = link.remote_addr;
                conn.attach_direct_link(link);
                ctx_log.log_audit(format!(
                    "隧道已升级直连 P2P QUIC [{peer_label}] ({remote_addr})"
                ));
            }
            Err(e) => {
                debug!(peer = %peer_label, error = %e, "host tunnel direct P2P upgrade skipped/unreached");
            }
        }
    });
    Ok(())
}

async fn handle_host_info(send: &mut SendStream, ctx: &TunnelHostContext) -> Result<(), CoreError> {
    let info = TunnelInfoResponse {
        device_name: ctx.device_name.clone(),
        os: current_os(),
        arch: std::env::consts::ARCH.to_string(),
        home_dir: host_home_dir(),
        capabilities: ctx.current_capabilities(),
    };
    write_framed_message(send, &info).await?;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_tcp_forward(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: TcpForwardRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before TcpForwardRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_port_forward {
        Some("被控端未开启「允许端口共享/转发」权限")
    } else if !peer_perms.port_forward {
        Some("权限不足：当前授权设备未开启「允许端口共享/转发」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "port_forward",
            format!("denied by host policy or peer ACL: {reason}"),
            false,
        );
        let resp = TunnelStatusResponse::err(reason);
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }

    let target_host = req.target_host.trim();
    if target_host.is_empty() || req.target_port == 0 {
        let resp = TunnelStatusResponse::err("无效的转发目标地址或端口");
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }

    if !caps.allow_lan_forward_targets && !is_loopback_host(target_host) {
        let resp = TunnelStatusResponse::err(format!(
            "被控端仅允许转发至本机 127.0.0.1/localhost（拒绝 {target_host}:{}）；如需访问局域网请在被控端开启局域网转发开关",
            req.target_port
        ));
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }

    let resolved: Vec<SocketAddr> = match tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((target_host, req.target_port)),
    )
    .await
    {
        Ok(Ok(iter)) => iter.collect(),
        Ok(Err(e)) => {
            let resp = TunnelStatusResponse::err(format!(
                "解析转发目标 {target_host}:{} 失败: {e}",
                req.target_port
            ));
            write_framed_message(&mut send, &resp).await?;
            let _ = send.finish();
            return Ok(());
        }
        Err(_) => {
            let resp = TunnelStatusResponse::err(format!(
                "解析转发目标 {target_host}:{} 超时",
                req.target_port
            ));
            write_framed_message(&mut send, &resp).await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    let chosen = if caps.allow_lan_forward_targets {
        resolved.into_iter().next()
    } else {
        resolved.into_iter().find(|a| a.ip().is_loopback())
    };

    let Some(target_sock) = chosen else {
        let resp = TunnelStatusResponse::err(format!(
            "转发目标 {target_host}:{} 未解析到被允许的地址",
            req.target_port
        ));
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    };

    let tcp = match tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(target_sock))
        .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => {
            let resp = TunnelStatusResponse::err(format!("连接远端端口 {target_sock} 失败: {e}"));
            write_framed_message(&mut send, &resp).await?;
            let _ = send.finish();
            return Ok(());
        }
        Err(_) => {
            let resp = TunnelStatusResponse::err(format!("连接远端端口 {target_sock} 超时"));
            write_framed_message(&mut send, &resp).await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let _ = tcp.set_nodelay(true);

    write_framed_message(&mut send, &TunnelStatusResponse::ok()).await?;
    debug!(peer = %peer_tag, target = %target_sock, "tunnel TCP forward established");

    let tx = Arc::new(AtomicU64::new(0));
    let rx = Arc::new(AtomicU64::new(0));
    pipe_tcp_and_quic(tcp, send, recv, tx, rx).await;
    Ok(())
}

async fn handle_host_reverse_bind(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: ReverseForwardBindRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before ReverseForwardBindRequest".into()))?;

    let caps = ctx.current_capabilities();
    if !caps.allow_port_forward || !peer_perms.port_forward {
        ctx.record_structured_audit(
            peer_tag,
            "port_forward",
            "reverse bind denied by host policy or peer ACL",
            false,
        );
        let resp = ReverseForwardBindResponse {
            ok: false,
            bound_port: 0,
            error: Some("被控端未开启「允许端口共享/转发」权限".into()),
        };
        write_framed_message(&mut send, &resp).await?;
        let _ = send.finish();
        return Ok(());
    }

    let listener = match TcpListener::bind(("127.0.0.1", req.remote_port)).await {
        Ok(l) => l,
        Err(e) => {
            let resp = ReverseForwardBindResponse {
                ok: false,
                bound_port: 0,
                error: Some(format!(
                    "绑定本机反向端口 127.0.0.1:{} 失败: {e}",
                    req.remote_port
                )),
            };
            write_framed_message(&mut send, &resp).await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let bound_port = listener.local_addr()?.port();
    write_framed_message(
        &mut send,
        &ReverseForwardBindResponse {
            ok: true,
            bound_port,
            error: None,
        },
    )
    .await?;

    ctx.log_audit(format!(
        "反向端口共享已绑定 127.0.0.1:{bound_port} ← 客户端 {peer_tag} (id={})",
        req.forward_id
    ));

    let mut ctrl_buf = [0u8; 16];
    loop {
        tokio::select! {
            _ = conn.closed() => break,
            ctrl_read = recv.read(&mut ctrl_buf) => {
                match ctrl_read {
                    Ok(None) | Err(_) => break,
                    Ok(Some(_)) => {}
                }
            }
            accepted = listener.accept() => {
                let Ok((tcp, peer_addr)) = accepted else { break };
                let _ = tcp.set_nodelay(true);
                let conn_c = conn.clone();
                let forward_id = req.forward_id;
                tokio::spawn(async move {
                    let Ok((mut bi_send, bi_recv)) = conn_c.open_raw_bi().await else { return };
                    if bi_send.write_all(&[TunnelStreamKind::ReverseForwardAccept as u8]).await.is_err() {
                        return;
                    }
                    let hdr = ReverseForwardAcceptHeader {
                        forward_id,
                        peer_addr: peer_addr.to_string(),
                    };
                    if write_framed_message(&mut bi_send, &hdr).await.is_err() {
                        return;
                    }
                    let tx = Arc::new(AtomicU64::new(0));
                    let rx = Arc::new(AtomicU64::new(0));
                    tokio::select! {
                        _ = conn_c.closed() => {}
                        _ = pipe_tcp_and_quic(tcp, bi_send, bi_recv, tx, rx) => {}
                    }
                });
            }
        }
    }

    let _ = send.finish();
    ctx.log_audit(format!(
        "反向端口共享已释放 127.0.0.1:{bound_port} (id={})",
        req.forward_id
    ));
    Ok(())
}

async fn handle_host_exec(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: ExecRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before ExecRequest".into()))?;

    let summary = if req.args.is_empty() {
        req.command.clone()
    } else {
        format!("{} {}", req.command, req.args.join(" "))
    };
    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_remote_terminal {
        Some("被控端未开启「允许远程终端与命令执行」权限")
    } else if !peer_perms.remote_terminal {
        Some("权限不足：当前授权设备未开启「允许远程终端与命令执行」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "exec",
            format!(
                "command={} reason={}",
                audit_command_summary(&req.command),
                audit_reason_head(reason)
            ),
            false,
        );
        write_framed_message(
            &mut send,
            &ExecEvent::Exit {
                code: -1,
                error: Some(reason.into()),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }

    ctx.log_audit(format!("远端命令 [{peer_tag}]: {summary}"));

    let mut cmd = build_exec_command(&req);
    cmd.kill_on_drop(true);
    if let Some(cwd) = &req.cwd {
        let trimmed = cwd.trim();
        if !trimmed.is_empty() {
            cmd.current_dir(expand_tilde(trimmed));
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            ctx.record_structured_audit(
                peer_tag,
                "exec",
                format!(
                    "command={} reason=spawn_failed",
                    audit_command_summary(&req.command)
                ),
                false,
            );
            write_framed_message(
                &mut send,
                &ExecEvent::Exit {
                    code: -1,
                    error: Some(format!("启动命令失败: {e}")),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    ctx.record_structured_audit(
        peer_tag,
        "exec",
        format!("command={}", audit_command_summary(&summary)),
        true,
    );

    let (ev_tx, mut ev_rx) = mpsc::channel::<ExecEvent>(64);

    if let Some(mut stdout) = child.stdout.take() {
        let tx = ev_tx.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(ExecEvent::Stdout(buf[..n].to_vec())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }

    if let Some(mut stderr) = child.stderr.take() {
        let tx = ev_tx.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(ExecEvent::Stderr(buf[..n].to_vec())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    drop(ev_tx);

    while let Some(ev) = ev_rx.recv().await {
        if write_framed_message(&mut send, &ev).await.is_err() {
            let _ = child.kill().await;
            return Ok(());
        }
    }

    let exit_ev = match child.wait().await {
        Ok(status) => ExecEvent::Exit {
            code: status.code().unwrap_or(-1),
            error: None,
        },
        Err(e) => ExecEvent::Exit {
            code: -1,
            error: Some(format!("等待进程退出失败: {e}")),
        },
    };
    let _ = write_framed_message(&mut send, &exit_ev).await;
    let _ = send.finish();
    Ok(())
}

/// Maximum stdout/stderr bytes persisted in one operation ledger record.
const MAX_OPERATION_OUTPUT_BYTES: usize = 1024 * 1024;
/// Upper bound for waiting on a claimed operation before replying to the submitter.
const OPERATION_WAIT_TIMEOUT: Duration = Duration::from_secs(120);
/// Upper bound for a single `OperationAction::Exec` command.
const OPERATION_EXEC_TIMEOUT: Duration = Duration::from_secs(60);

/// Upper bound for joining the stdout/stderr reader tasks after the child exits. A grandchild
/// process that inherited the pipe handles can keep them open indefinitely; the readers are
/// aborted after this bound and the output captured so far is preserved.
const OPERATION_READER_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

fn operation_error_response(message: impl Into<String>) -> OperationResponse {
    OperationResponse {
        ok: false,
        found: false,
        replayed: false,
        record: None,
        error: Some(message.into()),
    }
}

fn failed_operation_record(operation_id: &str, error: impl Into<String>) -> OperationRecord {
    OperationRecord {
        operation_id: operation_id.to_string(),
        status: OperationStatus::Failed,
        exit_code: Some(-1),
        stdout: Vec::new(),
        stderr: Vec::new(),
        error: Some(error.into()),
        execution_count: 1,
    }
}

fn operation_action_label(action: &OperationAction) -> String {
    match action {
        OperationAction::Exec { command, args, .. } => {
            if args.is_empty() {
                format!("exec:{command}")
            } else {
                format!("exec:{command} {}", args.join(" "))
            }
        }
        OperationAction::AppendFile { path, .. } => format!("append_file:{path}"),
    }
}

async fn read_pipe_capped_into<R: AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
    sink: Arc<Mutex<Vec<u8>>>,
) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut out = sink.lock().unwrap_or_else(|e| e.into_inner());
                if out.len() < cap {
                    let take = (cap - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
}

async fn join_operation_reader(
    task: Option<tokio::task::JoinHandle<()>>,
    sink: Arc<Mutex<Vec<u8>>>,
    timeout: Duration,
) -> (Vec<u8>, bool) {
    let mut timed_out = false;
    if let Some(mut task) = task {
        if tokio::time::timeout(timeout, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
            timed_out = true;
        }
    }
    let output = sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
    (output, timed_out)
}

async fn execute_operation_action(operation_id: &str, action: &OperationAction) -> OperationRecord {
    match action {
        OperationAction::Exec { command, args, cwd } => {
            let req = ExecRequest {
                command: command.clone(),
                args: args.clone(),
                cwd: cwd.clone(),
            };
            run_operation_exec(operation_id, &req).await
        }
        OperationAction::AppendFile { path, contents } => {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                return failed_operation_record(operation_id, "追加文件路径不能为空");
            }
            let resolved = expand_tilde(trimmed);
            let result = async {
                let mut file = tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&resolved)
                    .await?;
                file.write_all(contents.as_bytes()).await?;
                file.flush().await?;
                Ok::<(), std::io::Error>(())
            }
            .await;
            match result {
                Ok(()) => OperationRecord {
                    operation_id: operation_id.to_string(),
                    status: OperationStatus::Succeeded,
                    exit_code: Some(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    error: None,
                    execution_count: 1,
                },
                Err(e) => failed_operation_record(
                    operation_id,
                    format!("追加文件失败 {}: {e}", resolved.display()),
                ),
            }
        }
    }
}

async fn run_operation_exec(operation_id: &str, req: &ExecRequest) -> OperationRecord {
    if req.command.trim().is_empty() {
        return failed_operation_record(operation_id, "命令不能为空");
    }
    let mut cmd = build_exec_command(req);
    if let Some(cwd) = &req.cwd {
        let trimmed = cwd.trim();
        if !trimmed.is_empty() {
            cmd.current_dir(expand_tilde(trimmed));
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return failed_operation_record(operation_id, format!("启动命令失败: {e}")),
    };
    let stdout_sink = Arc::new(Mutex::new(Vec::new()));
    let stderr_sink = Arc::new(Mutex::new(Vec::new()));
    let stdout_task = child.stdout.take().map(|pipe| {
        tokio::spawn(read_pipe_capped_into(
            pipe,
            MAX_OPERATION_OUTPUT_BYTES,
            Arc::clone(&stdout_sink),
        ))
    });
    let stderr_task = child.stderr.take().map(|pipe| {
        tokio::spawn(read_pipe_capped_into(
            pipe,
            MAX_OPERATION_OUTPUT_BYTES,
            Arc::clone(&stderr_sink),
        ))
    });

    let status = match tokio::time::timeout(OPERATION_EXEC_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(task) = stdout_task.as_ref() {
                task.abort();
            }
            if let Some(task) = stderr_task.as_ref() {
                task.abort();
            }
            return failed_operation_record(operation_id, format!("等待进程退出失败: {e}"));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(task) = stdout_task.as_ref() {
                task.abort();
            }
            if let Some(task) = stderr_task.as_ref() {
                task.abort();
            }
            return failed_operation_record(operation_id, "命令执行超时");
        }
    };
    let (stdout, stdout_timed_out) =
        join_operation_reader(stdout_task, stdout_sink, OPERATION_READER_JOIN_TIMEOUT).await;
    let (stderr, stderr_timed_out) =
        join_operation_reader(stderr_task, stderr_sink, OPERATION_READER_JOIN_TIMEOUT).await;
    if stdout_timed_out || stderr_timed_out {
        warn!(
            operation_id,
            stdout_timed_out,
            stderr_timed_out,
            "operation reader join timed out; continuing with output captured before timeout"
        );
    }
    let exit_code = status.code().unwrap_or(-1);
    let succeeded = status.success();
    OperationRecord {
        operation_id: operation_id.to_string(),
        status: if succeeded {
            OperationStatus::Succeeded
        } else {
            OperationStatus::Failed
        },
        exit_code: Some(exit_code),
        stdout,
        stderr,
        error: if succeeded {
            None
        } else {
            Some(format!("命令退出码 {exit_code}"))
        },
        execution_count: 1,
    }
}

async fn handle_host_operation_submit(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: OperationSubmitRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before OperationSubmitRequest".into()))?;
    let peer_full = conn.remote_id().to_string();
    let resp = submit_host_operation(ctx, &peer_full, peer_tag, peer_perms, req).await;
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

async fn submit_host_operation(
    ctx: &TunnelHostContext,
    peer_full: &str,
    peer_tag: &str,
    perms: PeerPermissions,
    req: OperationSubmitRequest,
) -> OperationResponse {
    if !is_valid_operation_id(&req.operation_id) {
        return operation_error_response("无效的 operation_id");
    }
    let caps = ctx.current_capabilities();
    match &req.action {
        OperationAction::Exec { command, .. } => {
            let denied = if !caps.allow_remote_terminal {
                Some("被控端未开启「允许远程终端与命令执行」权限")
            } else if !perms.remote_terminal {
                Some("权限不足：当前授权设备未开启「允许远程终端与命令执行」权限")
            } else {
                None
            };
            if let Some(reason) = denied {
                ctx.record_structured_audit(
                    peer_tag,
                    "operation_submit",
                    format!(
                        "{} exec denied reason={} command={}",
                        req.operation_id,
                        audit_reason_head(reason),
                        audit_command_summary(command)
                    ),
                    false,
                );
                return operation_error_response(reason);
            }
            if command.trim().is_empty() {
                return operation_error_response("命令不能为空");
            }
        }
        OperationAction::AppendFile { path, .. } => {
            if !caps.allow_file_transfer || !perms.file_transfer {
                ctx.record_structured_audit(
                    peer_tag,
                    "operation_submit",
                    format!("{} append_file denied", req.operation_id),
                    false,
                );
                return operation_error_response("被控端未开启「允许文件传输」权限");
            }
            if path.trim().is_empty() {
                return operation_error_response("追加文件路径不能为空");
            }
        }
    }

    let ledger = ctx.operation_ledger();
    let replayed = match ledger.claim(peer_full, &req.operation_id) {
        ClaimOutcome::Full => return operation_error_response("操作账本已满，请稍后重试"),
        ClaimOutcome::Existing { .. } => true,
        ClaimOutcome::Execute => {
            let action = req.action.clone();
            let label = operation_action_label(&action);
            ctx.record_structured_audit(
                peer_tag,
                "operation_submit",
                format!("{} {label}", req.operation_id),
                true,
            );
            ctx.log_audit(format!(
                "幂等操作 [{peer_tag}] {}: {label}",
                req.operation_id
            ));
            let ledger_task = ledger.clone();
            let peer_task = peer_full.to_string();
            let op_id = req.operation_id.clone();
            tokio::spawn(async move {
                let record = execute_operation_action(&op_id, &action).await;
                ledger_task.complete(&peer_task, &op_id, record);
            });
            false
        }
    };

    match ledger
        .wait_terminal(peer_full, &req.operation_id, OPERATION_WAIT_TIMEOUT)
        .await
    {
        Some(record) => OperationResponse {
            ok: true,
            found: true,
            replayed,
            record: Some(record),
            error: None,
        },
        None => operation_error_response("等待操作结果超时或账本条目缺失"),
    }
}

async fn handle_host_operation_query(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
) -> Result<(), CoreError> {
    let req: OperationQueryRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before OperationQueryRequest".into()))?;
    let peer_full = conn.remote_id().to_string();
    let resp = if !is_valid_operation_id(&req.operation_id) {
        operation_error_response("无效的 operation_id")
    } else {
        match ctx.operation_ledger().query(&peer_full, &req.operation_id) {
            Some(record) => OperationResponse {
                ok: true,
                found: true,
                replayed: false,
                record: Some(record),
                error: None,
            },
            None => OperationResponse {
                ok: true,
                found: false,
                replayed: false,
                record: None,
                error: None,
            },
        }
    };
    write_framed_message(&mut send, &resp).await?;
    let _ = send.finish();
    Ok(())
}

fn build_exec_command(req: &ExecRequest) -> tokio::process::Command {
    let cmd = if req.args.is_empty() {
        #[cfg(target_os = "windows")]
        {
            let mut c = tokio::process::Command::new("powershell.exe");
            let script = format!(
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                 $OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                 $LASTEXITCODE = 0;\n{}\n\
                 if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} elseif (-not $?) {{ exit 1 }}",
                req.command
            );
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ]);
            c
        }
        #[cfg(not(target_os = "windows"))]
        {
            let shell = default_unix_shell();
            let mut c = tokio::process::Command::new(&shell);
            // Avoid `-l` (login shell) which re-sources `~/.zprofile` / conda / nvm on every single
            // exec (measured 447-974ms on macOS!). Use `-f -c` on zsh (`NO_RCS`) with a cached login
            // PATH snapshot so full zsh syntax & user tools work in ~2-5ms instead of ~600ms.
            #[cfg(target_os = "macos")]
            {
                if shell.ends_with("/zsh") || shell == "zsh" {
                    c.args(["-f", "-c", &req.command]);
                } else {
                    c.args(["-c", &req.command]);
                }
            }
            #[cfg(not(target_os = "macos"))]
            c.args(["-c", &req.command]);
            c
        }
    } else {
        let mut c = tokio::process::Command::new(&req.command);
        c.args(&req.args);
        c
    };

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let mut cmd = cmd;

    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    #[cfg(target_os = "macos")]
    {
        cmd.env("PATH", enriched_macos_path());
    }

    cmd
}

#[cfg(not(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
)))]
async fn handle_host_pty(
    mut send: SendStream,
    _recv: RecvStream,
    _ctx: &TunnelHostContext,
    _peer_tag: &str,
    _peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    write_framed_message(
        &mut send,
        &TunnelStatusResponse::err("当前构建未启用 PTY 服务端支持"),
    )
    .await?;
    let _ = send.finish();
    Ok(())
}

#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
async fn handle_host_pty(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: PtyOpenRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before PtyOpenRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_remote_terminal {
        Some("被控端未开启「允许远程终端与命令执行」权限")
    } else if !peer_perms.remote_terminal {
        Some("权限不足：当前授权设备未开启「允许远程终端与命令执行」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "pty",
            format!("denied by host policy or peer ACL: {reason}"),
            false,
        );
        write_framed_message(&mut send, &TunnelStatusResponse::err(reason)).await?;
        let _ = send.finish();
        return Ok(());
    }

    let pty_system = native_pty_system();
    let pty_size = PtySize {
        rows: req.rows.max(4),
        cols: req.cols.max(20),
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = match pty_system.openpty(pty_size) {
        Ok(p) => p,
        Err(e) => {
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(format!("创建本机 PTY 失败: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    let cmd = build_pty_command(&req);
    let mut child = match pair.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(e) => {
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(format!("启动 PTY Shell 失败: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    drop(pair.slave);

    // Also terminate the shell on a failed open acknowledgement or when
    // revocation cancels a blocked stdin send before normal cleanup.
    struct KillOnDrop(Box<dyn portable_pty::ChildKiller + Send + Sync>);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
        }
    }
    let killer = KillOnDrop(child.clone_killer());
    let mut reader = match pair.master.try_clone_reader() {
        Ok(r) => r,
        Err(e) => {
            drop(killer);
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(format!("打开 PTY 读取端失败: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let mut writer = match pair.master.take_writer() {
        Ok(w) => w,
        Err(e) => {
            drop(killer);
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(format!("打开 PTY 写入端失败: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    let master = Arc::new(Mutex::new(pair.master));

    write_framed_message(&mut send, &TunnelStatusResponse::ok()).await?;
    ctx.log_audit(format!(
        "交互式 PTY 终端已启动 [{peer_tag}] ({}x{})",
        pty_size.cols, pty_size.rows
    ));
    ctx.record_structured_audit(
        peer_tag,
        "pty",
        format!("{}x{}", pty_size.cols, pty_size.rows),
        true,
    );

    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(64);
    let (exit_tx, mut exit_rx) = tokio::sync::oneshot::channel::<i32>();

    // Blocking PTY stdout/stderr reader thread
    std::thread::Builder::new()
        .name("aether-pty-reader".into())
        .spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .ok();

    // Blocking PTY stdin writer thread
    std::thread::Builder::new()
        .name("aether-pty-writer".into())
        .spawn(move || {
            while let Some(chunk) = in_rx.blocking_recv() {
                if writer.write_all(&chunk).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
        })
        .ok();

    // Blocking child exit waiter thread
    std::thread::Builder::new()
        .name("aether-pty-waiter".into())
        .spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.exit_code() as i32,
                Err(_) => -1,
            };
            let _ = exit_tx.send(code);
        })
        .ok();

    // Forward PTY output -> QUIC SendStream
    let out_task = tokio::spawn(async move {
        let mut exit_code: Option<i32> = None;
        loop {
            tokio::select! {
                maybe_chunk = out_rx.recv() => {
                    match maybe_chunk {
                        Some(chunk) => {
                            if write_framed_message(&mut send, &PtyServerMessage::Output(chunk)).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                res = &mut exit_rx, if exit_code.is_none() => {
                    exit_code = Some(res.unwrap_or(0));
                    // Drain any remaining buffered PTY output briefly before sending Exit
                    while let Ok(Some(chunk)) = tokio::time::timeout(Duration::from_millis(80), out_rx.recv()).await {
                        if write_framed_message(&mut send, &PtyServerMessage::Output(chunk)).await.is_err() {
                            break;
                        }
                    }
                    break;
                }
            }
        }
        let final_code = match exit_code {
            Some(c) => c,
            None => tokio::time::timeout(Duration::from_millis(300), exit_rx)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0),
        };
        let _ = write_framed_message(
            &mut send,
            &PtyServerMessage::Exit {
                code: final_code,
                error: None,
            },
        )
        .await;
        let _ = send.finish();
    });

    // Forward QUIC RecvStream -> PTY stdin / resize / close
    while let Ok(Some(msg)) =
        read_framed_message::<PtyClientMessage>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await
    {
        match msg {
            PtyClientMessage::Input(bytes) => {
                if in_tx.send(bytes).await.is_err() {
                    break;
                }
            }
            PtyClientMessage::Resize { cols, rows } => {
                if let Ok(guard) = master.lock() {
                    let _ = guard.resize(PtySize {
                        rows: rows.max(4),
                        cols: cols.max(20),
                        pixel_width: 0,
                        pixel_height: 0,
                    });
                }
            }
            PtyClientMessage::Close => break,
        }
    }

    drop(in_tx);
    drop(killer);
    let _ = tokio::time::timeout(Duration::from_secs(2), out_task).await;
    ctx.log_audit(format!("交互式 PTY 终端已关闭 [{peer_tag}]"));
    Ok(())
}

#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
fn build_pty_command(req: &PtyOpenRequest) -> CommandBuilder {
    let mut cmd = if let Some(shell) = req
        .shell
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        CommandBuilder::new(shell)
    } else {
        #[cfg(target_os = "windows")]
        {
            let mut c = CommandBuilder::new("powershell.exe");
            c.arg("-NoLogo");
            c
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = CommandBuilder::new(default_unix_shell());
            c.arg("-l");
            c
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            CommandBuilder::new(default_unix_shell())
        }
    };

    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    #[cfg(target_os = "macos")]
    {
        cmd.env("PATH", enriched_macos_path());
    }
    if let Some(cwd) = req.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.cwd(expand_tilde(cwd));
    } else {
        cmd.cwd(host_home_dir());
    }
    cmd
}

/// Returns a human-readable conflict reason when a push target must not be replaced.
fn check_push_destination(dest_path: &Path, overwrite: bool) -> Option<String> {
    if dest_path.is_dir() {
        return Some(format!("目标路径是目录，拒绝覆盖：{}", dest_path.display()));
    }
    if let Ok(meta) = std::fs::metadata(dest_path) {
        if meta.is_file() && meta.permissions().readonly() {
            return Some(format!("目标文件为只读，拒绝覆盖：{}", dest_path.display()));
        }
    }
    if dest_path.exists() && !overwrite {
        return Some(format!(
            "目标文件已存在且未允许覆盖：{}",
            dest_path.display()
        ));
    }
    None
}

async fn handle_host_file_push(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FilePushRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FilePushRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_file_transfer {
        Some("被控端未开启「允许双向文件传输」权限")
    } else if !peer_perms.file_transfer {
        Some("权限不足：当前授权设备未开启「允许双向文件传输」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "file_push",
            format!(
                "path={} reason={}",
                audit_path_summary(&req.remote_path),
                audit_reason_head(reason)
            ),
            false,
        );
        write_framed_message(&mut send, &TunnelStatusResponse::err(reason)).await?;
        let _ = send.finish();
        return Ok(());
    }

    let dest_path = expand_tilde(req.remote_path.trim());
    if let Some(reason) = check_push_destination(&dest_path, req.overwrite) {
        ctx.record_structured_audit(
            peer_tag,
            "file_push",
            format!(
                "path={} reason={}",
                audit_path_summary(&req.remote_path),
                audit_reason_head(&reason)
            ),
            false,
        );
        write_framed_message(&mut send, &TunnelStatusResponse::err(reason)).await?;
        let _ = send.finish();
        return Ok(());
    }

    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                write_framed_message(
                    &mut send,
                    &TunnelStatusResponse::err(format!("创建目标目录失败: {e}")),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
        }
    }

    let part_path = temp_part_path(&dest_path);
    let mut part_guard = PartFileGuard::new(part_path.clone());
    let mut file = match tokio::fs::File::create(&part_path).await {
        Ok(f) => f,
        Err(e) => {
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(format!("创建临时文件失败: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    write_framed_message(&mut send, &TunnelStatusResponse::ok()).await?;

    let mut hasher = Sha256::new();
    let mut received_bytes = 0u64;
    let final_resp = loop {
        match read_framed_message::<FileStreamFrame>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await? {
            Some(FileStreamFrame::Chunk(data)) => {
                if let Err(e) = file.write_all(&data).await {
                    break TunnelStatusResponse::err(format!("写入文件失败: {e}"));
                }
                hasher.update(&data);
                received_bytes += data.len() as u64;
            }
            Some(FileStreamFrame::Finish { sha256_hex }) => {
                if let Err(e) = file.flush().await {
                    break TunnelStatusResponse::err(format!("刷新文件缓冲失败: {e}"));
                }
                drop(file);
                let actual_hex = hex_lower(&hasher.finalize());
                if !actual_hex.eq_ignore_ascii_case(sha256_hex.trim()) {
                    break TunnelStatusResponse::err(format!(
                        "SHA-256 校验不一致：期望 {sha256_hex}，实际 {actual_hex}"
                    ));
                }
                if dest_path.exists() && req.overwrite {
                    let _ = tokio::fs::remove_file(&dest_path).await;
                }
                if let Err(e) = tokio::fs::rename(&part_path, &dest_path).await {
                    break TunnelStatusResponse::err(format!("落盘重命名失败: {e}"));
                }
                part_guard.disarm();
                ctx.log_audit(format!(
                    "已接收文件 [{peer_tag}] → {} ({received_bytes} bytes, sha256={})",
                    dest_path.display(),
                    &actual_hex[..12]
                ));
                ctx.record_structured_audit(
                    peer_tag,
                    "file_push",
                    format!(
                        "path={} bytes={received_bytes} sha256={}",
                        audit_path_summary(&req.remote_path),
                        &actual_hex[..12]
                    ),
                    true,
                );
                break TunnelStatusResponse::ok();
            }
            Some(FileStreamFrame::Abort { error }) => {
                break TunnelStatusResponse::err(format!("客户端中止传输: {error}"));
            }
            None => {
                break TunnelStatusResponse::err("传输提前断开（未收到 Finish 校验帧）");
            }
        }
    };

    let _ = write_framed_message(&mut send, &final_resp).await;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_file_pull(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FilePullRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FilePullRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_file_transfer {
        Some("被控端未开启「允许双向文件传输」权限")
    } else if !peer_perms.file_transfer {
        Some("权限不足：当前授权设备未开启「允许双向文件传输」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "file_pull",
            format!(
                "path={} reason={}",
                audit_path_summary(&req.remote_path),
                audit_reason_head(reason)
            ),
            false,
        );
        write_framed_message(
            &mut send,
            &FilePullHeader {
                ok: false,
                size_bytes: 0,
                error: Some(reason.into()),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }

    let src_path = expand_tilde(req.remote_path.trim());
    let meta = match tokio::fs::metadata(&src_path).await {
        Ok(m) => m,
        Err(e) => {
            write_framed_message(
                &mut send,
                &FilePullHeader {
                    ok: false,
                    size_bytes: 0,
                    error: Some(format!("打开远端文件 {} 失败: {e}", src_path.display())),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    if !meta.is_file() {
        ctx.record_structured_audit(
            peer_tag,
            "file_pull",
            format!(
                "path={} reason=路径不是普通文件",
                audit_path_summary(&req.remote_path)
            ),
            false,
        );
        write_framed_message(
            &mut send,
            &FilePullHeader {
                ok: false,
                size_bytes: 0,
                error: Some(format!("路径不是普通文件：{}", src_path.display())),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let mut file = match tokio::fs::File::open(&src_path).await {
        Ok(f) => f,
        Err(e) => {
            write_framed_message(
                &mut send,
                &FilePullHeader {
                    ok: false,
                    size_bytes: 0,
                    error: Some(format!("打开远端文件 {} 失败: {e}", src_path.display())),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    let size_bytes = meta.len();
    write_framed_message(
        &mut send,
        &FilePullHeader {
            ok: true,
            size_bytes,
            error: None,
        },
    )
    .await?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
    loop {
        match file.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                write_framed_message(&mut send, &FileStreamFrame::Chunk(buf[..n].to_vec())).await?;
            }
            Err(e) => {
                let _ = write_framed_message(
                    &mut send,
                    &FileStreamFrame::Abort {
                        error: format!("读取远端文件失败: {e}"),
                    },
                )
                .await;
                let _ = send.finish();
                return Ok(());
            }
        }
    }

    let sha256_hex = hex_lower(&hasher.finalize());
    write_framed_message(
        &mut send,
        &FileStreamFrame::Finish {
            sha256_hex: sha256_hex.clone(),
        },
    )
    .await?;
    let _ = send.finish();
    ctx.log_audit(format!(
        "已发送文件 [{peer_tag}] ← {} ({size_bytes} bytes, sha256={})",
        src_path.display(),
        &sha256_hex[..12]
    ));
    ctx.record_structured_audit(
        peer_tag,
        "file_pull",
        format!(
            "path={} bytes={size_bytes} sha256={}",
            audit_path_summary(&req.remote_path),
            &sha256_hex[..12]
        ),
        true,
    );
    Ok(())
}

enum StreamingHasher {
    Blake3(Box<blake3::Hasher>),
    Sha256(Sha256),
}

impl StreamingHasher {
    fn new(alg: FileHashAlg) -> Self {
        match alg {
            FileHashAlg::Blake3 => Self::Blake3(Box::new(blake3::Hasher::new())),
            FileHashAlg::Sha256 => Self::Sha256(Sha256::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Blake3(h) => {
                h.update(data);
            }
            Self::Sha256(h) => {
                h.update(data);
            }
        }
    }

    fn finalize(self) -> [u8; 32] {
        match self {
            Self::Blake3(h) => *h.finalize().as_bytes(),
            Self::Sha256(h) => {
                let d = h.finalize();
                let mut out = [0u8; 32];
                out.copy_from_slice(&d);
                out
            }
        }
    }
}

/// Pipelined raw byte-stream sender: reads `size_bytes` from `file` on a blocking thread in
/// 512 KiB chunks, computes `hash_alg` in parallel, streams raw `Bytes` directly via
/// `SendStream::write_chunk` (0 postcard framing / 0 per-chunk realloc), and appends the 32-byte
/// digest trailer.
async fn stream_file_to_quic_raw(
    file: std::fs::File,
    size_bytes: u64,
    hash_alg: FileHashAlg,
    send: &mut SendStream,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<[u8; 32], CoreError> {
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let reader_task = tokio::task::spawn_blocking(move || -> Result<[u8; 32], CoreError> {
        let mut reader = file;
        let mut hasher = StreamingHasher::new(hash_alg);
        let mut remaining = size_bytes;
        while remaining > 0 {
            let to_read = (remaining as usize).min(RAW_FILE_CHUNK_BYTES);
            let mut buf = vec![0u8; to_read];
            let mut filled = 0usize;
            while filled < to_read {
                match reader.read(&mut buf[filled..to_read]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = chunk_tx.blocking_send(Err(e));
                        return Err(CoreError::Tunnel(
                            "disk read error during raw file stream".into(),
                        ));
                    }
                }
            }
            if filled == 0 {
                return Err(CoreError::Tunnel(format!(
                    "source file truncated mid-transfer ({remaining} bytes short)"
                )));
            }
            buf.truncate(filled);
            hasher.update(&buf);
            remaining -= filled as u64;
            if chunk_tx.blocking_send(Ok(Bytes::from(buf))).is_err() {
                return Err(CoreError::Tunnel(
                    "peer closed raw file receive stream early".into(),
                ));
            }
        }
        Ok(hasher.finalize())
    });

    let mut sent = 0u64;
    on_progress(0, size_bytes);
    while let Some(item) = chunk_rx.recv().await {
        match item {
            Ok(bytes) => {
                let len = bytes.len() as u64;
                if let Err(e) = send.write_chunk(bytes).await {
                    let _ = send.reset(VarInt::from_u32(STREAM_RESET_FILE_ABORT));
                    return Err(CoreError::Tunnel(format!(
                        "raw file QUIC write_chunk failed: {e}"
                    )));
                }
                sent += len;
                on_progress(sent, size_bytes);
            }
            Err(io_err) => {
                let _ = send.reset(VarInt::from_u32(STREAM_RESET_FILE_ABORT));
                return Err(CoreError::Io(io_err));
            }
        }
    }

    let digest = match reader_task.await {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => {
            let _ = send.reset(VarInt::from_u32(STREAM_RESET_FILE_ABORT));
            return Err(e);
        }
        Err(join_err) => {
            let _ = send.reset(VarInt::from_u32(STREAM_RESET_FILE_ABORT));
            return Err(CoreError::Tunnel(format!(
                "file reader thread panicked: {join_err}"
            )));
        }
    };

    if sent != size_bytes {
        let _ = send.reset(VarInt::from_u32(STREAM_RESET_FILE_ABORT));
        return Err(CoreError::Tunnel(format!(
            "raw file byte count mismatch: sent {sent}, expected {size_bytes}"
        )));
    }

    send.write_all(&digest)
        .await
        .map_err(|e| CoreError::Tunnel(format!("write raw file digest trailer failed: {e}")))?;
    Ok(digest)
}

/// Pipelined raw byte-stream receiver: reads `size_bytes` zero-copy `Bytes` chunks from QUIC
/// (`RecvStream::read_chunk`), pipes them to a dedicated blocking writer + hasher thread, then
/// reads and verifies the trailing 32-byte digest.
async fn recv_file_from_quic_raw(
    recv: &mut RecvStream,
    file: std::fs::File,
    size_bytes: u64,
    hash_alg: FileHashAlg,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<[u8; 32], CoreError> {
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<Bytes>(4);
    let writer_task = tokio::task::spawn_blocking(move || -> Result<[u8; 32], CoreError> {
        let mut writer = file;
        let mut hasher = StreamingHasher::new(hash_alg);
        while let Some(chunk) = chunk_rx.blocking_recv() {
            hasher.update(&chunk);
            writer.write_all(&chunk)?;
        }
        writer.flush()?;
        Ok(hasher.finalize())
    });

    let mut remaining = size_bytes;
    let mut received = 0u64;
    on_progress(0, size_bytes);
    while remaining > 0 {
        let max_len = (remaining as usize).min(RAW_FILE_CHUNK_BYTES);
        match recv.read_chunk(max_len).await {
            Ok(Some(chunk)) => {
                let len = chunk.len() as u64;
                if chunk_tx.send(chunk).await.is_err() {
                    break;
                }
                remaining -= len;
                received += len;
                on_progress(received, size_bytes);
            }
            Ok(None) => {
                drop(chunk_tx);
                let _ = writer_task.await;
                return Err(CoreError::Tunnel(format!(
                    "raw file stream closed early ({remaining} bytes remaining)"
                )));
            }
            Err(e) => {
                drop(chunk_tx);
                let _ = writer_task.await;
                return Err(CoreError::Tunnel(format!(
                    "raw file QUIC read_chunk failed: {e}"
                )));
            }
        }
    }
    drop(chunk_tx);

    let mut expected_digest = [0u8; 32];
    recv.read_exact(&mut expected_digest)
        .await
        .map_err(|e| CoreError::Tunnel(format!("missing 32-byte raw file digest trailer: {e}")))?;

    let actual_digest = writer_task
        .await
        .map_err(|e| CoreError::Tunnel(format!("file writer thread panicked: {e}")))??;

    if actual_digest != expected_digest {
        return Err(CoreError::Tunnel(format!(
            "{hash_alg:?} 校验不一致：期望 {}，实际 {}",
            hex_lower(&expected_digest),
            hex_lower(&actual_digest)
        )));
    }
    Ok(actual_digest)
}

async fn handle_host_file_push_raw(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FileRawPushRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FileRawPushRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_file_transfer {
        Some("被控端未开启「允许双向文件传输」权限")
    } else if !peer_perms.file_transfer {
        Some("权限不足：当前授权设备未开启「允许双向文件传输」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "file_push",
            format!(
                "path={} reason={}",
                audit_path_summary(&req.remote_path),
                audit_reason_head(reason)
            ),
            false,
        );
        write_framed_message(&mut send, &TunnelStatusResponse::err(reason)).await?;
        let _ = send.finish();
        return Ok(());
    }

    let dest_path = expand_tilde(req.remote_path.trim());
    if let Some(reason) = check_push_destination(&dest_path, req.overwrite) {
        ctx.record_structured_audit(
            peer_tag,
            "file_push",
            format!(
                "path={} reason={}",
                audit_path_summary(&req.remote_path),
                audit_reason_head(&reason)
            ),
            false,
        );
        write_framed_message(&mut send, &TunnelStatusResponse::err(reason)).await?;
        let _ = send.finish();
        return Ok(());
    }

    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                write_framed_message(
                    &mut send,
                    &TunnelStatusResponse::err(format!("创建目标目录失败: {e}")),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
        }
    }

    let part_path = temp_part_path(&dest_path);
    let mut part_guard = PartFileGuard::new(part_path.clone());
    let file = match std::fs::File::create(&part_path) {
        Ok(f) => f,
        Err(e) => {
            write_framed_message(
                &mut send,
                &TunnelStatusResponse::err(format!("创建临时文件失败: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    write_framed_message(&mut send, &TunnelStatusResponse::ok()).await?;

    let final_resp =
        match recv_file_from_quic_raw(&mut recv, file, req.size_bytes, req.hash_alg, |_, _| {})
            .await
        {
            Ok(digest) => {
                if dest_path.exists() && req.overwrite {
                    let _ = tokio::fs::remove_file(&dest_path).await;
                }
                match tokio::fs::rename(&part_path, &dest_path).await {
                    Ok(()) => {
                        part_guard.disarm();
                        let digest_hex = hex_lower(&digest);
                        ctx.log_audit(format!(
                            "已接收文件(raw) [{peer_tag}] → {} ({} bytes, {:?}={})",
                            dest_path.display(),
                            req.size_bytes,
                            req.hash_alg,
                            &digest_hex[..12]
                        ));
                        ctx.record_structured_audit(
                            peer_tag,
                            "file_push",
                            format!(
                                "path={} bytes={} hash={:?}:{}",
                                audit_path_summary(&req.remote_path),
                                req.size_bytes,
                                req.hash_alg,
                                &digest_hex[..12]
                            ),
                            true,
                        );
                        TunnelStatusResponse::ok()
                    }
                    Err(e) => {
                        let _ = tokio::fs::remove_file(&part_path).await;
                        TunnelStatusResponse::err(format!("落盘重命名失败: {e}"))
                    }
                }
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                TunnelStatusResponse::err(e.to_string())
            }
        };

    let _ = write_framed_message(&mut send, &final_resp).await;
    let _ = send.finish();
    Ok(())
}

async fn handle_host_file_pull_raw(
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: FileRawPullRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before FileRawPullRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = if !caps.allow_file_transfer {
        Some("被控端未开启「允许双向文件传输」权限")
    } else if !peer_perms.file_transfer {
        Some("权限不足：当前授权设备未开启「允许双向文件传输」权限")
    } else {
        None
    };
    if let Some(reason) = denied {
        ctx.record_structured_audit(
            peer_tag,
            "file_pull",
            format!(
                "path={} reason={}",
                audit_path_summary(&req.remote_path),
                audit_reason_head(reason)
            ),
            false,
        );
        write_framed_message(
            &mut send,
            &FileRawPullHeader {
                ok: false,
                size_bytes: 0,
                hash_alg: req.preferred_hash,
                error: Some(reason.into()),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }

    let src_path = expand_tilde(req.remote_path.trim());
    let meta = match std::fs::metadata(&src_path) {
        Ok(m) => m,
        Err(e) => {
            write_framed_message(
                &mut send,
                &FileRawPullHeader {
                    ok: false,
                    size_bytes: 0,
                    hash_alg: req.preferred_hash,
                    error: Some(format!("打开远端文件 {} 失败: {e}", src_path.display())),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    if !meta.is_file() {
        ctx.record_structured_audit(
            peer_tag,
            "file_pull",
            format!(
                "path={} reason=路径不是普通文件",
                audit_path_summary(&req.remote_path)
            ),
            false,
        );
        write_framed_message(
            &mut send,
            &FileRawPullHeader {
                ok: false,
                size_bytes: 0,
                hash_alg: req.preferred_hash,
                error: Some(format!("路径不是普通文件：{}", src_path.display())),
            },
        )
        .await?;
        let _ = send.finish();
        return Ok(());
    }
    let file = match std::fs::File::open(&src_path) {
        Ok(f) => f,
        Err(e) => {
            write_framed_message(
                &mut send,
                &FileRawPullHeader {
                    ok: false,
                    size_bytes: 0,
                    hash_alg: req.preferred_hash,
                    error: Some(format!("打开远端文件 {} 失败: {e}", src_path.display())),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    let size_bytes = meta.len();
    write_framed_message(
        &mut send,
        &FileRawPullHeader {
            ok: true,
            size_bytes,
            hash_alg: req.preferred_hash,
            error: None,
        },
    )
    .await?;

    let digest =
        stream_file_to_quic_raw(file, size_bytes, req.preferred_hash, &mut send, |_, _| {}).await?;
    let _ = send.finish();
    let digest_hex = hex_lower(&digest);
    ctx.log_audit(format!(
        "已发送文件(raw) [{peer_tag}] ← {} ({size_bytes} bytes, {:?}={})",
        src_path.display(),
        req.preferred_hash,
        &digest_hex[..12]
    ));
    ctx.record_structured_audit(
        peer_tag,
        "file_pull",
        format!(
            "path={} bytes={size_bytes} hash={:?}:{}",
            audit_path_summary(&req.remote_path),
            req.preferred_hash,
            &digest_hex[..12]
        ),
        true,
    );
    Ok(())
}

fn bulk_offer_error(msg: impl Into<String>) -> BulkChannelOffer {
    BulkChannelOffer {
        ok: false,
        error: Some(msg.into()),
        port: 0,
        candidate_addrs: Vec::new(),
        session_token: [0u8; 16],
        session_key: [0u8; 32],
        nonce_c2s: [0u8; 12],
        nonce_s2c: [0u8; 12],
        file_size: 0,
        hash_alg: FileHashAlg::Blake3,
    }
}

async fn host_bulk_candidates(conn: &AetherConnection, port: u16) -> Vec<String> {
    if conn.is_loopback_direct() {
        return vec![format!("127.0.0.1:{port}")];
    }
    discover_physical_ips()
        .await
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port).to_string())
        .collect()
}

async fn handle_host_bulk_negotiate(
    conn: AetherConnection,
    mut send: SendStream,
    mut recv: RecvStream,
    ctx: &TunnelHostContext,
    peer_tag: &str,
    peer_perms: PeerPermissions,
) -> Result<(), CoreError> {
    let req: BulkChannelRequest = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await?
        .ok_or_else(|| CoreError::Tunnel("EOF before BulkChannelRequest".into()))?;

    let caps = ctx.current_capabilities();
    let denied = match &req.purpose {
        BulkChannelPurpose::FilePush { .. } | BulkChannelPurpose::FilePull { .. } => {
            if !caps.allow_file_transfer {
                Some("被控端未开启「允许双向文件传输」权限")
            } else if !peer_perms.file_transfer {
                Some("权限不足：当前授权设备未开启「允许双向文件传输」权限")
            } else {
                None
            }
        }
        BulkChannelPurpose::TcpForward { .. } => {
            if !caps.allow_port_forward {
                Some("被控端未开启「允许端口共享/转发」权限")
            } else if !peer_perms.port_forward {
                Some("权限不足：当前授权设备未开启「允许端口共享/转发」权限")
            } else {
                None
            }
        }
    };
    if let Some(reason) = denied {
        let (action, detail) = match &req.purpose {
            BulkChannelPurpose::FilePush { remote_path, .. } => (
                "file_push",
                format!(
                    "path={} channel=bulk reason={}",
                    audit_path_summary(remote_path),
                    audit_reason_head(reason)
                ),
            ),
            BulkChannelPurpose::FilePull { remote_path, .. } => (
                "file_pull",
                format!(
                    "path={} channel=bulk reason={}",
                    audit_path_summary(remote_path),
                    audit_reason_head(reason)
                ),
            ),
            BulkChannelPurpose::TcpForward { .. } => (
                "port_forward",
                format!("channel=bulk reason={}", audit_reason_head(reason)),
            ),
        };
        ctx.record_structured_audit(peer_tag, action, detail, false);
        write_framed_message(&mut send, &bulk_offer_error(reason)).await?;
        let _ = send.finish();
        return Ok(());
    }
    let hub = match ctx.ensure_bulk_hub(conn.is_loopback_only()).await {
        Ok(h) => h,
        Err(e) => {
            write_framed_message(
                &mut send,
                &bulk_offer_error(format!("bulk TCP hub init failed: {e}")),
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };

    match req.purpose {
        BulkChannelPurpose::FilePush {
            remote_path,
            size_bytes,
            overwrite,
            hash_alg,
        } => {
            let dest_path = expand_tilde(remote_path.trim());
            if let Some(reason) = check_push_destination(&dest_path, overwrite) {
                ctx.record_structured_audit(
                    peer_tag,
                    "file_push",
                    format!(
                        "path={} channel=bulk reason={}",
                        audit_path_summary(&remote_path),
                        audit_reason_head(&reason)
                    ),
                    false,
                );
                write_framed_message(&mut send, &bulk_offer_error(reason)).await?;
                let _ = send.finish();
                return Ok(());
            }
            if let Some(parent) = dest_path.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(e) = tokio::fs::create_dir_all(parent).await {
                        write_framed_message(
                            &mut send,
                            &bulk_offer_error(format!("创建目标目录失败: {e}")),
                        )
                        .await?;
                        let _ = send.finish();
                        return Ok(());
                    }
                }
            }
            let part_path = temp_part_path(&dest_path);
            let mut part_guard = PartFileGuard::new(part_path.clone());
            let file = match std::fs::File::create(&part_path) {
                Ok(f) => f,
                Err(e) => {
                    write_framed_message(
                        &mut send,
                        &bulk_offer_error(format!("创建临时文件失败: {e}")),
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                }
            };

            let crypto = generate_bulk_crypto()?;
            let tcp_rx = hub.register_token(crypto.session_token);
            let candidates = host_bulk_candidates(&conn, hub.port()).await;
            write_framed_message(
                &mut send,
                &BulkChannelOffer {
                    ok: true,
                    error: None,
                    port: hub.port(),
                    candidate_addrs: candidates,
                    session_token: crypto.session_token,
                    session_key: crypto.session_key,
                    nonce_c2s: crypto.nonce_c2s,
                    nonce_s2c: crypto.nonce_s2c,
                    file_size: size_bytes,
                    hash_alg,
                },
            )
            .await?;

            let mut ctrl_eof = [0u8; 8];
            let tcp_opt = tokio::select! {
                res = tokio::time::timeout(Duration::from_secs(3), tcp_rx) => {
                    res.ok().and_then(Result::ok)
                }
                _ = recv.read(&mut ctrl_eof) => None,
            };
            let Some(tcp_stream) = tcp_opt else {
                hub.cancel_token(&crypto.session_token);
                drop(file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Ok(());
            };

            let (_bw, mut br) = split_aead_tcp(
                tcp_stream,
                &crypto.session_key,
                crypto.nonce_c2s,
                crypto.nonce_s2c,
                false,
            )?;
            let final_resp = match recv_file_from_bulk_tcp(
                &mut br,
                file,
                size_bytes,
                hash_alg,
                |_, _| {},
            )
            .await
            {
                Ok(digest) => {
                    if dest_path.exists() && overwrite {
                        let _ = tokio::fs::remove_file(&dest_path).await;
                    }
                    match tokio::fs::rename(&part_path, &dest_path).await {
                        Ok(()) => {
                            part_guard.disarm();
                            let digest_hex = hex_lower(&digest);
                            ctx.log_audit(format!(
                                    "已接收文件(direct-tcp) [{peer_tag}] → {} ({size_bytes} bytes, {:?}={})",
                                    dest_path.display(),
                                    hash_alg,
                                    &digest_hex[..12]
                                ));
                            ctx.record_structured_audit(
                                peer_tag,
                                "file_push",
                                format!(
                                    "path={} channel=bulk bytes={size_bytes} hash={:?}:{}",
                                    audit_path_summary(&remote_path),
                                    hash_alg,
                                    &digest_hex[..12]
                                ),
                                true,
                            );
                            TunnelStatusResponse::ok()
                        }
                        Err(e) => {
                            let _ = tokio::fs::remove_file(&part_path).await;
                            TunnelStatusResponse::err(format!("落盘重命名失败: {e}"))
                        }
                    }
                }
                Err(e) => {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    TunnelStatusResponse::err(e.to_string())
                }
            };

            let _ = write_framed_message(&mut send, &final_resp).await;
            let _ = send.finish();
            Ok(())
        }
        BulkChannelPurpose::FilePull {
            remote_path,
            preferred_hash,
        } => {
            let src_path = expand_tilde(remote_path.trim());
            let meta = match std::fs::metadata(&src_path) {
                Ok(m) => m,
                Err(e) => {
                    write_framed_message(
                        &mut send,
                        &bulk_offer_error(format!("打开远端文件 {} 失败: {e}", src_path.display())),
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                }
            };
            if !meta.is_file() {
                ctx.record_structured_audit(
                    peer_tag,
                    "file_pull",
                    format!(
                        "path={} channel=bulk reason=路径不是普通文件",
                        audit_path_summary(&remote_path)
                    ),
                    false,
                );
                write_framed_message(
                    &mut send,
                    &bulk_offer_error(format!("路径不是普通文件：{}", src_path.display())),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }
            let file = match std::fs::File::open(&src_path) {
                Ok(f) => f,
                Err(e) => {
                    write_framed_message(
                        &mut send,
                        &bulk_offer_error(format!("打开远端文件 {} 失败: {e}", src_path.display())),
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                }
            };
            let size_bytes = meta.len();

            let crypto = generate_bulk_crypto()?;
            let tcp_rx = hub.register_token(crypto.session_token);
            let candidates = host_bulk_candidates(&conn, hub.port()).await;
            write_framed_message(
                &mut send,
                &BulkChannelOffer {
                    ok: true,
                    error: None,
                    port: hub.port(),
                    candidate_addrs: candidates,
                    session_token: crypto.session_token,
                    session_key: crypto.session_key,
                    nonce_c2s: crypto.nonce_c2s,
                    nonce_s2c: crypto.nonce_s2c,
                    file_size: size_bytes,
                    hash_alg: preferred_hash,
                },
            )
            .await?;

            let mut ctrl_eof = [0u8; 8];
            let tcp_opt = tokio::select! {
                res = tokio::time::timeout(Duration::from_secs(3), tcp_rx) => {
                    res.ok().and_then(Result::ok)
                }
                _ = recv.read(&mut ctrl_eof) => None,
            };
            let Some(tcp_stream) = tcp_opt else {
                hub.cancel_token(&crypto.session_token);
                return Ok(());
            };

            let (mut bw, _br) = split_aead_tcp(
                tcp_stream,
                &crypto.session_key,
                crypto.nonce_c2s,
                crypto.nonce_s2c,
                false,
            )?;
            let digest =
                stream_file_to_bulk_tcp(file, size_bytes, preferred_hash, &mut bw, |_, _| {})
                    .await?;
            let digest_hex = hex_lower(&digest);
            ctx.log_audit(format!(
                "已发送文件(direct-tcp) [{peer_tag}] ← {} ({size_bytes} bytes, {:?}={})",
                src_path.display(),
                preferred_hash,
                &digest_hex[..12]
            ));
            ctx.record_structured_audit(
                peer_tag,
                "file_pull",
                format!(
                    "path={} channel=bulk bytes={size_bytes} hash={:?}:{}",
                    audit_path_summary(&remote_path),
                    preferred_hash,
                    &digest_hex[..12]
                ),
                true,
            );
            let _ = send.finish();
            Ok(())
        }
        BulkChannelPurpose::TcpForward {
            target_host,
            target_port,
        } => {
            let target_host = target_host.trim();
            if target_host.is_empty() || target_port == 0 {
                write_framed_message(&mut send, &bulk_offer_error("无效的转发目标地址或端口"))
                    .await?;
                let _ = send.finish();
                return Ok(());
            }
            if !caps.allow_lan_forward_targets && !is_loopback_host(target_host) {
                write_framed_message(
                    &mut send,
                    &bulk_offer_error(format!(
                        "被控端仅允许转发至本机 127.0.0.1/localhost（拒绝 {target_host}:{target_port}）"
                    )),
                )
                .await?;
                let _ = send.finish();
                return Ok(());
            }

            let resolved: Vec<SocketAddr> = match tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((target_host, target_port)),
            )
            .await
            {
                Ok(Ok(iter)) => iter.collect(),
                _ => {
                    write_framed_message(
                        &mut send,
                        &bulk_offer_error(format!("解析转发目标 {target_host}:{target_port} 失败")),
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                }
            };
            let chosen = if caps.allow_lan_forward_targets {
                resolved.into_iter().next()
            } else {
                resolved.into_iter().find(|a| a.ip().is_loopback())
            };
            let Some(target_sock) = chosen else {
                write_framed_message(&mut send, &bulk_offer_error("转发目标未解析到被允许的地址"))
                    .await?;
                let _ = send.finish();
                return Ok(());
            };
            let target_tcp = match tokio::time::timeout(
                Duration::from_secs(10),
                TcpStream::connect(target_sock),
            )
            .await
            {
                Ok(Ok(s)) => s,
                _ => {
                    write_framed_message(
                        &mut send,
                        &bulk_offer_error(format!("连接远端端口 {target_sock} 失败")),
                    )
                    .await?;
                    let _ = send.finish();
                    return Ok(());
                }
            };
            let _ = target_tcp.set_nodelay(true);

            let crypto = generate_bulk_crypto()?;
            let tcp_rx = hub.register_token(crypto.session_token);
            let candidates = host_bulk_candidates(&conn, hub.port()).await;
            write_framed_message(
                &mut send,
                &BulkChannelOffer {
                    ok: true,
                    error: None,
                    port: hub.port(),
                    candidate_addrs: candidates,
                    session_token: crypto.session_token,
                    session_key: crypto.session_key,
                    nonce_c2s: crypto.nonce_c2s,
                    nonce_s2c: crypto.nonce_s2c,
                    file_size: 0,
                    hash_alg: FileHashAlg::Blake3,
                },
            )
            .await?;

            let mut ctrl_eof = [0u8; 8];
            let tcp_opt = tokio::select! {
                res = tokio::time::timeout(Duration::from_secs(3), tcp_rx) => {
                    res.ok().and_then(Result::ok)
                }
                _ = recv.read(&mut ctrl_eof) => None,
            };
            let Some(bulk_stream) = tcp_opt else {
                hub.cancel_token(&crypto.session_token);
                return Ok(());
            };

            let (bw, br) = split_aead_tcp(
                bulk_stream,
                &crypto.session_key,
                crypto.nonce_c2s,
                crypto.nonce_s2c,
                false,
            )?;
            let tx = Arc::new(AtomicU64::new(0));
            let rx = Arc::new(AtomicU64::new(0));
            pipe_tcp_and_bulk_tcp(target_tcp, bw, br, tx, rx).await;
            let _ = send.finish();
            Ok(())
        }
    }
}

// ============================================================================
// Client-side Tunnel API
// ============================================================================

/// Captured result of a non-interactive remote command execution (`exec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

/// Live stats for an active local or reverse port-forwarding rule.
#[derive(Debug, Clone, Copy, Default)]
pub struct ForwardStats {
    pub active_connections: u32,
    pub total_connections: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
}

/// Handle controlling a running local TCP port-forwarding listener (`local -> remote`).
pub struct ActiveLocalForward {
    pub bound_addr: SocketAddr,
    pub target_host: String,
    pub target_port: u16,
    stop_tx: watch::Sender<bool>,
    active_conns: Arc<AtomicU32>,
    total_conns: Arc<AtomicU64>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
}

impl ActiveLocalForward {
    pub fn stats(&self) -> ForwardStats {
        ForwardStats {
            active_connections: self.active_conns.load(Ordering::Relaxed),
            total_connections: self.total_conns.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
        }
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for ActiveLocalForward {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Handle controlling a running reverse TCP port-forwarding rule (`remote -> local`).
pub struct ActiveReverseForward {
    pub forward_id: u32,
    pub bound_remote_port: u16,
    pub local_target: SocketAddr,
    stop_tx: watch::Sender<bool>,
    reverse_table: Arc<Mutex<HashMap<u32, ReverseTargetEntry>>>,
    active_conns: Arc<AtomicU32>,
    total_conns: Arc<AtomicU64>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
}

impl ActiveReverseForward {
    pub fn stats(&self) -> ForwardStats {
        ForwardStats {
            active_connections: self.active_conns.load(Ordering::Relaxed),
            total_connections: self.total_conns.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
        }
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
        if let Ok(mut guard) = self.reverse_table.lock() {
            guard.remove(&self.forward_id);
        }
    }
}

impl Drop for ActiveReverseForward {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
struct ReverseTargetEntry {
    local_target: SocketAddr,
    active_conns: Arc<AtomicU32>,
    total_conns: Arc<AtomicU64>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
}

/// Client-side handle to a live interactive remote PTY shell.
pub struct PtyClientSession {
    send: SendStream,
    recv: RecvStream,
}

impl PtyClientSession {
    pub fn split(self) -> (PtyClientWriter, PtyClientReader) {
        (
            PtyClientWriter { send: self.send },
            PtyClientReader { recv: self.recv },
        )
    }

    pub async fn send_input(&mut self, bytes: Vec<u8>) -> Result<(), CoreError> {
        write_framed_message(&mut self.send, &PtyClientMessage::Input(bytes)).await?;
        Ok(())
    }

    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<(), CoreError> {
        write_framed_message(&mut self.send, &PtyClientMessage::Resize { cols, rows }).await?;
        Ok(())
    }

    pub async fn close(&mut self) -> Result<(), CoreError> {
        let _ = write_framed_message(&mut self.send, &PtyClientMessage::Close).await;
        let _ = self.send.finish();
        Ok(())
    }

    pub async fn recv(&mut self) -> Result<Option<PtyServerMessage>, CoreError> {
        Ok(read_framed_message(&mut self.recv, MAX_TUNNEL_FRAME_BYTES).await?)
    }
}

pub struct PtyClientWriter {
    send: SendStream,
}

impl PtyClientWriter {
    pub async fn send_input(&mut self, bytes: Vec<u8>) -> Result<(), CoreError> {
        write_framed_message(&mut self.send, &PtyClientMessage::Input(bytes)).await?;
        Ok(())
    }

    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<(), CoreError> {
        write_framed_message(&mut self.send, &PtyClientMessage::Resize { cols, rows }).await?;
        Ok(())
    }

    pub async fn close(&mut self) {
        let _ = write_framed_message(&mut self.send, &PtyClientMessage::Close).await;
        let _ = self.send.finish();
    }
}

pub struct PtyClientReader {
    recv: RecvStream,
}

impl PtyClientReader {
    pub async fn recv(&mut self) -> Result<Option<PtyServerMessage>, CoreError> {
        Ok(read_framed_message(&mut self.recv, MAX_TUNNEL_FRAME_BYTES).await?)
    }
}

struct TunnelClientInner {
    conn: AetherConnection,
    reverse_table: Arc<Mutex<HashMap<u32, ReverseTargetEntry>>>,
    next_forward_id: AtomicU32,
    /// If Direct Bulk TCP dial fails (e.g. NAT/firewall blocks TCP while UDP P2P works), suppress
    /// repeated 350ms probes for 60s and route immediately over QUIC raw streams.
    bulk_tcp_cooldown_until: Mutex<Option<std::time::Instant>>,
}

/// High-level multiplexed headless tunnel client over a single `ALPN_AETHER_TUNNEL_V1` connection.
#[derive(Clone)]
pub struct TunnelClient {
    inner: Arc<TunnelClientInner>,
}

impl TunnelClient {
    /// Wrap an already-connected `ALPN_AETHER_TUNNEL_V1` connection and start listening for
    /// host-initiated reverse-forward streams.
    pub fn new(conn: AetherConnection) -> Self {
        let reverse_table: Arc<Mutex<HashMap<u32, ReverseTargetEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let conn_bg = conn.clone();
        let table_bg = Arc::clone(&reverse_table);
        tokio::spawn(async move {
            loop {
                let Ok((send, mut recv)) = conn_bg.accept_raw_bi().await else {
                    break;
                };
                let table_stream = Arc::clone(&table_bg);
                let reverse_conn = conn_bg.clone();
                tokio::spawn(async move {
                    let mut tag = [0u8; 1];
                    if recv.read_exact(&mut tag).await.is_err() {
                        return;
                    }
                    if tag[0] != TunnelStreamKind::ReverseForwardAccept as u8 {
                        return;
                    }
                    let Ok(Some(hdr)) = read_framed_message::<ReverseForwardAcceptHeader>(
                        &mut recv,
                        MAX_TUNNEL_FRAME_BYTES,
                    )
                    .await
                    else {
                        return;
                    };
                    let entry = table_stream
                        .lock()
                        .ok()
                        .and_then(|g| g.get(&hdr.forward_id).cloned());
                    let Some(entry) = entry else {
                        warn!(forward_id = hdr.forward_id, "unknown reverse forward_id");
                        return;
                    };
                    let Ok(tcp) = tokio::time::timeout(
                        Duration::from_secs(10),
                        TcpStream::connect(entry.local_target),
                    )
                    .await
                    else {
                        return;
                    };
                    let Ok(tcp) = tcp else { return };
                    let _ = tcp.set_nodelay(true);
                    entry.active_conns.fetch_add(1, Ordering::Relaxed);
                    entry.total_conns.fetch_add(1, Ordering::Relaxed);
                    let pipe = pipe_tcp_and_quic(
                        tcp,
                        send,
                        recv,
                        Arc::clone(&entry.bytes_tx),
                        Arc::clone(&entry.bytes_rx),
                    );
                    tokio::select! {
                        _ = reverse_conn.closed() => {}
                        _ = pipe => {}
                    }
                    entry.active_conns.fetch_sub(1, Ordering::Relaxed);
                });
            }
        });

        let client = Self {
            inner: Arc::new(TunnelClientInner {
                conn: conn.clone(),
                reverse_table,
                next_forward_id: AtomicU32::new(1),
                bulk_tcp_cooldown_until: Mutex::new(None),
            }),
        };

        // Background non-blocking physical-NIC TUN-bypass P2P upgrade: never delays the first
        // command, and promotes persistent tunnels (`mux-daemon`, `forward`, `shell`) from Relay
        // onto a direct physical-NIC QUIC link within ~0.5–1.5s whenever UDP traversal succeeds.
        if !conn.is_loopback_only() && conn.link_metrics(0.0).path_mode != PathMode::DirectP2p {
            let client_bg = client.clone();
            tokio::spawn(async move {
                match client_bg.try_upgrade_direct().await {
                    Ok(addr) => {
                        info!(%addr, "tunnel background direct physical-NIC QUIC upgrade succeeded");
                    }
                    Err(e) => {
                        debug!(error = %e, "tunnel background direct P2P upgrade did not connect; staying on baseline link");
                    }
                }
            });
        }

        client
    }

    /// Actively negotiate and establish an OS-kernel TUN-bypass direct physical-NIC QUIC link
    /// over `TunnelStreamKind::DirectUpgrade` (0x0C) and promote this `TunnelClient` onto it.
    pub async fn try_upgrade_direct(&self) -> Result<SocketAddr, CoreError> {
        if let Some(addr) = self.inner.conn.direct_remote_addr() {
            return Ok(addr);
        }
        let prep = DirectPunchPrepared::prepare(&[], self.inner.conn.is_loopback_only())
            .await
            .map_err(|e| CoreError::Tunnel(format!("prepare direct P2P failed: {e}")))?;

        let (mut send, mut recv) = self.inner.conn.open_baseline_bi().await?;
        send.write_all(&[TunnelStreamKind::DirectUpgrade as u8])
            .await
            .map_err(|e| CoreError::Tunnel(format!("write DirectUpgrade tag failed: {e}")))?;
        write_framed_message(&mut send, &prep.offer).await?;
        let _ = send.finish();

        let host_offer: DirectPunchOffer = tokio::time::timeout(
            Duration::from_secs(12),
            read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES),
        )
        .await
        .map_err(|_| CoreError::Tunnel("timed out waiting for Host DirectUpgrade offer".into()))??
        .ok_or_else(|| {
            CoreError::Tunnel(
                "remote host closed DirectUpgrade stream (likely older version)".into(),
            )
        })?;

        let base_rtt =
            Duration::from_secs_f32((self.inner.conn.link_metrics(0.0).rtt_ms / 1000.0).max(0.0));
        let local_secret = self.inner.conn.local_secret_key().clone();
        let remote_id = self.inner.conn.remote_id();
        let link = prep
            .punch_and_establish_with_rtt(
                false,
                &local_secret,
                remote_id,
                host_offer,
                Some(base_rtt),
            )
            .await
            .map_err(CoreError::Tunnel)?;
        let remote_addr = link.remote_addr;
        self.inner.conn.attach_direct_link(link);
        Ok(remote_addr)
    }

    fn should_try_bulk_tcp(&self) -> bool {
        if self.inner.conn.direct_remote_ip().is_none() {
            return false;
        }
        if let Ok(guard) = self.inner.bulk_tcp_cooldown_until.lock() {
            if let Some(until) = *guard {
                if std::time::Instant::now() < until {
                    return false;
                }
            }
        }
        true
    }

    fn record_bulk_tcp_cooldown(&self) {
        if let Ok(mut guard) = self.inner.bulk_tcp_cooldown_until.lock() {
            *guard = Some(std::time::Instant::now() + Duration::from_secs(60));
        }
    }

    pub fn remote_id(&self) -> EndpointId {
        self.inner.conn.remote_id()
    }

    pub fn link_metrics(&self) -> LinkMetrics {
        self.inner.conn.link_metrics(0.0)
    }

    pub async fn closed(&self) {
        self.inner.conn.closed().await;
    }

    pub fn close(&self) {
        self.inner.conn.close(0, b"tunnel client closed");
    }

    async fn open_tagged_stream(
        &self,
        kind: TunnelStreamKind,
    ) -> Result<(SendStream, RecvStream), CoreError> {
        let (mut send, recv) = self.inner.conn.open_raw_bi().await?;
        send.write_all(&[kind as u8])
            .await
            .map_err(|e| CoreError::Tunnel(format!("write stream kind failed: {e}")))?;
        Ok((send, recv))
    }

    /// Query remote Host metadata (device name, OS, arch, home directory, enabled capabilities).
    pub async fn info(&self) -> Result<TunnelInfoResponse, CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::Info).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed stream before TunnelInfoResponse".into()))
    }

    /// Query remote Host build version, commit SHA, and canonical release target.
    pub async fn version(&self) -> Result<TunnelVersionResponse, CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::Version).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| {
                CoreError::Tunnel("host closed stream before TunnelVersionResponse".into())
            })
    }

    /// Lightweight zero-disk ping returning Host state and measured round-trip latency in ms.
    pub async fn ping(&self) -> Result<(TunnelPingResponse, f32), CoreError> {
        let started = std::time::Instant::now();
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::Ping).await?;
        write_framed_message(
            &mut send,
            &TunnelPingRequest {
                client_unix_us: now_unix_us(),
            },
        )
        .await?;
        let _ = send.finish();
        let resp: TunnelPingResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| {
                CoreError::Tunnel("host closed stream before TunnelPingResponse".into())
            })?;
        Ok((resp, started.elapsed().as_secs_f32() * 1000.0))
    }

    /// Open a raw forwarded TCP byte stream to `(target_host, target_port)` on remote Host.
    /// Used by local SOCKS5 dynamic proxy and `ssh-proxy` (`ProxyCommand`).
    pub async fn open_tcp_forward_stream(
        &self,
        target_host: &str,
        target_port: u16,
    ) -> Result<(SendStream, RecvStream), CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::TcpForward)
            .await?;
        let req = TcpForwardRequest {
            target_host: target_host.to_string(),
            target_port,
        };
        write_framed_message(&mut send, &req).await?;
        let resp: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed TcpForward stream".into()))?;
        if !resp.ok {
            let msg = resp
                .error
                .unwrap_or_else(|| "remote host rejected TCP forward".into());
            if msg.contains("权限") || msg.contains("拒绝") {
                return Err(CoreError::PermissionDenied(msg));
            }
            return Err(CoreError::Tunnel(msg));
        }
        Ok((send, recv))
    }

    /// List entries inside a remote directory (empty or `"~"` resolves to Host home dir).
    pub async fn fs_list(&self, path: String) -> Result<FsListResponse, CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::FsList).await?;
        write_framed_message(&mut send, &FsListRequest { path }).await?;
        let _ = send.finish();
        let resp: FsListResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed FsList stream".into()))?;
        if !resp.ok {
            let msg = resp.error.unwrap_or_else(|| "fs_list failed".into());
            if msg.contains("权限") {
                return Err(CoreError::PermissionDenied(msg));
            }
            return Err(CoreError::Tunnel(msg));
        }
        Ok(resp)
    }

    /// Create a remote directory recursively (`mkdir -p`).
    pub async fn fs_mkdir(&self, path: String) -> Result<(), CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::FsMkdir).await?;
        write_framed_message(&mut send, &FsMkdirRequest { path }).await?;
        let _ = send.finish();
        let resp: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed FsMkdir stream".into()))?;
        if !resp.ok {
            return Err(CoreError::Tunnel(
                resp.error.unwrap_or_else(|| "fs_mkdir failed".into()),
            ));
        }
        Ok(())
    }

    /// Remove a remote file or directory (`recursive = true` for `rm -rf`).
    pub async fn fs_remove(&self, path: String, recursive: bool) -> Result<(), CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::FsRemove).await?;
        write_framed_message(&mut send, &FsRemoveRequest { path, recursive }).await?;
        let _ = send.finish();
        let resp: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed FsRemove stream".into()))?;
        if !resp.ok {
            return Err(CoreError::Tunnel(
                resp.error.unwrap_or_else(|| "fs_remove failed".into()),
            ));
        }
        Ok(())
    }

    /// Rename or move a remote file/directory.
    pub async fn fs_rename(&self, from: String, to: String) -> Result<(), CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::FsRename).await?;
        write_framed_message(&mut send, &FsRenameRequest { from, to }).await?;
        let _ = send.finish();
        let resp: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed FsRename stream".into()))?;
        if !resp.ok {
            return Err(CoreError::Tunnel(
                resp.error.unwrap_or_else(|| "fs_rename failed".into()),
            ));
        }
        Ok(())
    }

    /// Toggle or configure Host Privacy Screen / custom screensaver over headless tunnel.
    pub async fn set_privacy_screen(
        &self,
        cfg: PrivacyScreenConfig,
    ) -> Result<PrivacyScreenStatus, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::PrivacyScreen)
            .await?;
        write_framed_message(&mut send, &cfg).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed PrivacyScreen stream".into()))
    }

    /// Trigger a gated remote system power action (lock/sleep/restart/shutdown).
    ///
    /// Sends the legacy wire variant, byte-identical to the pre-v2 `RemotePowerAction` payload.
    pub async fn power_action(&self, action: RemotePowerAction) -> Result<String, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::PowerAction)
            .await?;
        write_framed_message(&mut send, &PowerActionWire::from(action)).await?;
        let _ = send.finish();
        let resp: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed PowerAction stream".into()))?;
        if !resp.ok {
            let msg = resp.error.unwrap_or_else(|| "power action rejected".into());
            if msg.contains("权限") {
                return Err(CoreError::PermissionDenied(msg));
            }
            return Err(CoreError::Tunnel(msg));
        }
        Ok(resp.error.unwrap_or_else(|| "ok".into()))
    }

    /// Submit a POWER-03 request with stable `operation_id`, impact acknowledgement, cancellation,
    /// expiry, and honest outcome classification over the existing `0x14` tunnel stream.
    ///
    /// Like the legacy `power_action` call, this method has no built-in timeout; callers should
    /// wrap it with their own deadline when waiting on a host response.
    pub async fn power_action_v2(
        &self,
        request: PowerActionRequest,
    ) -> Result<PowerActionResponse, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::PowerAction)
            .await?;
        write_framed_message(&mut send, &PowerActionWire::V2(request)).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed PowerAction stream".into()))
    }

    /// Query recent structured security audit log entries from Host.
    pub async fn query_audit(&self, limit: u32) -> Result<Vec<AuditLogEntry>, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::AuditQuery)
            .await?;
        write_framed_message(&mut send, &AuditQueryRequest { limit }).await?;
        let _ = send.finish();
        let resp: AuditQueryResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed AuditQuery stream".into()))?;
        Ok(resp.entries)
    }

    /// Query exposed A2A Agent Hub catalog on the remote Host (`TunnelStreamKind::AgentCatalog`).
    pub async fn query_agent_catalog(
        &self,
        req: AgentCatalogRequest,
    ) -> Result<AgentCatalogResponse, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::AgentCatalog)
            .await?;
        write_framed_message(&mut send, &req).await?;
        let _ = send.finish();
        let resp: AgentCatalogResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| {
                CoreError::Tunnel("host closed AgentCatalog stream (older host version?)".into())
            })?;
        if !resp.ok {
            let msg = resp
                .error
                .unwrap_or_else(|| "AgentCatalog rejected by host".into());
            if msg.contains("权限") {
                return Err(CoreError::PermissionDenied(msg));
            }
            return Err(CoreError::Tunnel(msg));
        }
        Ok(resp)
    }

    /// Execute a unary A2A JSON-RPC 2.0 request on a remote Host (`TunnelStreamKind::AgentRpc`).
    pub async fn call_agent_rpc(
        &self,
        req: AgentRpcRequest,
    ) -> Result<AgentRpcResponse, CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::AgentRpc).await?;
        write_framed_message(&mut send, &req).await?;
        let _ = send.finish();
        let resp: AgentRpcResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed AgentRpc stream".into()))?;
        if !resp.ok {
            let msg = resp
                .error
                .clone()
                .unwrap_or_else(|| "AgentRpc failed on host".into());
            if msg.contains("权限") {
                return Err(CoreError::PermissionDenied(msg));
            }
        }
        Ok(resp)
    }

    /// Execute a HITL v2 Agent RPC request on a remote Host (`TunnelStreamKind::ApprovalRequest`,
    /// `0x1B`). Unlike the legacy v1 path, the v2 response carries canonical HITL error codes
    /// (`-32005..-32011`), an optional approval challenge, and only a hash-chain tail anchor.
    pub async fn call_agent_rpc_v2(
        &self,
        req: AgentRpcRequestV2,
    ) -> Result<AgentRpcResponseV2, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::ApprovalRequest)
            .await?;
        write_framed_message(&mut send, &req).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed ApprovalRequest stream".into()))
    }

    /// Submit a human approval decision on `TunnelStreamKind::ApprovalDecision` (`0x1C`).
    /// Remote peers may only deny/cancel; physical approval is accepted exclusively on the Host.
    pub async fn send_approval_decision(
        &self,
        decision: ApprovalDecisionPayload,
    ) -> Result<ApprovalStatusEvent, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::ApprovalDecision)
            .await?;
        write_framed_message(&mut send, &decision).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed ApprovalDecision stream".into()))
    }

    /// Query pending/approved challenge status on `TunnelStreamKind::ApprovalStatus` (`0x1D`).
    pub async fn query_approval_status(
        &self,
        query: ApprovalStatusQuery,
    ) -> Result<ApprovalStatusEvent, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::ApprovalStatus)
            .await?;
        write_framed_message(&mut send, &query).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed ApprovalStatus stream".into()))
    }

    /// Execute a streaming A2A JSON-RPC 2.0 call on a remote Host (`TunnelStreamKind::AgentRpcStream`).
    pub async fn call_agent_rpc_stream(
        &self,
        req: AgentRpcRequest,
        event_tx: mpsc::UnboundedSender<AgentStreamFrame>,
    ) -> Result<(), CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::AgentRpcStream)
            .await?;
        write_framed_message(&mut send, &req).await?;
        let _ = send.finish();
        while let Some(frame) =
            read_framed_message::<AgentStreamFrame>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await?
        {
            let is_done = matches!(
                frame,
                AgentStreamFrame::End | AgentStreamFrame::Error { .. }
            );
            if event_tx.send(frame).is_err() || is_done {
                break;
            }
        }
        Ok(())
    }

    /// Fetch a staged A2A task artifact (`TunnelStreamKind::AgentArtifactFetch`) and verify BLAKE3.
    pub async fn fetch_agent_artifact(
        &self,
        req: AgentArtifactFetchRequest,
    ) -> Result<(AgentArtifactHeader, Vec<u8>), CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::AgentArtifactFetch)
            .await?;
        write_framed_message(&mut send, &req).await?;
        let _ = send.finish();
        let hdr: AgentArtifactHeader = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed AgentArtifactFetch stream".into()))?;
        if !hdr.ok {
            let msg = hdr
                .error
                .unwrap_or_else(|| "artifact fetch rejected by host".into());
            if msg.contains("权限") {
                return Err(CoreError::PermissionDenied(msg));
            }
            return Err(CoreError::Tunnel(msg));
        }

        let mut out = Vec::with_capacity(hdr.size_bytes.min(32 * 1024 * 1024) as usize);
        let mut hasher = blake3::Hasher::new();
        while let Some(frame) =
            read_framed_message::<AgentArtifactFrame>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await?
        {
            match frame {
                AgentArtifactFrame::Chunk(chunk) => {
                    hasher.update(&chunk);
                    out.extend_from_slice(&chunk);
                }
                AgentArtifactFrame::Finish { blake3_hex } => {
                    let computed = hasher.finalize().to_hex().to_string();
                    if computed != blake3_hex {
                        return Err(CoreError::Tunnel(format!(
                            "artifact BLAKE3 mismatch: expected {blake3_hex}, got {computed}"
                        )));
                    }
                    return Ok((hdr, out));
                }
                AgentArtifactFrame::Abort { error } => {
                    return Err(CoreError::Tunnel(format!(
                        "artifact fetch aborted by host: {error}"
                    )));
                }
            }
        }
        Err(CoreError::Tunnel(
            "host closed AgentArtifactFetch stream before Finish frame".into(),
        ))
    }

    /// Query the Host operation ledger for an idempotent operation's current record.
    pub async fn query_operation(
        &self,
        operation_id: &str,
    ) -> Result<OperationResponse, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::OperationQuery)
            .await?;
        write_framed_message(
            &mut send,
            &OperationQueryRequest {
                operation_id: operation_id.to_string(),
            },
        )
        .await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed OperationQuery stream".into()))
    }

    /// Submit an idempotent operation. The Host executes it at most once per `operation_id`;
    /// duplicate submissions replay the existing record (`replayed = true`).
    pub async fn submit_operation(
        &self,
        request: OperationSubmitRequest,
    ) -> Result<OperationResponse, CoreError> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::OperationSubmit)
            .await?;
        write_framed_message(&mut send, &request).await?;
        let _ = send.finish();
        read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed OperationSubmit stream".into()))
    }

    /// Execute a command on the remote Host with real-time streaming callbacks for stdout/stderr.
    pub async fn exec_streaming(
        &self,
        req: ExecRequest,
        mut on_event: impl FnMut(ExecEvent),
    ) -> Result<i32, CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::Exec).await?;
        write_framed_message(&mut send, &req).await?;
        let _ = send.finish();

        while let Some(ev) =
            read_framed_message::<ExecEvent>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await?
        {
            match ev {
                ExecEvent::Exit { code, error } => {
                    if let Some(err_msg) = error {
                        if err_msg.contains("权限") {
                            return Err(CoreError::PermissionDenied(err_msg));
                        }
                        return Err(CoreError::Tunnel(err_msg));
                    }
                    on_event(ExecEvent::Exit { code, error: None });
                    return Ok(code);
                }
                other => on_event(other),
            }
        }
        Err(CoreError::Tunnel(
            "remote exec stream ended without Exit event".into(),
        ))
    }

    /// Execute a command on the remote Host and collect all stdout/stderr + exit code.
    pub async fn exec_capture(&self, req: ExecRequest) -> Result<ExecOutput, CoreError> {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit_code = self
            .exec_streaming(req, |ev| match ev {
                ExecEvent::Stdout(chunk) => stdout.extend_from_slice(&chunk),
                ExecEvent::Stderr(chunk) => stderr.extend_from_slice(&chunk),
                ExecEvent::Exit { .. } => {}
            })
            .await?;
        Ok(ExecOutput {
            stdout,
            stderr,
            exit_code,
        })
    }

    /// Start a local TCP listener forwarding every connection to `target_host:target_port` on Host.
    pub async fn start_local_forward(
        &self,
        listen_addr: SocketAddr,
        target_host: String,
        target_port: u16,
    ) -> Result<ActiveLocalForward, CoreError> {
        let listener = TcpListener::bind(listen_addr).await?;
        let bound_addr = listener.local_addr()?;

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let active_conns = Arc::new(AtomicU32::new(0));
        let total_conns = Arc::new(AtomicU64::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));

        let client = self.clone();
        let host_c = target_host.clone();
        let active_c = Arc::clone(&active_conns);
        let total_c = Arc::clone(&total_conns);
        let tx_c = Arc::clone(&bytes_tx);
        let rx_c = Arc::clone(&bytes_rx);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = client.closed() => break,
                    accepted = listener.accept() => {
                        let Ok((tcp, _)) = accepted else { break };
                        let _ = tcp.set_nodelay(true);
                        let client_s = client.clone();
                        let t_host = host_c.clone();
                        let active_s = Arc::clone(&active_c);
                        let total_s = Arc::clone(&total_c);
                        let tx_s = Arc::clone(&tx_c);
                        let rx_s = Arc::clone(&rx_c);
                        tokio::spawn(async move {
                            // Fast path: when DirectP2p is active, try Direct Encrypted TCP Bulk
                            // Bypass first (10-25x higher throughput on LAN/loopback/IPv6),
                            // transparently falling back to QUIC stream when NAT/firewall blocks TCP.
                            if client_s.should_try_bulk_tcp() {
                                if let Ok((mut ctrl_send, mut ctrl_recv)) = client_s
                                    .open_tagged_stream(TunnelStreamKind::BulkChannelNegotiate)
                                    .await
                                {
                                    let req = BulkChannelRequest {
                                        purpose: BulkChannelPurpose::TcpForward {
                                            target_host: t_host.clone(),
                                            target_port,
                                        },
                                    };
                                    if write_framed_message(&mut ctrl_send, &req).await.is_ok() {
                                        if let Ok(Some(offer)) = read_framed_message::<BulkChannelOffer>(
                                            &mut ctrl_recv,
                                            MAX_TUNNEL_FRAME_BYTES,
                                        )
                                        .await
                                        {
                                            if !offer.ok {
                                                warn!(error = ?offer.error, "remote host rejected bulk TCP forward");
                                                return;
                                            }
                                            let candidates = build_bulk_tcp_candidates(
                                                client_s.inner.conn.direct_remote_ip(),
                                                offer.port,
                                                &offer.candidate_addrs,
                                            );
                                            if let Some(bulk_stream) = dial_bulk_tcp(
                                                &candidates,
                                                offer.session_token,
                                                Duration::from_millis(350),
                                            )
                                            .await
                                            {
                                                if let Ok((bw, br)) = split_aead_tcp(
                                                    bulk_stream,
                                                    &offer.session_key,
                                                    offer.nonce_c2s,
                                                    offer.nonce_s2c,
                                                    true,
                                                ) {
                                                    active_s.fetch_add(1, Ordering::Relaxed);
                                                    total_s.fetch_add(1, Ordering::Relaxed);
                                                    tokio::select! { _ = client_s.closed() => {}, _ = pipe_tcp_and_bulk_tcp(tcp, bw, br, tx_s, rx_s) => {} }
                                                    active_s.fetch_sub(1, Ordering::Relaxed);
                                                    let _ = ctrl_send.finish();
                                                    return;
                                                }
                                            } else {
                                                client_s.record_bulk_tcp_cooldown();
                                                let _ = ctrl_send.finish();
                                            }
                                        }
                                    }
                                }
                            }

                            let Ok((mut send, mut recv)) = client_s.open_tagged_stream(TunnelStreamKind::TcpForward).await else {
                                return;
                            };
                            let req = TcpForwardRequest {
                                target_host: t_host,
                                target_port,
                            };
                            if write_framed_message(&mut send, &req).await.is_err() {
                                return;
                            }
                            let Ok(Some(status)) = read_framed_message::<TunnelStatusResponse>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await else {
                                return;
                            };
                            if !status.ok {
                                warn!(error = ?status.error, "remote host rejected TCP forward connection");
                                return;
                            }
                            active_s.fetch_add(1, Ordering::Relaxed);
                            total_s.fetch_add(1, Ordering::Relaxed);
                            tokio::select! { _ = client_s.closed() => {}, _ = pipe_tcp_and_quic(tcp, send, recv, tx_s, rx_s) => {} }
                            active_s.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }
            }
        });

        Ok(ActiveLocalForward {
            bound_addr,
            target_host,
            target_port,
            stop_tx,
            active_conns,
            total_conns,
            bytes_tx,
            bytes_rx,
        })
    }

    /// Ask the remote Host to bind `127.0.0.1:remote_port` and forward connections back to `local_target`.
    pub async fn start_reverse_forward(
        &self,
        remote_port: u16,
        local_target: SocketAddr,
    ) -> Result<ActiveReverseForward, CoreError> {
        let forward_id = self.inner.next_forward_id.fetch_add(1, Ordering::Relaxed);
        let active_conns = Arc::new(AtomicU32::new(0));
        let total_conns = Arc::new(AtomicU64::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));

        if let Ok(mut guard) = self.inner.reverse_table.lock() {
            guard.insert(
                forward_id,
                ReverseTargetEntry {
                    local_target,
                    active_conns: Arc::clone(&active_conns),
                    total_conns: Arc::clone(&total_conns),
                    bytes_tx: Arc::clone(&bytes_tx),
                    bytes_rx: Arc::clone(&bytes_rx),
                },
            );
        }

        let (mut send, mut recv) = match self
            .open_tagged_stream(TunnelStreamKind::ReverseForwardBind)
            .await
        {
            Ok(pair) => pair,
            Err(e) => {
                if let Ok(mut guard) = self.inner.reverse_table.lock() {
                    guard.remove(&forward_id);
                }
                return Err(e);
            }
        };

        write_framed_message(
            &mut send,
            &ReverseForwardBindRequest {
                forward_id,
                remote_port,
            },
        )
        .await?;

        let resp: ReverseForwardBindResponse =
            read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
                .await?
                .ok_or_else(|| {
                    CoreError::Tunnel("host closed stream before ReverseForwardBindResponse".into())
                })?;

        if !resp.ok {
            if let Ok(mut guard) = self.inner.reverse_table.lock() {
                guard.remove(&forward_id);
            }
            let err = resp
                .error
                .unwrap_or_else(|| "remote reverse forward bind failed".into());
            if err.contains("权限") {
                return Err(CoreError::PermissionDenied(err));
            }
            return Err(CoreError::Tunnel(err));
        }

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let table_cleanup = Arc::clone(&self.inner.reverse_table);
        tokio::spawn(async move {
            let mut sink = [0u8; 8];
            tokio::select! {
                _ = stop_rx.changed() => {}
                _ = recv.read(&mut sink) => {}
            }
            let _ = send.finish();
            if let Ok(mut guard) = table_cleanup.lock() {
                guard.remove(&forward_id);
            }
        });

        Ok(ActiveReverseForward {
            forward_id,
            bound_remote_port: resp.bound_port,
            local_target,
            stop_tx,
            reverse_table: Arc::clone(&self.inner.reverse_table),
            active_conns,
            total_conns,
            bytes_tx,
            bytes_rx,
        })
    }

    /// Open an interactive native PTY shell on the remote Host.
    pub async fn open_pty(&self, req: PtyOpenRequest) -> Result<PtyClientSession, CoreError> {
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::PtyShell).await?;
        write_framed_message(&mut send, &req).await?;
        let status: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed stream before PTY status".into()))?;
        if !status.ok {
            let err = status.error.unwrap_or_else(|| "PTY open rejected".into());
            if err.contains("权限") {
                return Err(CoreError::PermissionDenied(err));
            }
            return Err(CoreError::Tunnel(err));
        }
        Ok(PtyClientSession { send, recv })
    }

    /// Upload a local file to `remote_path` on the remote Host.
    ///
    /// Automatically uses the fastest available authenticated transport:
    /// 1. Direct Encrypted Bulk TCP (`0x0B`, AES-256-GCM + BLAKE3) when `DirectP2p` TCP is reachable
    /// 2. Zero-copy raw QUIC stream (`0x09`, BLAKE3) over NAT/Relay
    /// 3. Legacy chunk-framed SHA-256 (`0x07`) when connected to an older Host.
    pub async fn push_file(
        &self,
        local_path: &Path,
        remote_path: String,
        overwrite: bool,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<String, CoreError> {
        let meta = std::fs::metadata(local_path)?;
        if !meta.is_file() {
            return Err(CoreError::Tunnel(format!(
                "本地路径不是普通文件：{}",
                local_path.display()
            )));
        }
        let total = meta.len();

        if self.should_try_bulk_tcp() {
            if let Some(res) = self
                .try_push_file_bulk_tcp(
                    local_path,
                    &remote_path,
                    total,
                    overwrite,
                    &mut on_progress,
                )
                .await
            {
                return res;
            }
        }

        let file = std::fs::File::open(local_path)?;

        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::FilePushRaw)
            .await?;
        write_framed_message(
            &mut send,
            &FileRawPushRequest {
                remote_path: remote_path.clone(),
                size_bytes: total,
                overwrite,
                hash_alg: FileHashAlg::Blake3,
            },
        )
        .await?;

        let status_opt: Option<TunnelStatusResponse> =
            read_framed_message::<TunnelStatusResponse>(&mut recv, MAX_TUNNEL_FRAME_BYTES)
                .await
                .unwrap_or_default();
        let Some(status) = status_opt else {
            // Legacy Host rejected stream kind `0x09` by closing the stream immediately.
            debug!("remote host does not support FilePushRaw (0x09); falling back to legacy FilePush (0x07)");
            return self
                .push_file_legacy(local_path, remote_path, overwrite, on_progress)
                .await;
        };
        if !status.ok {
            let err = status.error.unwrap_or_else(|| "file push rejected".into());
            if err.contains("权限") {
                return Err(CoreError::PermissionDenied(err));
            }
            return Err(CoreError::Tunnel(err));
        }

        let digest = stream_file_to_quic_raw(
            file,
            total,
            FileHashAlg::Blake3,
            &mut send,
            &mut on_progress,
        )
        .await?;
        let _ = send.finish();

        let done: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| {
                CoreError::Tunnel("host closed stream before FilePushRaw completion ack".into())
            })?;
        if !done.ok {
            return Err(CoreError::Tunnel(
                done.error
                    .unwrap_or_else(|| "host failed finalizing pushed file".into()),
            ));
        }

        Ok(hex_lower(&digest))
    }

    async fn try_push_file_bulk_tcp(
        &self,
        local_path: &Path,
        remote_path: &str,
        total: u64,
        overwrite: bool,
        on_progress: &mut impl FnMut(u64, u64),
    ) -> Option<Result<String, CoreError>> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::BulkChannelNegotiate)
            .await
            .ok()?;
        write_framed_message(
            &mut send,
            &BulkChannelRequest {
                purpose: BulkChannelPurpose::FilePush {
                    remote_path: remote_path.to_string(),
                    size_bytes: total,
                    overwrite,
                    hash_alg: FileHashAlg::Blake3,
                },
            },
        )
        .await
        .ok()?;

        let offer = read_framed_message::<BulkChannelOffer>(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await
            .ok()??;
        if !offer.ok {
            let err = offer.error.unwrap_or_else(|| "file push rejected".into());
            if err.contains("权限") {
                return Some(Err(CoreError::PermissionDenied(err)));
            }
            return Some(Err(CoreError::Tunnel(err)));
        }

        let candidates = build_bulk_tcp_candidates(
            self.inner.conn.direct_remote_ip(),
            offer.port,
            &offer.candidate_addrs,
        );
        let Some(tcp_stream) =
            dial_bulk_tcp(&candidates, offer.session_token, Duration::from_millis(350)).await
        else {
            self.record_bulk_tcp_cooldown();
            let _ = send.finish();
            return None;
        };

        let file = match std::fs::File::open(local_path) {
            Ok(f) => f,
            Err(e) => return Some(Err(CoreError::Io(e))),
        };
        let (mut bw, _br) = match split_aead_tcp(
            tcp_stream,
            &offer.session_key,
            offer.nonce_c2s,
            offer.nonce_s2c,
            true,
        ) {
            Ok(pair) => pair,
            Err(e) => return Some(Err(e)),
        };

        let digest =
            match stream_file_to_bulk_tcp(file, total, FileHashAlg::Blake3, &mut bw, on_progress)
                .await
            {
                Ok(d) => d,
                Err(e) => return Some(Err(e)),
            };
        // While waiting for the TCP stream the host treats a control FIN as
        // cancellation. A small local upload can finish before the host even
        // accepts that stream. Keep the request open until the commit reply.
        let done: TunnelStatusResponse =
            match read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES).await {
                Ok(Some(d)) => d,
                Ok(None) => {
                    return Some(Err(CoreError::Tunnel(
                        "host closed stream before direct-tcp FilePush completion ack".into(),
                    )))
                }
                Err(e) => return Some(Err(e.into())),
            };
        let _ = send.finish();
        if !done.ok {
            return Some(Err(CoreError::Tunnel(
                done.error
                    .unwrap_or_else(|| "host failed finalizing pushed file".into()),
            )));
        }
        Some(Ok(hex_lower(&digest)))
    }

    /// Legacy chunk-framed SHA-256 file push (`0x07`) retained for backwards compatibility.
    pub async fn push_file_legacy(
        &self,
        local_path: &Path,
        remote_path: String,
        overwrite: bool,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<String, CoreError> {
        let mut file = tokio::fs::File::open(local_path).await?;
        let meta = file.metadata().await?;
        if !meta.is_file() {
            return Err(CoreError::Tunnel(format!(
                "本地路径不是普通文件：{}",
                local_path.display()
            )));
        }
        let total = meta.len();

        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::FilePush).await?;
        write_framed_message(
            &mut send,
            &FilePushRequest {
                remote_path,
                size_bytes: total,
                overwrite,
            },
        )
        .await?;

        let status: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed stream before FilePush ack".into()))?;
        if !status.ok {
            let err = status.error.unwrap_or_else(|| "file push rejected".into());
            if err.contains("权限") {
                return Err(CoreError::PermissionDenied(err));
            }
            return Err(CoreError::Tunnel(err));
        }

        let mut hasher = Sha256::new();
        let mut sent_bytes = 0u64;
        let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
        on_progress(0, total);
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            write_framed_message(&mut send, &FileStreamFrame::Chunk(buf[..n].to_vec())).await?;
            sent_bytes += n as u64;
            on_progress(sent_bytes, total);
        }

        let sha256_hex = hex_lower(&hasher.finalize());
        write_framed_message(
            &mut send,
            &FileStreamFrame::Finish {
                sha256_hex: sha256_hex.clone(),
            },
        )
        .await?;
        let _ = send.finish();

        let done: TunnelStatusResponse = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| {
                CoreError::Tunnel("host closed stream before FilePush completion ack".into())
            })?;
        if !done.ok {
            return Err(CoreError::Tunnel(
                done.error
                    .unwrap_or_else(|| "host failed finalizing pushed file".into()),
            ));
        }

        Ok(sha256_hex)
    }

    /// Pull a remote file after enforcing the local destination conflict policy.
    ///
    /// `overwrite == false` refuses to replace an existing local file; directories and
    /// read-only files are never replaced even when `overwrite == true`.
    pub async fn pull_file_checked(
        &self,
        remote_path: String,
        local_path: &Path,
        overwrite: bool,
        on_progress: impl FnMut(u64, u64),
    ) -> Result<String, CoreError> {
        if let Some(reason) = check_pull_destination(local_path, overwrite) {
            return Err(CoreError::Tunnel(reason));
        }
        self.pull_file(remote_path, local_path, on_progress).await
    }

    /// Download `remote_path` from the remote Host to `local_path`.
    ///
    /// Automatically uses the fastest available authenticated transport:
    /// 1. Direct Encrypted Bulk TCP (`0x0B`, AES-256-GCM + BLAKE3) when `DirectP2p` TCP is reachable
    /// 2. Zero-copy raw QUIC stream (`0x0A`, BLAKE3) over NAT/Relay
    /// 3. Legacy chunk-framed SHA-256 (`0x08`) on older Hosts.
    pub async fn pull_file(
        &self,
        remote_path: String,
        local_path: &Path,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<String, CoreError> {
        if let Some(reason) = check_pull_destination(local_path, true) {
            return Err(CoreError::Tunnel(reason));
        }
        if self.should_try_bulk_tcp() {
            if let Some(res) = self
                .try_pull_file_bulk_tcp(&remote_path, local_path, &mut on_progress)
                .await
            {
                return res;
            }
        }

        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::FilePullRaw)
            .await?;
        write_framed_message(
            &mut send,
            &FileRawPullRequest {
                remote_path: remote_path.clone(),
                preferred_hash: FileHashAlg::Blake3,
            },
        )
        .await?;
        let _ = send.finish();

        let hdr_opt: Option<FileRawPullHeader> =
            read_framed_message::<FileRawPullHeader>(&mut recv, MAX_TUNNEL_FRAME_BYTES)
                .await
                .unwrap_or_default();
        let Some(hdr) = hdr_opt else {
            debug!("remote host does not support FilePullRaw (0x0A); falling back to legacy FilePull (0x08)");
            return self
                .pull_file_legacy(remote_path, local_path, on_progress)
                .await;
        };
        if !hdr.ok {
            let err = hdr.error.unwrap_or_else(|| "file pull rejected".into());
            if err.contains("权限") {
                return Err(CoreError::PermissionDenied(err));
            }
            return Err(CoreError::Tunnel(err));
        }

        if let Some(parent) = local_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let part_path = temp_part_path(local_path);
        let file = std::fs::File::create(&part_path)?;

        let digest = match recv_file_from_quic_raw(
            &mut recv,
            file,
            hdr.size_bytes,
            hdr.hash_alg,
            &mut on_progress,
        )
        .await
        {
            Ok(d) => d,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(e);
            }
        };

        if local_path.exists() {
            let _ = tokio::fs::remove_file(local_path).await;
        }
        if let Err(e) = tokio::fs::rename(&part_path, local_path).await {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(e.into());
        }
        Ok(hex_lower(&digest))
    }

    async fn try_pull_file_bulk_tcp(
        &self,
        remote_path: &str,
        local_path: &Path,
        on_progress: &mut impl FnMut(u64, u64),
    ) -> Option<Result<String, CoreError>> {
        let (mut send, mut recv) = self
            .open_tagged_stream(TunnelStreamKind::BulkChannelNegotiate)
            .await
            .ok()?;
        write_framed_message(
            &mut send,
            &BulkChannelRequest {
                purpose: BulkChannelPurpose::FilePull {
                    remote_path: remote_path.to_string(),
                    preferred_hash: FileHashAlg::Blake3,
                },
            },
        )
        .await
        .ok()?;

        let offer = read_framed_message::<BulkChannelOffer>(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await
            .ok()??;
        if !offer.ok {
            let err = offer.error.unwrap_or_else(|| "file pull rejected".into());
            if err.contains("权限") {
                return Some(Err(CoreError::PermissionDenied(err)));
            }
            return Some(Err(CoreError::Tunnel(err)));
        }

        let candidates = build_bulk_tcp_candidates(
            self.inner.conn.direct_remote_ip(),
            offer.port,
            &offer.candidate_addrs,
        );
        let Some(tcp_stream) =
            dial_bulk_tcp(&candidates, offer.session_token, Duration::from_millis(350)).await
        else {
            self.record_bulk_tcp_cooldown();
            let _ = send.finish();
            return None;
        };

        if let Some(parent) = local_path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = tokio::fs::create_dir_all(parent).await {
                    return Some(Err(CoreError::Io(e)));
                }
            }
        }
        let part_path = temp_part_path(local_path);
        let file = match std::fs::File::create(&part_path) {
            Ok(f) => f,
            Err(e) => return Some(Err(CoreError::Io(e))),
        };
        let (_bw, mut br) = match split_aead_tcp(
            tcp_stream,
            &offer.session_key,
            offer.nonce_c2s,
            offer.nonce_s2c,
            true,
        ) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Some(Err(e));
            }
        };

        let digest = match recv_file_from_bulk_tcp(
            &mut br,
            file,
            offer.file_size,
            offer.hash_alg,
            on_progress,
        )
        .await
        {
            Ok(d) => d,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Some(Err(e));
            }
        };
        let _ = send.finish();

        if local_path.exists() {
            let _ = tokio::fs::remove_file(local_path).await;
        }
        if let Err(e) = tokio::fs::rename(&part_path, local_path).await {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Some(Err(CoreError::Io(e)));
        }
        Some(Ok(hex_lower(&digest)))
    }

    /// Legacy chunk-framed SHA-256 file pull (`0x08`) retained for backwards compatibility.
    pub async fn pull_file_legacy(
        &self,
        remote_path: String,
        local_path: &Path,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<String, CoreError> {
        if let Some(reason) = check_pull_destination(local_path, true) {
            return Err(CoreError::Tunnel(reason));
        }
        let (mut send, mut recv) = self.open_tagged_stream(TunnelStreamKind::FilePull).await?;
        write_framed_message(&mut send, &FilePullRequest { remote_path }).await?;
        let _ = send.finish();

        let hdr: FilePullHeader = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
            .await?
            .ok_or_else(|| CoreError::Tunnel("host closed stream before FilePullHeader".into()))?;
        if !hdr.ok {
            let err = hdr.error.unwrap_or_else(|| "file pull rejected".into());
            if err.contains("权限") {
                return Err(CoreError::PermissionDenied(err));
            }
            return Err(CoreError::Tunnel(err));
        }

        if let Some(parent) = local_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let part_path = temp_part_path(local_path);
        let mut part_guard = PartFileGuard::new(part_path.clone());
        let mut file = tokio::fs::File::create(&part_path).await?;
        let mut hasher = Sha256::new();
        let mut received = 0u64;
        on_progress(0, hdr.size_bytes);

        let expected_sha = loop {
            match read_framed_message::<FileStreamFrame>(&mut recv, MAX_TUNNEL_FRAME_BYTES).await? {
                Some(FileStreamFrame::Chunk(data)) => {
                    file.write_all(&data).await?;
                    hasher.update(&data);
                    received += data.len() as u64;
                    on_progress(received, hdr.size_bytes);
                }
                Some(FileStreamFrame::Finish { sha256_hex }) => {
                    file.flush().await?;
                    drop(file);
                    break sha256_hex;
                }
                Some(FileStreamFrame::Abort { error }) => {
                    drop(file);
                    return Err(CoreError::Tunnel(error));
                }
                None => {
                    drop(file);
                    return Err(CoreError::Tunnel(
                        "file pull stream closed before Finish checksum".into(),
                    ));
                }
            }
        };

        let actual_sha = hex_lower(&hasher.finalize());
        if !actual_sha.eq_ignore_ascii_case(expected_sha.trim()) {
            return Err(CoreError::Tunnel(format!(
                "SHA-256 校验不一致：期望 {expected_sha}，实际 {actual_sha}"
            )));
        }

        if local_path.exists() {
            let _ = tokio::fs::remove_file(local_path).await;
        }
        if let Err(e) = tokio::fs::rename(&part_path, local_path).await {
            return Err(e.into());
        }
        part_guard.disarm();
        Ok(actual_sha)
    }
}

// ============================================================================
// Helpers
// ============================================================================

/// Returns a human-readable conflict reason when a pull target must not be replaced.
fn check_pull_destination(local_path: &Path, overwrite: bool) -> Option<String> {
    if local_path.is_dir() {
        return Some(format!(
            "本地目标路径是目录，拒绝覆盖：{}",
            local_path.display()
        ));
    }
    if let Ok(meta) = std::fs::metadata(local_path) {
        if meta.is_file() && meta.permissions().readonly() {
            return Some(format!(
                "本地目标文件为只读，拒绝覆盖：{}",
                local_path.display()
            ));
        }
        if !overwrite {
            return Some(format!(
                "本地目标文件已存在且未允许覆盖：{}",
                local_path.display()
            ));
        }
    }
    None
}

async fn pipe_tcp_and_quic(
    tcp: TcpStream,
    mut send: SendStream,
    mut recv: RecvStream,
    tx_bytes: Arc<AtomicU64>,
    rx_bytes: Arc<AtomicU64>,
) {
    let (mut tcp_read, mut tcp_write) = tcp.into_split();

    let t2q = async {
        let mut buf = vec![0u8; TCP_FORWARD_BUF_BYTES];
        loop {
            match tcp_read.read(&mut buf).await {
                Ok(0) => {
                    let _ = send.finish();
                    break;
                }
                Ok(n) => {
                    if send.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => {
                    let _ = send.finish();
                    break;
                }
            }
        }
    };

    let q2t = async {
        let mut buf = vec![0u8; TCP_FORWARD_BUF_BYTES];
        loop {
            match recv.read(&mut buf).await {
                Ok(Some(n)) if n > 0 => {
                    if tcp_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    rx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    let _ = tcp_write.shutdown().await;
                    break;
                }
            }
        }
    };

    tokio::join!(t2q, q2t);
}

pub fn host_home_dir() -> String {
    for key in ["HOME", "USERPROFILE"] {
        if let Ok(val) = std::env::var(key) {
            if !val.trim().is_empty() {
                return val;
            }
        }
    }
    ".".to_string()
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return PathBuf::from(host_home_dir());
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return PathBuf::from(host_home_dir()).join(rest);
    }
    PathBuf::from(path)
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    false
}

#[cfg(not(target_os = "windows"))]
fn default_unix_shell() -> String {
    if let Ok(sh) = std::env::var("SHELL") {
        if !sh.trim().is_empty() {
            return sh;
        }
    }
    #[cfg(target_os = "macos")]
    {
        "/bin/zsh".to_string()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "/bin/sh".to_string()
    }
}

#[cfg(target_os = "macos")]
fn enriched_macos_path() -> &'static str {
    static CACHED_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHED_PATH.get_or_init(|| {
        let base = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
        let home = host_home_dir();
        let extras = [
            format!("{home}/.cargo/bin"),
            "/opt/homebrew/bin".to_string(),
            "/opt/homebrew/sbin".to_string(),
            "/usr/local/bin".to_string(),
        ];
        let mut parts: Vec<String> = base.split(':').map(String::from).collect();
        for extra in extras {
            if !parts.iter().any(|p| p == &extra) {
                parts.insert(0, extra);
            }
        }
        parts.join(":")
    })
}

fn temp_part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(format!(".aether.{}.part", std::process::id()));
    PathBuf::from(os)
}

/// Removes an in-progress `.part` file on every early return, I/O error, or peer disconnect.
///
/// Declare this before the open file handle so Rust drops the handle first (required on Windows
/// where an open file cannot be removed) and then removes the temporary file.
struct PartFileGuard {
    path: PathBuf,
    armed: bool,
}

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Returns true if a PTY output chunk contains an ANSI DSR cursor-position query (`ESC [ 6 n`).
/// Windows ConPTY / PowerShell PSReadLine blocks until the client replies `ESC [ <row> ; <col> R`.
pub fn contains_dsr_cursor_query(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|w| w == b"\x1b[6n")
}

/// Strip ANSI CSI / OSC escape sequences for clean plain-text rendering inside egui terminal panes.
pub fn strip_ansi_escapes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B {
            i += 1;
            if i < bytes.len() && bytes[i] == b'[' {
                // CSI sequence: ESC [ ... final byte 0x40..=0x7E
                i += 1;
                while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                continue;
            } else if i < bytes.len() && bytes[i] == b']' {
                // OSC sequence: ESC ] ... BEL (0x07) or ST (ESC \)
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                continue;
            } else if i < bytes.len() {
                i += 1;
                continue;
            }
        }
        if bytes[i] == b'\r' {
            i += 1;
            continue;
        }
        let ch_start = i;
        if let Some(ch) = input[ch_start..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_transport::iroh_backend::AetherEndpoint;
    use aether_transport::session::TransportConfig;
    use aether_transport::SecretKey;

    async fn setup_tunnel_pair(
        caps: TunnelCapabilities,
    ) -> (
        AetherEndpoint,
        AetherEndpoint,
        TunnelClient,
        Arc<RwLock<TunnelCapabilities>>,
    ) {
        let client_key = SecretKey::generate();
        let client_id = client_key.public();

        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.to_string());

        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();

        let caps_lock = Arc::new(RwLock::new(caps));
        let mut acl = PeerAcl::default();
        acl.insert(
            &client_id.to_string().to_ascii_lowercase(),
            PeerPermissions::default(),
            None,
        );
        let ctx = TunnelHostContext::new("test-host", Arc::clone(&caps_lock), None)
            .with_peer_acl(Arc::new(RwLock::new(acl)));

        let host_ep_bg = host_ep.clone();
        tokio::spawn(async move {
            while let Ok(conn) = host_ep_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    let ctx_c = ctx.clone();
                    tokio::spawn(async move { serve_tunnel_connection(conn, ctx_c).await });
                }
            }
        });

        let client_conn = client_ep
            .connect_tunnel(host_ep.endpoint_addr())
            .await
            .unwrap();
        let client = TunnelClient::new(client_conn);
        (host_ep, client_ep, client, caps_lock)
    }

    #[tokio::test]
    async fn tunnel_info_exec_ports_pty_files_and_policy_end_to_end() {
        let (host_ep, client_ep, client, caps_lock) =
            setup_tunnel_pair(TunnelCapabilities::default()).await;

        // 1. Info query
        let info = client.info().await.unwrap();
        assert_eq!(info.device_name, "test-host");
        assert_eq!(info.os, current_os());
        assert!(info.capabilities.allow_port_forward);
        assert!(info.capabilities.allow_remote_terminal);
        assert!(info.capabilities.allow_file_transfer);

        // 2. Streaming Exec (stdout + exit code)
        let out = client
            .exec_capture(ExecRequest {
                command: "echo aether_tunnel_ok".into(),
                args: vec![],
                cwd: None,
            })
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0);
        assert!(String::from_utf8_lossy(&out.stdout).contains("aether_tunnel_ok"));

        // Non-zero exit code propagation
        let fail_out = client
            .exec_capture(ExecRequest {
                command: "exit 7".into(),
                args: vec![],
                cwd: None,
            })
            .await
            .unwrap();
        assert_eq!(fail_out.exit_code, 7);

        // 3. Local TCP Port Forward (client local port -> host echo server)
        let host_echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host_echo_port = host_echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = host_echo.accept().await {
                let mut buf = [0u8; 64];
                if let Ok(n) = s.read(&mut buf).await {
                    let _ = s.write_all(&buf[..n]).await;
                }
            }
        });

        let local_fwd = client
            .start_local_forward(
                "127.0.0.1:0".parse().unwrap(),
                "127.0.0.1".into(),
                host_echo_port,
            )
            .await
            .unwrap();
        let mut s = TcpStream::connect(local_fwd.bound_addr).await.unwrap();
        s.write_all(b"ping-local-fwd").await.unwrap();
        s.shutdown().await.unwrap();
        let mut reply = Vec::new();
        s.read_to_end(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ping-local-fwd");
        local_fwd.stop();

        // 4. Reverse TCP Port Forward (host bound port -> client local echo server)
        let client_echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client_echo_addr = client_echo.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = client_echo.accept().await {
                let mut buf = [0u8; 64];
                if let Ok(n) = s.read(&mut buf).await {
                    let _ = s.write_all(&buf[..n]).await;
                }
            }
        });

        let rev_fwd = client
            .start_reverse_forward(0, client_echo_addr)
            .await
            .unwrap();
        assert!(rev_fwd.bound_remote_port > 0);
        let mut rs = TcpStream::connect(("127.0.0.1", rev_fwd.bound_remote_port))
            .await
            .unwrap();
        rs.write_all(b"ping-reverse-fwd").await.unwrap();
        rs.shutdown().await.unwrap();
        let mut rreply = Vec::new();
        rs.read_to_end(&mut rreply).await.unwrap();
        assert_eq!(&rreply, b"ping-reverse-fwd");
        rev_fwd.stop();

        // 5. Bidirectional verified file transfer: raw zero-copy BLAKE3 (0x09/0x0A) + 0-byte file + legacy SHA-256 (0x07/0x08)
        let tmp_dir =
            std::env::temp_dir().join(format!("aether-tunnel-file-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let src_file = tmp_dir.join("src.bin");
        let pushed_file = tmp_dir.join("pushed.bin");
        let pulled_file = tmp_dir.join("pulled.bin");
        let empty_src = tmp_dir.join("empty.bin");
        let empty_pushed = tmp_dir.join("empty_pushed.bin");
        let legacy_pushed = tmp_dir.join("legacy_pushed.bin");
        let legacy_pulled = tmp_dir.join("legacy_pulled.bin");
        let sample_bytes: Vec<u8> = (0..(1_200 * 1024))
            .map(|i| ((i * 31) % 251) as u8)
            .collect();
        std::fs::write(&src_file, &sample_bytes).unwrap();
        std::fs::write(&empty_src, b"").unwrap();

        let push_hash = client
            .push_file(
                &src_file,
                pushed_file.to_string_lossy().to_string(),
                true,
                |_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&pushed_file).unwrap(), sample_bytes);

        let pull_hash = client
            .pull_file(
                pushed_file.to_string_lossy().to_string(),
                &pulled_file,
                |_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(push_hash, pull_hash);
        assert_eq!(std::fs::read(&pulled_file).unwrap(), sample_bytes);

        // 0-byte empty file raw push
        let empty_hash = client
            .push_file(
                &empty_src,
                empty_pushed.to_string_lossy().to_string(),
                true,
                |_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(empty_hash, blake3::hash(b"").to_hex().as_str());
        assert_eq!(std::fs::read(&empty_pushed).unwrap(), b"");

        // Legacy 0x07/0x08 SHA-256 compatibility check
        let leg_push_sha = client
            .push_file_legacy(
                &src_file,
                legacy_pushed.to_string_lossy().to_string(),
                true,
                |_, _| {},
            )
            .await
            .unwrap();
        let leg_pull_sha = client
            .pull_file_legacy(
                legacy_pushed.to_string_lossy().to_string(),
                &legacy_pulled,
                |_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(leg_push_sha, leg_pull_sha);
        assert_eq!(std::fs::read(&legacy_pulled).unwrap(), sample_bytes);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // 6. Interactive Native PTY Shell (send command, resize, verify output, exit cleanly)
        let mut pty = client
            .open_pty(PtyOpenRequest {
                cols: 100,
                rows: 30,
                shell: None,
                cwd: None,
            })
            .await
            .unwrap();
        pty.resize(120, 36).await.unwrap();
        let mut cmd_sent = false;
        let mut pty_collected = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            let wait = if cmd_sent {
                Duration::from_secs(4)
            } else {
                Duration::from_millis(800)
            };
            match tokio::time::timeout(wait, pty.recv()).await {
                Ok(Ok(Some(PtyServerMessage::Output(bytes)))) => {
                    if contains_dsr_cursor_query(&bytes) {
                        let _ = pty.send_input(b"\x1b[1;1R".to_vec()).await;
                    }
                    pty_collected.push_str(&String::from_utf8_lossy(&bytes));
                    if !cmd_sent {
                        cmd_sent = true;
                        pty.send_input(b"echo AETHER_PTY_MARKER\r\nexit\r\n".to_vec())
                            .await
                            .unwrap();
                    }
                    if strip_ansi_escapes(&pty_collected).contains("AETHER_PTY_MARKER") {
                        break;
                    }
                }
                Err(_) if !cmd_sent => {
                    cmd_sent = true;
                    pty.send_input(b"echo AETHER_PTY_MARKER\r\nexit\r\n".to_vec())
                        .await
                        .unwrap();
                }
                Ok(Ok(Some(PtyServerMessage::Exit { .. }))) | Ok(Ok(None)) => break,
                _ => break,
            }
        }
        let _ = pty.close().await;
        assert!(
            strip_ansi_escapes(&pty_collected).contains("AETHER_PTY_MARKER"),
            "expected marker in PTY output, got: {pty_collected}"
        );

        // 7. Dynamic Host policy enforcement (disable terminal & file transfer live)
        {
            let mut g = caps_lock.write().unwrap();
            g.allow_remote_terminal = false;
            g.allow_file_transfer = false;
            g.allow_port_forward = false;
        }
        let denied_exec = client
            .exec_capture(ExecRequest {
                command: "echo should_fail".into(),
                args: vec![],
                cwd: None,
            })
            .await;
        assert!(matches!(denied_exec, Err(CoreError::PermissionDenied(_))));

        let denied_rev = client.start_reverse_forward(0, client_echo_addr).await;
        assert!(matches!(denied_rev, Err(CoreError::PermissionDenied(_))));

        client.close();
        host_ep.close().await;
        client_ep.close().await;
    }

    #[tokio::test]
    async fn tunnel_direct_upgrade_0x0c_promotes_live_client_and_executes_commands() {
        let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        host_ep.set_allowed_peer_ids(vec![client_ep.endpoint_id().to_string()]);

        let host_addr = host_ep.endpoint_addr();
        let mut acl = PeerAcl::default();
        acl.insert(
            &client_ep.endpoint_id().to_string().to_ascii_lowercase(),
            PeerPermissions::default(),
            None,
        );
        let ctx = TunnelHostContext::new(
            "DirectUpgradeHost",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl)));
        let host_ep_bg = host_ep.clone();
        let host_task = tokio::spawn(async move {
            let conn = host_ep_bg.accept_once().await.unwrap();
            serve_tunnel_connection(conn, ctx).await;
        });

        let client_conn = client_ep.connect_tunnel(host_addr).await.unwrap();
        let client = TunnelClient::new(client_conn.clone());

        // Trigger explicit 0x0C DirectUpgrade over the live tunnel and verify promotion.
        let direct_addr = client
            .try_upgrade_direct()
            .await
            .expect("0x0C direct upgrade");
        assert!(direct_addr.ip().is_loopback());
        assert!(client_conn.has_direct_link());
        assert_eq!(client.link_metrics().path_mode, PathMode::DirectP2p);

        // Info + exec now execute over the upgraded direct Ed25519-RPK noq QUIC link!
        let info = client.info().await.unwrap();
        assert_eq!(info.device_name, "DirectUpgradeHost");
        let exec = client
            .exec_capture(ExecRequest {
                command: "echo DIRECT_UPGRADE_OK".into(),
                args: vec![],
                cwd: None,
            })
            .await
            .unwrap();
        assert_eq!(exec.exit_code, 0);
        assert!(String::from_utf8_lossy(&exec.stdout).contains("DIRECT_UPGRADE_OK"));

        client.close();
        let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
        client_ep.close().await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn tunnel_p1_p2_p3_fs_ping_socks5_and_audit_end_to_end() {
        let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_endpoint_id = client_ep.endpoint_id().to_string();
        host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

        let audit_dir = std::env::temp_dir().join(format!(
            "aether-tunnel-audit-{}-{}",
            std::process::id(),
            crate::app_config::now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&audit_dir);
        let _ = std::fs::create_dir_all(&audit_dir);
        let audit_path = audit_dir.join("audit.jsonl");
        let mut acl = PeerAcl::default();
        acl.insert(
            &client_endpoint_id.to_ascii_lowercase(),
            PeerPermissions {
                audit_read: true,
                ..Default::default()
            },
            None,
        );
        let ctx = TunnelHostContext::new(
            "PowerHost",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_audit_logger(AuditLogger::new(audit_path.clone()))
        .with_peer_acl(Arc::new(RwLock::new(acl)));

        let host_addr = host_ep.endpoint_addr();
        let host_ep_bg = host_ep.clone();
        let host_task = tokio::spawn(async move {
            let conn = host_ep_bg.accept_once().await.unwrap();
            serve_tunnel_connection(conn, ctx).await;
        });

        let client_conn = client_ep.connect_tunnel(host_addr).await.unwrap();
        let client = TunnelClient::new(client_conn);

        // 1. Ping & online RTT sensing
        let (pong, rtt_ms) = client.ping().await.unwrap();
        assert_eq!(pong.device_name, "PowerHost");
        assert!(!pong.privacy_active);
        assert!(rtt_ms >= 0.0);

        // 2. Remote filesystem ops: mkdir -> list -> rename -> remove
        let tmp_root = std::env::temp_dir().join(format!("aether-fs-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_root);
        let sub_a = tmp_root.join("alpha");
        let sub_b = tmp_root.join("beta");
        client
            .fs_mkdir(sub_a.to_string_lossy().to_string())
            .await
            .unwrap();
        let listing = client
            .fs_list(tmp_root.to_string_lossy().to_string())
            .await
            .unwrap();
        assert!(listing
            .entries
            .iter()
            .any(|e| e.name == "alpha" && e.is_dir));
        client
            .fs_rename(
                sub_a.to_string_lossy().to_string(),
                sub_b.to_string_lossy().to_string(),
            )
            .await
            .unwrap();
        let listing2 = client
            .fs_list(tmp_root.to_string_lossy().to_string())
            .await
            .unwrap();
        assert!(listing2
            .entries
            .iter()
            .any(|e| e.name == "beta" && e.is_dir));
        client
            .fs_remove(tmp_root.to_string_lossy().to_string(), true)
            .await
            .unwrap();
        assert!(!tmp_root.exists());

        // 3. RFC 1928 SOCKS5 dynamic proxy end-to-end TCP echo
        let echo_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo_srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = echo_srv.accept().await {
                let mut buf = [0u8; 64];
                if let Ok(n) = s.read(&mut buf).await {
                    let _ = s.write_all(&buf[..n]).await;
                }
            }
        });
        let socks =
            crate::socks5::start_socks5_proxy(client.clone(), "127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
        let mut sc = TcpStream::connect(socks.bound_addr).await.unwrap();
        sc.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut greet_reply = [0u8; 2];
        sc.read_exact(&mut greet_reply).await.unwrap();
        assert_eq!(greet_reply, [0x05, 0x00]);
        let mut req = vec![0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1];
        req.extend_from_slice(&echo_port.to_be_bytes());
        sc.write_all(&req).await.unwrap();
        let mut conn_reply = [0u8; 10];
        sc.read_exact(&mut conn_reply).await.unwrap();
        assert_eq!(conn_reply[1], 0x00);
        sc.write_all(b"hello-socks5").await.unwrap();
        sc.shutdown().await.unwrap();
        let mut echoed = Vec::new();
        sc.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"hello-socks5");
        socks.stop();

        // 4. Power action denied by default + structured audit log query
        let denied = client.power_action(RemotePowerAction::LockScreen).await;
        assert!(matches!(denied, Err(CoreError::PermissionDenied(_))));
        let audit_entries = client.query_audit(20).await.unwrap();
        assert!(audit_entries
            .iter()
            .any(|e| e.action == "power_action" && !e.allowed));
        assert!(audit_entries
            .iter()
            .any(|e| e.action == "fs_mkdir" && e.allowed));

        client.close();
        let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
        let _ = std::fs::remove_dir_all(&audit_dir);
        client_ep.close().await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn audit_query_without_audit_read_permission_is_rejected_and_logged() {
        let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_endpoint_id = client_ep.endpoint_id().to_string();
        host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

        let audit_dir = std::env::temp_dir().join(format!(
            "aether-tunnel-audit-denied-{}-{}",
            std::process::id(),
            crate::app_config::now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&audit_dir);
        let _ = std::fs::create_dir_all(&audit_dir);
        let audit_path = audit_dir.join("audit.jsonl");
        let mut acl = PeerAcl::default();
        acl.insert(
            &client_endpoint_id.to_ascii_lowercase(),
            PeerPermissions {
                audit_read: false,
                ..Default::default()
            },
            None,
        );
        let ctx = TunnelHostContext::new(
            "PowerHost",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_audit_logger(AuditLogger::new(audit_path.clone()))
        .with_peer_acl(Arc::new(RwLock::new(acl)));

        let host_addr = host_ep.endpoint_addr();
        let host_ep_bg = host_ep.clone();
        let host_task = tokio::spawn(async move {
            let conn = host_ep_bg.accept_once().await.unwrap();
            serve_tunnel_connection(conn, ctx).await;
        });

        let client_conn = client_ep.connect_tunnel(host_addr).await.unwrap();
        let client = TunnelClient::new(client_conn);
        let denied_entries = client.query_audit(20).await.unwrap();
        assert!(
            denied_entries.is_empty(),
            "audit query without audit_read must not disclose entries"
        );
        client.close();
        let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
        let persisted = crate::audit::read_recent_audit_entries(&audit_path, 20);
        assert!(persisted
            .iter()
            .any(|e| e.action == "audit_query" && !e.allowed));
        let _ = std::fs::remove_dir_all(&audit_dir);
        client_ep.close().await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn legacy_peer_unknown_stream_kind_closes_only_substream_preserving_0x17_0x18() {
        let (host_ep, client_ep, client, _caps) =
            setup_tunnel_pair(TunnelCapabilities::default()).await;

        // A legacy v1 peer does not recognise newer stream kinds (0x1B..0x1F). Opening an
        // unrecognised tag exercises the same forward-compat branch: the Host must close only
        // that single substream and keep the shared ALPN_AETHER_TUNNEL_V1 session alive.
        let (mut probe_send, mut probe_recv) = client.inner.conn.open_raw_bi().await.unwrap();
        probe_send.write_all(&[0x20]).await.unwrap();
        let _ = probe_send.finish();
        let mut buf = [0u8; 1];
        let read = tokio::time::timeout(Duration::from_secs(3), probe_recv.read(&mut buf))
            .await
            .expect("unknown-tag stream must close promptly");
        assert!(
            !matches!(read, Ok(Some(_))),
            "unknown stream kind should end cleanly with EOF, got {read:?}"
        );

        // 0x17 AgentCatalog and 0x18 AgentRpc remain fully operational on the same connection.
        let catalog = client
            .query_agent_catalog(AgentCatalogRequest { skill_filter: None })
            .await
            .expect("0x17 AgentCatalog still works after unknown-tag substream");
        assert!(!catalog.ok || !catalog.hub_enabled);

        let (mut rpc_send, mut rpc_recv) = client
            .open_tagged_stream(TunnelStreamKind::AgentRpc)
            .await
            .unwrap();
        write_framed_message(
            &mut rpc_send,
            &AgentRpcRequest {
                agent_id: "missing".to_string(),
                jsonrpc_body: "{}".to_string(),
                caller_agent: None,
                trace_id: None,
                hop_count: 0,
            },
        )
        .await
        .unwrap();
        let _ = rpc_send.finish();
        let rpc_resp: AgentRpcResponse = read_framed_message(&mut rpc_recv, MAX_TUNNEL_FRAME_BYTES)
            .await
            .unwrap()
            .expect("0x18 AgentRpc still returns a framed response");
        assert!(!rpc_resp.ok);

        let info = client.info().await.expect("0x01 Info still works");
        assert_eq!(info.device_name, "test-host");

        client.close();
        client_ep.close().await;
        host_ep.close().await;
    }

    #[test]
    fn ansi_stripping_cleans_csi_and_osc_sequences() {
        let raw = "\x1b]0;Window Title\x07\x1b[32muser@mac\x1b[0m:~$ hello\r\n";
        assert_eq!(strip_ansi_escapes(raw), "user@mac:~$ hello\n");
    }

    #[tokio::test]
    async fn hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation() {
        use crate::agent_hub::AgentHubService;
        use crate::app_config::{DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
        use aether_protocol::approval::{
            AgentRpcRequestV2, ApprovalStatusQuery, CallerKind, AGENT_RPC_V2_VERSION,
        };

        let host_key = SecretKey::generate();
        let host_id = host_key.public().to_string();
        let owner_key = SecretKey::generate();
        let owner_id = owner_key.public().to_string();
        let other_key = SecretKey::generate();
        let other_id = other_key.public().to_string();

        let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(host_key))
            .await
            .unwrap();
        host_ep.set_allowed_peer_ids(vec![owner_id.clone(), other_id.clone()]);
        let owner_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(owner_key))
            .await
            .unwrap();
        let other_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(other_key))
            .await
            .unwrap();

        let tmp = std::env::temp_dir().join(format!(
            "aether-tunnel-hitl-f1-f3-{}-{}",
            std::process::id(),
            crate::app_config::now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let audit_path = tmp.join("audit.jsonl");

        let mut host_cfg = DeskAppConfig {
            device_name: "HitlHost".into(),
            ..Default::default()
        };
        host_cfg.agent_hub.enabled = true;
        host_cfg.agent_hub.expose_to_peers = true;
        host_cfg.agent_hub.agents.push(LocalAgentConfig {
            id: "echo".into(),
            name: "Echo".into(),
            description: "Echo".into(),
            adapter: LocalAgentAdapter::CustomCli,
            skills: vec!["echo".into()],
            expose_to_peers: true,
            auto_approve: false,
            enabled: true,
            ..Default::default()
        });

        let audit_logger = AuditLogger::new(audit_path.clone());
        let host_hub = AgentHubService::new(
            host_id.clone(),
            &host_cfg,
            None,
            tmp.join("artifacts"),
            Some(audit_logger.clone()),
        );
        let mut acl = PeerAcl::default();
        // F2 fail-closed default: explicitly grant the two remote peers the approve tier so this
        // test can exercise the HITL challenge/ownership flow rather than the default read-only.
        for pid in [&owner_id, &other_id] {
            host_hub.grant_access(
                pid,
                crate::agent_hub::access::AccessTier::Approve,
                &["echo"],
            );
        }
        for pid in [&owner_id, &other_id] {
            acl.insert(
                &pid.to_ascii_lowercase(),
                PeerPermissions {
                    agent_hub: true,
                    ..Default::default()
                },
                None,
            );
        }
        let ctx = TunnelHostContext::new(
            "HitlHost",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_audit_logger(audit_logger)
        .with_peer_acl(Arc::new(RwLock::new(acl)))
        .with_agent_hub(Arc::clone(&host_hub));

        let host_addr = host_ep.endpoint_addr();
        let host_ep_bg = host_ep.clone();
        let host_task = tokio::spawn(async move {
            while let Ok(conn) = host_ep_bg.accept_authorized().await {
                let ctx_c = ctx.clone();
                tokio::spawn(async move { serve_tunnel_connection(conn, ctx_c).await });
            }
        });

        let owner = TunnelClient::new(owner_ep.connect_tunnel(host_addr.clone()).await.unwrap());
        let other = TunnelClient::new(other_ep.connect_tunnel(host_addr).await.unwrap());

        let send_body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "t2-1",
            "method": "message/send",
            "params": { "message": { "role": "user", "parts": [{ "kind": "text", "text": "hi" }] } }
        })
        .to_string();

        // F3 & F7: v1 0x18 returns ok=false with -32011; v1 0x19 emits Error frame with -32011 (not empty End).
        let v1_resp = owner
            .call_agent_rpc(AgentRpcRequest {
                agent_id: "echo".into(),
                jsonrpc_body: send_body.clone(),
                caller_agent: None,
                trace_id: Some("trace-v1".into()),
                hop_count: 0,
            })
            .await
            .expect("v1 rpc framed response");
        assert!(
            !v1_resp.ok,
            "v1 error must not be wrapped as ok=true: {v1_resp:?}"
        );
        let v1_json: serde_json::Value = serde_json::from_str(&v1_resp.jsonrpc_body).unwrap();
        assert_eq!(
            v1_json["error"]["code"].as_i64(),
            Some(HitlErrorCode::ApprovalBypassRejected.code())
        );

        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        owner
            .call_agent_rpc_stream(
                AgentRpcRequest {
                    agent_id: "echo".into(),
                    jsonrpc_body: send_body.clone(),
                    caller_agent: None,
                    trace_id: Some("trace-v1-stream".into()),
                    hop_count: 0,
                },
                ev_tx,
            )
            .await
            .expect("v1 stream completes");
        let first_frame = ev_rx.recv().await.expect("must emit error frame");
        match first_frame {
            AgentStreamFrame::Error { message } => {
                let err_val: serde_json::Value = serde_json::from_str(&message).unwrap();
                assert_eq!(
                    err_val["error"]["code"].as_i64(),
                    Some(HitlErrorCode::ApprovalBypassRejected.code())
                );
            }
            other => panic!("expected AgentStreamFrame::Error with -32011, got {other:?}"),
        }

        // Owner creates a T2 challenge via 0x1B.
        let v2_resp = owner
            .call_agent_rpc_v2(AgentRpcRequestV2 {
                protocol_version: AGENT_RPC_V2_VERSION,
                request_id: "req-owner-1".into(),
                agent_id: "echo".into(),
                jsonrpc_body: send_body,
                caller_peer: owner_id.clone(),
                caller_agent: Some("owner-agent".into()),
                caller_kind: CallerKind::RemotePeer,
                trace_id: "trace-owner-1".into(),
                hop_count: 0,
                approval_ticket: None,
                peer_supports_v2: true,
            })
            .await
            .expect("v2 challenge");
        assert_eq!(
            v2_resp.error_code,
            Some(HitlErrorCode::ApprovalRequired.code())
        );
        let challenge = v2_resp.challenge.expect("challenge");

        // F2: Other peer cannot Deny or Cancel owner's challenge via 0x1C.
        for mode in [ApprovalMode::Deny, ApprovalMode::Cancel] {
            let denied = other
                .send_approval_decision(ApprovalDecisionPayload {
                    challenge_id: challenge.challenge_id.clone(),
                    request_id: challenge.request_id.clone(),
                    mode,
                    channel: ConfirmationChannel::VoiceHintOnly,
                    approver_id: other_id.clone(),
                    decided_at_unix_ms: 1,
                    reason: None,
                })
                .await
                .expect("0x1C response");
            assert_eq!(
                denied.error_code,
                Some(HitlErrorCode::ApprovalBypassRejected.code())
            );
            assert!(denied.ticket.is_none());
        }
        // T1 minor: explicit remote 0x1C Deny/Cancel allowlist rejects ApproveOnce/Timeout/Expire
        // even when submitted by the challenge owner.
        for mode in [
            ApprovalMode::ApproveOnce,
            ApprovalMode::Timeout,
            ApprovalMode::Expire,
        ] {
            let disallowed = owner
                .send_approval_decision(ApprovalDecisionPayload {
                    challenge_id: challenge.challenge_id.clone(),
                    request_id: challenge.request_id.clone(),
                    mode,
                    channel: ConfirmationChannel::VoiceHintOnly,
                    approver_id: owner_id.clone(),
                    decided_at_unix_ms: 1,
                    reason: None,
                })
                .await
                .expect("0x1C disallowed mode response");
            assert_eq!(
                disallowed.error_code,
                Some(HitlErrorCode::ApprovalBypassRejected.code()),
                "remote 0x1C mode {mode:?} must be rejected by explicit allowlist"
            );
            assert!(disallowed.ticket.is_none());
        }
        assert_eq!(host_hub.approval_gate().pending_count(), 1);

        // Local host approves the challenge.
        let local_approved = host_hub.on_approval_decision(ApprovalDecisionPayload {
            challenge_id: challenge.challenge_id.clone(),
            request_id: challenge.request_id.clone(),
            mode: ApprovalMode::ApproveOnce,
            channel: ConfirmationChannel::PhysicalConfirm,
            approver_id: "host-user".into(),
            decided_at_unix_ms: 2,
            reason: None,
        });
        assert_eq!(local_approved.state, ApprovalState::Approved);
        assert!(local_approved.ticket.is_some());

        // F1: Other peer cannot query 0x1D or steal the signed ticket.
        let non_owner_status = other
            .query_approval_status(ApprovalStatusQuery {
                challenge_id: challenge.challenge_id.clone(),
                request_id: challenge.request_id.clone(),
            })
            .await
            .expect("0x1D response");
        assert_eq!(
            non_owner_status.error_code,
            Some(HitlErrorCode::ApprovalBypassRejected.code())
        );
        assert!(
            non_owner_status.ticket.is_none(),
            "0x1D must never leak signed ticket to non-owner peer"
        );

        // F1 / OKR6: the owner peer sees `Approved` over 0x1D but the signed ticket never
        // crosses the wire, even for the challenge owner.
        let owner_status = owner
            .query_approval_status(ApprovalStatusQuery {
                challenge_id: challenge.challenge_id.clone(),
                request_id: challenge.request_id.clone(),
            })
            .await
            .expect("owner 0x1D response");
        assert_eq!(owner_status.state, ApprovalState::Approved);
        assert!(
            owner_status.ticket.is_none(),
            "0x1D must never hand the signed ticket to a remote owner"
        );
        assert_eq!(owner_status.error_code, None);
        let local_ticket = host_hub
            .on_approval_status(ApprovalStatusQuery {
                challenge_id: challenge.challenge_id.clone(),
                request_id: challenge.request_id.clone(),
            })
            .ticket
            .expect("only the local host retrieves the ticket");
        assert_eq!(local_ticket.caller_peer, owner_id);
        assert_eq!(host_hub.approval_gate().issued_ticket_count(), 1);

        // Remote approval injection in-process (approve tier owner): -32011, no ticket, challenge
        // state untouched and no second ticket minted.
        let injected = host_hub.on_approval_decision_for_peer(
            ApprovalDecisionPayload {
                challenge_id: challenge.challenge_id.clone(),
                request_id: challenge.request_id.clone(),
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: owner_id.clone(),
                decided_at_unix_ms: 3,
                reason: None,
            },
            &owner_id,
        );
        assert_eq!(
            injected.error_code,
            Some(HitlErrorCode::ApprovalBypassRejected.code())
        );
        assert!(injected.ticket.is_none());
        assert_eq!(host_hub.approval_gate().issued_ticket_count(), 1);

        // Verify audit entries persisted for v1 reject, 0x1C reject, and 0x1D reject.
        let persisted = crate::audit::read_recent_audit_entries(&audit_path, 100);
        assert!(persisted
            .iter()
            .any(|e| e.action == "agent_hub_v1_reject" && !e.allowed));
        assert!(persisted
            .iter()
            .any(|e| e.action == "approval_decision_rejected" && !e.allowed));
        assert!(persisted
            .iter()
            .any(|e| e.action == "approval_status_rejected" && !e.allowed));
        assert!(persisted
            .iter()
            .any(|e| e.action == "approval_ticket_withheld" && !e.allowed));
        assert!(persisted
            .iter()
            .any(|e| e.action == "agent_hub_approval_decision_denied"
                && e.detail.contains("remote peer may only deny or cancel")));

        owner.close();
        other.close();
        host_task.abort();
        let _ = std::fs::remove_dir_all(&tmp);
        owner_ep.close().await;
        other_ep.close().await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn operation_reader_join_is_bounded_preserves_partial_output_and_aborts_task() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let sink = Arc::new(Mutex::new(b"partial-output".to_vec()));
        let sink_bg = Arc::clone(&sink);
        let dropped = Arc::new(AtomicBool::new(false));
        let dropped_bg = Arc::clone(&dropped);
        let task = tokio::spawn(async move {
            let _guard = DropFlag(dropped_bg);
            let _keep_sink = sink_bg;
            std::future::pending::<()>().await;
        });

        let started = tokio::time::Instant::now();
        let (output, timed_out) =
            join_operation_reader(Some(task), sink, Duration::from_millis(50)).await;
        assert!(
            timed_out,
            "pending reader must hit the bounded join timeout"
        );
        assert_eq!(output, b"partial-output");
        assert!(started.elapsed() >= Duration::from_millis(40));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            dropped.load(Ordering::Acquire),
            "timed-out reader task must be aborted and dropped"
        );
    }
}
