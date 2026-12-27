//! Headless non-GUI control protocol over multiplexed QUIC bi-streams (`ALPN_AETHER_TUNNEL_V1`).
//!
//! Enables zero-trust TCP port forwarding (local & reverse), streaming remote command execution
//! (`exec`), interactive native PTY terminals (`zsh` / `bash` / `pwsh`), and SHA-256 verified
//! bidirectional file transfers over the exact same Ed25519-authenticated `iroh` QUIC tunnel.

use serde::{Deserialize, Serialize};

use crate::control::{OsKind, RemotePowerAction};
use crate::wire::ProtocolError;

/// Maximum single tunnel control/data frame size (4 MiB).
pub const MAX_TUNNEL_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Default chunk size for streamed file transfer (64 KiB).
pub const FILE_TRANSFER_CHUNK_BYTES: usize = 64 * 1024;

/// Discriminant tag byte sent at the start of every `ALPN_AETHER_TUNNEL_V1` bidirectional stream.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelStreamKind {
    /// Query remote OS, hostname, home directory, and enabled tunnel capabilities.
    Info = 0x01,
    /// Client -> Host: open a raw TCP pipe to `(target_host, target_port)` on Host.
    TcpForward = 0x02,
    /// Client -> Host: bind a TCP listener on Host (`127.0.0.1:remote_port`) for reverse sharing.
    ReverseForwardBind = 0x03,
    /// Host -> Client: notify an incoming TCP connection accepted on a reverse-bound listener.
    ReverseForwardAccept = 0x04,
    /// Client -> Host: execute a non-interactive command with streaming stdout/stderr + exit code.
    Exec = 0x05,
    /// Client -> Host: open an interactive native PTY shell with resize & raw byte streaming.
    PtyShell = 0x06,
    /// Client -> Host: push a file to `remote_path` with chunked streaming + SHA-256 verification.
    FilePush = 0x07,
    /// Client -> Host: pull a file from `remote_path` with chunked streaming + SHA-256 verification.
    FilePull = 0x08,
    /// Client -> Host: zero-copy raw QUIC byte-stream file push (known length + BLAKE3/SHA-256 trailer).
    FilePushRaw = 0x09,
    /// Client -> Host: zero-copy raw QUIC byte-stream file pull (known length + BLAKE3/SHA-256 trailer).
    FilePullRaw = 0x0A,
    /// Client -> Host: negotiate an ephemeral AES-256-GCM encrypted Direct TCP bulk data channel
    /// (for LAN / DirectP2p high-throughput file transfer & TCP port forwarding).
    BulkChannelNegotiate = 0x0B,
    /// Client <-> Host: exchange physical-NIC-pinned UDP hole-punching offers to upgrade the
    /// live tunnel seamlessly to a direct OS-TUN-bypass `noq` QUIC link.
    DirectUpgrade = 0x0C,
    /// Query remote Host build version, commit SHA, and canonical release target.
    Version = 0x0D,
    /// List remote directory entries for visual file manager & CLI `ls`.
    FsList = 0x0E,
    /// Create directory (recursive) on remote Host.
    FsMkdir = 0x0F,
    /// Remove file or directory on remote Host.
    FsRemove = 0x10,
    /// Rename / move file or directory on remote Host.
    FsRename = 0x11,
    /// Lightweight RTT/liveness ping over tunnel for instant online sensing.
    Ping = 0x12,
    /// Control Host Privacy Screen / custom screensaver over headless tunnel.
    PrivacyScreen = 0x13,
    /// Trigger gated remote power action (lock/sleep/restart) over headless tunnel.
    PowerAction = 0x14,
    /// Query recent security audit log entries on Host.
    AuditQuery = 0x15,
    /// Reserved legacy tag. Hosts always deny redemption.
    AssistPair = 0x16,
    /// Query remote Host's exposed A2A Agent Hub catalog (`AgentCardWire` list).
    AgentCatalog = 0x17,
    /// Execute a unary A2A JSON-RPC 2.0 call (`message/send`, `tasks/get`, `tasks/cancel`).
    AgentRpc = 0x18,
    /// Execute a streaming A2A JSON-RPC 2.0 call (`message/stream`, `tasks/resubscribe`).
    AgentRpcStream = 0x19,
    /// Fetch a task-scoped A2A artifact (`aether://artifact/...`) with BLAKE3 integrity verification.
    AgentArtifactFetch = 0x1A,
    /// HITL v2 approval challenge request stream (`AgentRpcRequestV2` / `ApprovalChallenge`).
    ApprovalRequest = 0x1B,
    /// HITL v2 human approval decision stream (`ApprovalDecisionPayload`).
    ApprovalDecision = 0x1C,
    /// HITL v2 approval status and event notification stream (`ApprovalStatusEvent`).
    ApprovalStatus = 0x1D,
    /// Idempotent operation submission: execute the action at most once per `operation_id`
    /// on the Host and persist its terminal result in the Host operation ledger.
    OperationSubmit = 0x1E,
    /// Query the status or terminal result of a previously submitted idempotent operation.
    OperationQuery = 0x1F,
}

impl TryFrom<u8> for TunnelStreamKind {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::Info),
            0x02 => Ok(Self::TcpForward),
            0x03 => Ok(Self::ReverseForwardBind),
            0x04 => Ok(Self::ReverseForwardAccept),
            0x05 => Ok(Self::Exec),
            0x06 => Ok(Self::PtyShell),
            0x07 => Ok(Self::FilePush),
            0x08 => Ok(Self::FilePull),
            0x09 => Ok(Self::FilePushRaw),
            0x0A => Ok(Self::FilePullRaw),
            0x0B => Ok(Self::BulkChannelNegotiate),
            0x0C => Ok(Self::DirectUpgrade),
            0x0D => Ok(Self::Version),
            0x0E => Ok(Self::FsList),
            0x0F => Ok(Self::FsMkdir),
            0x10 => Ok(Self::FsRemove),
            0x11 => Ok(Self::FsRename),
            0x12 => Ok(Self::Ping),
            0x13 => Ok(Self::PrivacyScreen),
            0x14 => Ok(Self::PowerAction),
            0x15 => Ok(Self::AuditQuery),
            0x16 => Ok(Self::AssistPair),
            0x17 => Ok(Self::AgentCatalog),
            0x18 => Ok(Self::AgentRpc),
            0x19 => Ok(Self::AgentRpcStream),
            0x1A => Ok(Self::AgentArtifactFetch),
            0x1B => Ok(Self::ApprovalRequest),
            0x1C => Ok(Self::ApprovalDecision),
            0x1D => Ok(Self::ApprovalStatus),
            0x1E => Ok(Self::OperationSubmit),
            0x1F => Ok(Self::OperationQuery),
            other => Err(ProtocolError::UnsupportedStreamKind(other)),
        }
    }
}

/// Host-side Zero-Trust capability policy for headless tunnel requests.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TunnelCapabilities {
    pub allow_port_forward: bool,
    pub allow_lan_forward_targets: bool,
    pub allow_remote_terminal: bool,
    pub allow_file_transfer: bool,
}

impl Default for TunnelCapabilities {
    fn default() -> Self {
        Self {
            allow_port_forward: true,
            allow_lan_forward_targets: false,
            allow_remote_terminal: true,
            allow_file_transfer: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TunnelInfoResponse {
    pub device_name: String,
    pub os: OsKind,
    pub arch: String,
    pub home_dir: String,
    pub capabilities: TunnelCapabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TunnelVersionResponse {
    pub app_version: String,
    pub git_sha: String,
    pub build_target: String,
    pub release_target: String,
    pub os: OsKind,
    pub arch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TcpForwardRequest {
    pub target_host: String,
    pub target_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TunnelStatusResponse {
    pub ok: bool,
    pub error: Option<String>,
}

impl TunnelStatusResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
        }
    }
}

/// Wire envelope for `TunnelStreamKind::PowerAction` (`0x14`).
///
/// Backward compatibility: postcard encodes the variant index first, so the first four unit
/// variants are byte-identical to the legacy `RemotePowerAction` payload (`LockScreen=0` through
/// `Shutdown=3`). Legacy clients keep sending those four variants; new clients send `V2(...)`
/// carrying a stable idempotency key and impact acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerActionWire {
    LockScreen,
    Sleep,
    Restart,
    Shutdown,
    V2(PowerActionRequest),
}

impl From<RemotePowerAction> for PowerActionWire {
    fn from(action: RemotePowerAction) -> Self {
        match action {
            RemotePowerAction::LockScreen => Self::LockScreen,
            RemotePowerAction::Sleep => Self::Sleep,
            RemotePowerAction::Restart => Self::Restart,
            RemotePowerAction::Shutdown => Self::Shutdown,
        }
    }
}

impl PowerActionWire {
    /// Returns the legacy action for the first four variants, or `None` for `V2`.
    pub const fn legacy_action(&self) -> Option<RemotePowerAction> {
        match self {
            Self::LockScreen => Some(RemotePowerAction::LockScreen),
            Self::Sleep => Some(RemotePowerAction::Sleep),
            Self::Restart => Some(RemotePowerAction::Restart),
            Self::Shutdown => Some(RemotePowerAction::Shutdown),
            Self::V2(_) => None,
        }
    }
}

/// POWER-03 remote power request with stable idempotency key, impact acknowledgement, optional
/// cancellation, and optional expiry timestamp (Unix epoch milliseconds; `0` means no expiry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerActionRequest {
    pub operation_id: String,
    pub action: RemotePowerAction,
    pub impact_acknowledged: bool,
    pub cancel: bool,
    pub expires_at_unix_ms: u64,
}

/// Server-derived impact description for a power action (never trusted from the client).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerActionImpact {
    pub action: RemotePowerAction,
    pub summary: String,
    pub disruptive: bool,
    pub requires_confirmation: bool,
    pub recovery_expectation: String,
}

impl PowerActionImpact {
    pub fn for_action(action: RemotePowerAction) -> Self {
        let (summary, disruptive, recovery_expectation) = match action {
            RemotePowerAction::LockScreen => (
                "锁定远端当前会话屏幕；已登录会话与后台任务继续运行，解锁需要远端本机认证",
                false,
                "锁屏后等待本机认证；控制端不保存锁屏密码",
            ),
            RemotePowerAction::Sleep => (
                "远端进入睡眠；网络连接与会话将暂停，需可用的唤醒路径才能恢复",
                true,
                "睡眠后需 WOL、常在线节点代发或云管理接口唤醒，并等待对端实际响应",
            ),
            RemotePowerAction::Restart => (
                "远端重启；所有进行中的会话、任务与未保存状态可能中断，重启后需重新连接核对",
                true,
                "重启后按真实结果标记 recovered / interrupted / needs-verification",
            ),
            RemotePowerAction::Shutdown => (
                "远端关机；所有进行中的会话与任务将中断，重新开机需要外部电源或唤醒路径",
                true,
                "关机后默认 needs-verification，除非对端或独立管理接口确认恢复",
            ),
        };
        Self {
            action,
            summary: summary.to_string(),
            disruptive,
            requires_confirmation: true,
            recovery_expectation: recovery_expectation.to_string(),
        }
    }
}

/// Disposition of a POWER-03 request. `Executed` means the injected executor ran once; the
/// separate `outcome` field carries the honest post-action classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerActionDisposition {
    Pending,
    Executed,
    Duplicate,
    Rejected,
    Canceled,
    Expired,
    Conflict,
}

/// Honest post-action result classification (never optimistic success).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerOutcome {
    Recovered,
    Interrupted,
    NeedsVerification,
}

/// Response for `PowerActionWire::V2`; legacy requests still receive `TunnelStatusResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerActionResponse {
    pub ok: bool,
    pub operation_id: String,
    pub action: RemotePowerAction,
    pub impact: PowerActionImpact,
    pub disposition: PowerActionDisposition,
    pub outcome: Option<PowerOutcome>,
    pub executed: bool,
    pub duplicate: bool,
    pub detail: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReverseForwardBindRequest {
    /// Unique client-assigned identifier matching subsequent `ReverseForwardAccept` streams.
    pub forward_id: u32,
    /// Port to bind on Host loopback (`127.0.0.1:remote_port`; `0` lets OS assign ephemeral port).
    pub remote_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReverseForwardBindResponse {
    pub ok: bool,
    pub bound_port: u16,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReverseForwardAcceptHeader {
    pub forward_id: u32,
    pub peer_addr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecRequest {
    /// Command line string (executed via OS shell when `args` is empty, or program name when `args` is non-empty).
    pub command: String,
    /// Optional explicit argument vector (bypasses shell parsing when non-empty).
    pub args: Vec<String>,
    /// Optional working directory (supports leading `~/` expansion on remote Host).
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ExecEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit { code: i32, error: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PtyOpenRequest {
    pub cols: u16,
    pub rows: u16,
    pub shell: Option<String>,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PtyClientMessage {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PtyServerMessage {
    Output(Vec<u8>),
    Exit { code: i32, error: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilePushRequest {
    pub remote_path: String,
    pub size_bytes: u64,
    pub overwrite: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilePullRequest {
    pub remote_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilePullHeader {
    pub ok: bool,
    pub size_bytes: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum FileStreamFrame {
    Chunk(Vec<u8>),
    Finish { sha256_hex: String },
    Abort { error: String },
}

/// Integrity hash algorithm negotiated for raw zero-copy file streaming (`0x09` / `0x0A`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FileHashAlg {
    /// BLAKE3 (SIMD accelerated, ~5.4x faster than SHA-256 on Apple Silicon / x86-64).
    Blake3,
    /// SHA-256 (standard compatibility digest).
    Sha256,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRawPushRequest {
    pub remote_path: String,
    pub size_bytes: u64,
    pub overwrite: bool,
    pub hash_alg: FileHashAlg,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRawPullRequest {
    pub remote_path: String,
    pub preferred_hash: FileHashAlg,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRawPullHeader {
    pub ok: bool,
    pub size_bytes: u64,
    pub hash_alg: FileHashAlg,
    pub error: Option<String>,
}

/// Purpose of a negotiated Direct Encrypted TCP Bulk Channel (`0x0B`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum BulkChannelPurpose {
    FilePush {
        remote_path: String,
        size_bytes: u64,
        overwrite: bool,
        hash_alg: FileHashAlg,
    },
    FilePull {
        remote_path: String,
        preferred_hash: FileHashAlg,
    },
    TcpForward {
        target_host: String,
        target_port: u16,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BulkChannelRequest {
    pub purpose: BulkChannelPurpose,
}

/// Ephemeral direct encrypted TCP bulk session parameters issued over the already Ed25519 + TLS 1.3
/// authenticated `iroh` QUIC control stream.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BulkChannelOffer {
    pub ok: bool,
    pub error: Option<String>,
    /// Host TCP port listening for this one-time bulk session.
    pub port: u16,
    /// Additional candidate `ip:port` addresses advertised by Host (filtered physical IPs or loopback).
    pub candidate_addrs: Vec<String>,
    /// Single-use 128-bit session token (expires in 15 seconds).
    pub session_token: [u8; 16],
    /// Ephemeral 256-bit AES-256-GCM session key (fresh `SystemRandom` per transfer/stream).
    pub session_key: [u8; 32],
    /// Direction-separated 96-bit nonce prefixes (client->host and host->client).
    pub nonce_c2s: [u8; 12],
    pub nonce_s2c: [u8; 12],
    /// File size & hash algorithm populated when purpose is `FilePull`.
    pub file_size: u64,
    pub hash_alg: FileHashAlg,
}

/// Directory entry returned by `TunnelStreamKind::FsList`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsListRequest {
    /// Directory path (`""` or `"~"` resolves to Host home directory).
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsListResponse {
    pub ok: bool,
    pub resolved_path: String,
    pub parent_path: Option<String>,
    pub entries: Vec<FsEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsMkdirRequest {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsRemoveRequest {
    pub path: String,
    pub recursive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FsRenameRequest {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TunnelPingRequest {
    pub client_unix_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TunnelPingResponse {
    pub echoed_client_unix_us: u64,
    pub host_unix_us: u64,
    pub device_name: String,
    pub os: OsKind,
    pub privacy_active: bool,
}

/// Fine-grained per-peer permission matrix (P3 Zero-Trust governance).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PeerPermissions {
    pub desktop_view: bool,
    pub input_control: bool,
    pub clipboard: bool,
    pub audio: bool,
    pub file_transfer: bool,
    pub port_forward: bool,
    pub remote_terminal: bool,
    pub privacy_screen: bool,
    pub power_control: bool,
    /// Allow discovering and invoking exposed local A2A Agents on this Host.
    #[serde(default = "default_perm_true")]
    pub agent_hub: bool,
    /// Allow querying structured security audit logs over `TunnelStreamKind::AuditQuery` (`0x15`).
    #[serde(default)]
    pub audit_read: bool,
}

fn default_perm_true() -> bool {
    true
}

impl Default for PeerPermissions {
    fn default() -> Self {
        Self {
            desktop_view: true,
            input_control: true,
            clipboard: true,
            audio: true,
            file_transfer: true,
            port_forward: true,
            remote_terminal: true,
            privacy_screen: true,
            power_control: false,
            agent_hub: true,
            audit_read: false,
        }
    }
}

impl PeerPermissions {
    /// Explicit consent for all connection services. Power actions and audit
    /// access are separate administrative privileges.
    pub fn paired() -> Self {
        Self {
            desktop_view: true,
            input_control: true,
            clipboard: true,
            audio: true,
            file_transfer: true,
            port_forward: true,
            remote_terminal: true,
            privacy_screen: true,
            agent_hub: true,
            power_control: false,
            audit_read: false,
        }
    }

    pub fn has_all_connections(self) -> bool {
        Self {
            power_control: false,
            audit_read: false,
            ..self
        } == Self::paired()
    }

    /// Read-only spectator preset: can observe screen only, zero input/exec/file access.
    pub fn view_only() -> Self {
        Self {
            desktop_view: true,
            input_control: false,
            clipboard: false,
            audio: true,
            file_transfer: false,
            port_forward: false,
            remote_terminal: false,
            privacy_screen: false,
            power_control: false,
            agent_hub: false,
            audit_read: false,
        }
    }
}

/// Structured audit event persisted by Host (`audit.jsonl`) and queryable via `AuditQuery`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditLogEntry {
    pub timestamp_unix_ms: u64,
    pub peer_id: String,
    pub action: String,
    pub detail: String,
    pub allowed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditQueryRequest {
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditQueryResponse {
    pub entries: Vec<AuditLogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistPairRequest {
    pub code: String,
    pub client_device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistPairResponse {
    pub ok: bool,
    pub host_name: String,
    pub expires_in_secs: u64,
    pub error: Option<String>,
}

/// Maximum accepted `operation_id` length in bytes.
pub const MAX_OPERATION_ID_LEN: usize = 128;

/// Reject empty, oversized, or control/whitespace-laden idempotency keys before they reach any
/// ledger or stream.
pub fn is_valid_operation_id(operation_id: &str) -> bool {
    !operation_id.is_empty()
        && operation_id.len() <= MAX_OPERATION_ID_LEN
        && operation_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Action executed by the Host once per `operation_id` through the operation ledger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum OperationAction {
    /// Non-interactive command execution with captured stdout/stderr and exit code.
    Exec {
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
    },
    /// Append `contents` to `path` (creating it when missing) exactly once per operation.
    AppendFile { path: String, contents: String },
}

/// Client -> Host idempotent operation submission.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationSubmitRequest {
    pub operation_id: String,
    pub action: OperationAction,
}

/// Client -> Host idempotent operation status/result query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationQueryRequest {
    pub operation_id: String,
}

/// Lifecycle state of a Host-ledgered operation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum OperationStatus {
    Running,
    Succeeded,
    Failed,
}

/// Durable-in-memory result of one Host operation execution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationRecord {
    pub operation_id: String,
    pub status: OperationStatus,
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub error: Option<String>,
    /// Number of times the Host actually executed the action for this operation (always 1 once
    /// claimed; replayed submissions never increment it).
    pub execution_count: u64,
}

/// Host -> Client response for both operation submission and operation query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationResponse {
    pub ok: bool,
    /// True when `record` exists in the Host ledger for this operation id.
    pub found: bool,
    /// True when the response replayed an existing operation entry instead of executing anew.
    pub replayed: bool,
    pub record: Option<OperationRecord>,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{decode_payload, encode_payload};

    #[test]
    fn power_action_wire_keeps_legacy_bytes_and_roundtrips_v2() {
        use crate::wire::{decode_payload, encode_payload};

        for action in [
            RemotePowerAction::LockScreen,
            RemotePowerAction::Sleep,
            RemotePowerAction::Restart,
            RemotePowerAction::Shutdown,
        ] {
            let legacy = encode_payload(&action).expect("encode legacy");
            let wire = encode_payload(&PowerActionWire::from(action)).expect("encode wire");
            assert_eq!(legacy, wire, "legacy variant bytes must stay identical");
            let decoded: PowerActionWire = decode_payload(&legacy).expect("decode legacy wire");
            assert_eq!(decoded.legacy_action(), Some(action));
        }

        let req = PowerActionRequest {
            operation_id: "op-1".into(),
            action: RemotePowerAction::Restart,
            impact_acknowledged: true,
            cancel: false,
            expires_at_unix_ms: 42,
        };
        let encoded = encode_payload(&PowerActionWire::V2(req.clone())).expect("encode v2");
        let decoded: PowerActionWire = decode_payload(&encoded).expect("decode v2");
        assert_eq!(decoded, PowerActionWire::V2(req));
        assert!(decoded.legacy_action().is_none());
    }

    #[test]
    fn tunnel_stream_kinds_and_payloads_roundtrip() {
        for tag in 0x01u8..=0x1Fu8 {
            let kind = TunnelStreamKind::try_from(tag).expect("valid tag");
            assert_eq!(kind as u8, tag);
        }
        assert!(TunnelStreamKind::try_from(0xFF).is_err());

        let req = ExecRequest {
            command: "git status -s".into(),
            args: vec![],
            cwd: Some("~/AI Project/aether-desk".into()),
        };
        let encoded = encode_payload(&req).expect("encode");
        let decoded: ExecRequest = decode_payload(&encoded).expect("decode");
        assert_eq!(decoded, req);

        let pty = PtyClientMessage::Resize {
            cols: 120,
            rows: 36,
        };
        let encoded = encode_payload(&pty).expect("encode");
        let decoded: PtyClientMessage = decode_payload(&encoded).expect("decode");
        assert_eq!(decoded, pty);

        let operation = OperationSubmitRequest {
            operation_id: "op-roundtrip-1".into(),
            action: OperationAction::Exec {
                command: "echo".into(),
                args: vec!["ok".into()],
                cwd: None,
            },
        };
        let encoded = encode_payload(&operation).expect("encode operation");
        let decoded: OperationSubmitRequest = decode_payload(&encoded).expect("decode operation");
        assert_eq!(decoded, operation);

        let record = OperationRecord {
            operation_id: "op-roundtrip-1".into(),
            status: OperationStatus::Succeeded,
            exit_code: Some(0),
            stdout: b"ok\n".to_vec(),
            stderr: Vec::new(),
            error: None,
            execution_count: 1,
        };
        let response = OperationResponse {
            ok: true,
            found: true,
            replayed: false,
            record: Some(record),
            error: None,
        };
        let encoded = encode_payload(&response).expect("encode response");
        let decoded: OperationResponse = decode_payload(&encoded).expect("decode response");
        assert_eq!(decoded, response);

        assert!(is_valid_operation_id("op-1:a_b.c"));
        assert!(!is_valid_operation_id(""));
        assert!(!is_valid_operation_id("has space"));
        assert!(!is_valid_operation_id(
            &"x".repeat(MAX_OPERATION_ID_LEN + 1)
        ));
    }
}
