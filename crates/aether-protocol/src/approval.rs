//! Pure data contracts for HITL (Human-in-the-Loop) Agent RPC v2 approval,
//! risk classification, one-time tickets, canonical error codes, and chained audit records.
//!
//! This module contains strictly pure, synchronous data types and constants with zero I/O
//! or async runtime dependencies so Desktop, Mobile FFI, and protocol tests share one source
//! of truth.

use serde::{Deserialize, Serialize};

/// Protocol version constant for `AgentRpcRequestV2` / `AgentRpcResponseV2`.
pub const AGENT_RPC_V2_VERSION: u16 = 2;

/// Default HITL approval TTL for T1 (UI write) and T2 (remote control) challenges (120 seconds).
pub const APPROVAL_TTL_T1_T2_MS: u64 = 120_000;

/// Strict HITL approval TTL for T3 (destructive/critical) challenges (60 seconds).
pub const APPROVAL_TTL_T3_MS: u64 = 60_000;

/// Maximum lifetime of an issued one-time approval grant ticket after user approval (15 seconds).
pub const APPROVAL_GRANT_TTL_MS: u64 = 15_000;

/// Maximum concurrent pending approval challenges per device (strict FIFO, excess rejected).
pub const MAX_PENDING_APPROVALS_PER_DEVICE: usize = 8;

/// Maximum character length of sanitized preview text stored in challenges or audit records.
pub const AUDIT_PREVIEW_MAX_CHARS: usize = 512;

/// Maximum size of a single JSONL audit log shard before rotation (4 MiB).
pub const AUDIT_MAX_SHARD_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum retained audit shard count (8 shards x 4 MiB = <= 32 MiB).
pub const AUDIT_MAX_SHARDS: usize = 8;

/// Maximum retention window for audit shards (30 days).
pub const AUDIT_MAX_RETENTION_DAYS: u64 = 30;

/// Genesis `prev_hash` value (64 lowercase hex zeroes) for the first entry in a hash chain.
pub const AUDIT_GENESIS_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Canonical JSON-RPC 2.0 error codes for HITL approval and audit enforcement.
#[repr(i64)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum HitlErrorCode {
    /// Operation requires explicit human-in-the-loop approval before execution.
    ApprovalRequired = -32005,
    /// Approver explicitly denied the pending challenge.
    ApprovalDenied = -32006,
    /// Challenge or issued grant ticket expired before execution.
    ApprovalExpired = -32007,
    /// Audit sink write failed or is unavailable (fail-closed for T2/T3).
    AuditSinkUnavailable = -32008,
    /// Pending approval or execution request was canceled or timed out.
    RequestCanceledOrTimedOut = -32009,
    /// Upstream agent or host callback failed.
    UpstreamOrCallbackError = -32010,
    /// Invalid, forged, replayed, mismatched, or unauthorized approval bypass attempt rejected.
    ApprovalBypassRejected = -32011,
}

impl HitlErrorCode {
    pub const fn code(self) -> i64 {
        self as i64
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "APPROVAL_REQUIRED",
            Self::ApprovalDenied => "APPROVAL_DENIED",
            Self::ApprovalExpired => "APPROVAL_EXPIRED",
            Self::AuditSinkUnavailable => "AUDIT_SINK_UNAVAILABLE",
            Self::RequestCanceledOrTimedOut => "REQUEST_CANCELED_OR_TIMED_OUT",
            Self::UpstreamOrCallbackError => "UPSTREAM_OR_CALLBACK_ERROR",
            Self::ApprovalBypassRejected => "APPROVAL_BYPASS_REJECTED",
        }
    }

    pub const fn from_code(code: i64) -> Option<Self> {
        match code {
            -32005 => Some(Self::ApprovalRequired),
            -32006 => Some(Self::ApprovalDenied),
            -32007 => Some(Self::ApprovalExpired),
            -32008 => Some(Self::AuditSinkUnavailable),
            -32009 => Some(Self::RequestCanceledOrTimedOut),
            -32010 => Some(Self::UpstreamOrCallbackError),
            -32011 => Some(Self::ApprovalBypassRejected),
            _ => None,
        }
    }
}

/// Risk classification tier frozen by HITL-01 and Spatial 2026-12-19 method matrix.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RiskTier {
    /// T0 read-only queries and catalog discovery.
    T0ReadOnly,
    /// T1 local UI/state writes (reversible, low blast radius).
    T1UiWrite,
    /// T2 remote control / high-risk actions requiring HITL physical confirmation.
    T2RemoteControl,
    /// T3 destructive / critical operations requiring per-invocation physical confirmation with zero caching.
    T3Destructive,
}

impl RiskTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::T0ReadOnly => "T0",
            Self::T1UiWrite => "T1",
            Self::T2RemoteControl => "T2",
            Self::T3Destructive => "T3",
        }
    }

    pub const fn requires_approval(self) -> bool {
        !matches!(self, Self::T0ReadOnly)
    }

    pub const fn requires_physical_confirm(self) -> bool {
        matches!(self, Self::T2RemoteControl | Self::T3Destructive)
    }

    pub const fn forbids_cache(self) -> bool {
        matches!(self, Self::T3Destructive)
    }

    pub const fn approval_ttl_ms(self) -> Option<u64> {
        match self {
            Self::T0ReadOnly => None,
            Self::T1UiWrite | Self::T2RemoteControl => Some(APPROVAL_TTL_T1_T2_MS),
            Self::T3Destructive => Some(APPROVAL_TTL_T3_MS),
        }
    }

    /// Whether an audit sink failure must fail-closed (`-32008`) for this tier.
    pub const fn audit_fail_closed(self) -> bool {
        matches!(self, Self::T2RemoteControl | Self::T3Destructive)
    }
}

/// Classification outcome combining risk tier and caller-scope policy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ApprovalDisposition {
    /// Permitted without a HITL challenge (e.g., T0 read-only within caller scope).
    Allow,
    /// Must obtain a valid one-time `ApprovalTicket` before execution.
    RequireApproval,
    /// Rejected by policy for this caller scope (e.g., remote peer invoking DENY method).
    Deny,
    /// Unconditionally blocked for this caller scope regardless of flags or local config.
    HardDeny,
}

/// Identity class of the caller invoking an agent or RPC method.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    LocalUser,
    LocalSubagent,
    RemotePeer,
    UnverifiedPeer,
}

impl CallerKind {
    pub const fn is_remote_or_unverified(self) -> bool {
        matches!(self, Self::RemotePeer | Self::UnverifiedPeer)
    }
}

/// Approval decision mode - strictly single-use (`ApproveOnce`), never persistent/cached.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    ApproveOnce,
    Deny,
    Cancel,
    Timeout,
    Expire,
}

/// Confirmation channel proving how a human responded to a challenge.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationChannel {
    /// Explicit physical user confirmation (button / hardware / trusted UI gesture).
    PhysicalConfirm,
    /// Voice notification or utterance only; MUST NEVER approve T2/T3 operations.
    VoiceHintOnly,
}

/// Explicit state machine for a HITL approval challenge.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Pending,
    Approved,
    Denied,
    Expired,
    Canceled,
    Consumed,
}

impl ApprovalState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Denied | Self::Expired | Self::Canceled | Self::Consumed
        )
    }

    /// Strict finite-state transition table:
    /// - `Pending` -> `Approved | Denied | Expired | Canceled`
    /// - `Approved` -> `Consumed | Expired | Canceled`
    /// - Terminal states reject all further transitions.
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Pending,
                Self::Approved | Self::Denied | Self::Expired | Self::Canceled
            ) | (
                Self::Approved,
                Self::Consumed | Self::Expired | Self::Canceled
            )
        )
    }
}

/// Challenge emitted to request explicit human approval before running a gated operation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalChallenge {
    pub challenge_id: String,
    pub request_id: String,
    pub task_id: String,
    pub trace_id: String,
    pub device_id: String,
    pub caller_peer: String,
    pub caller_kind: CallerKind,
    pub method: String,
    pub risk_tier: RiskTier,
    /// SHA-256 hex digest of the canonicalized request arguments (no plaintext args stored).
    pub canonical_args_sha256: String,
    /// Redacted, CR/LF/ANSI-stripped preview truncated to `<= 512` characters.
    pub args_preview: String,
    pub requires_physical_confirm: bool,
    pub issued_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub state: ApprovalState,
}

/// Human decision submitted on `TunnelStreamKind::ApprovalDecision` (`0x1C`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalDecisionPayload {
    pub challenge_id: String,
    pub request_id: String,
    pub mode: ApprovalMode,
    pub channel: ConfirmationChannel,
    pub approver_id: String,
    pub decided_at_unix_ms: u64,
    pub reason: Option<String>,
}

/// Short-lived, single-use, argument-bound approval ticket issued by `ApprovalGate`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalTicket {
    pub ticket_id: String,
    pub challenge_id: String,
    pub request_id: String,
    pub task_id: String,
    pub caller_peer: String,
    pub method: String,
    pub risk_tier: RiskTier,
    pub canonical_args_sha256: String,
    pub channel: ConfirmationChannel,
    /// Always `ApprovalMode::ApproveOnce` for valid tickets.
    pub mode: ApprovalMode,
    pub issued_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub nonce: String,
    /// HMAC-SHA256 hex tag generated by the issuing `ApprovalGate`.
    pub signature_hex: String,
}

/// Status update event pushed on `TunnelStreamKind::ApprovalStatus` (`0x1D`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalStatusEvent {
    pub challenge_id: String,
    pub request_id: String,
    pub task_id: String,
    pub trace_id: String,
    pub state: ApprovalState,
    pub ticket: Option<ApprovalTicket>,
    pub error_code: Option<i64>,
    pub message: Option<String>,
    pub updated_at_unix_ms: u64,
}

/// Query submitted on `TunnelStreamKind::ApprovalStatus` (`0x1D`) to inspect a challenge state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalStatusQuery {
    pub challenge_id: String,
    pub request_id: String,
}

/// Agent RPC v2 request carrying caller identity, trace metadata, hop guard, and optional ticket.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentRpcRequestV2 {
    pub protocol_version: u16,
    pub request_id: String,
    pub agent_id: String,
    pub jsonrpc_body: String,
    pub caller_peer: String,
    pub caller_agent: Option<String>,
    pub caller_kind: CallerKind,
    pub trace_id: String,
    pub hop_count: u8,
    pub approval_ticket: Option<ApprovalTicket>,
    /// Indicates whether the peer explicitly advertised v2 capability (false => T0 read-only downgrade).
    pub peer_supports_v2: bool,
}

/// Agent RPC v2 response carrying canonical HITL error codes, optional challenge, and audit anchor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentRpcResponseV2 {
    pub protocol_version: u16,
    pub request_id: String,
    pub trace_id: String,
    pub ok: bool,
    pub jsonrpc_body: String,
    pub error_code: Option<i64>,
    pub error: Option<String>,
    pub challenge: Option<ApprovalChallenge>,
    /// Only the hash-chain tail anchor may be exchanged across peers (never raw parameters).
    pub audit_anchor_hash: Option<String>,
}

/// Version 2 hash-chained audit record (persisted in rotated JSONL shards, never containing
/// plaintext arguments, tokens, or private keys).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditLogEntryV2 {
    pub schema_version: u16,
    pub seq: u64,
    pub timestamp_unix_ms: u64,
    pub trace_id: String,
    pub request_id: String,
    pub task_id: Option<String>,
    pub peer_id: String,
    pub caller_kind: CallerKind,
    pub action: String,
    pub method: String,
    pub risk_tier: RiskTier,
    pub canonical_args_sha256: String,
    /// Redacted, CR/LF/ANSI-stripped preview truncated to `<= 512` characters.
    pub args_preview: String,
    pub decision: String,
    pub allowed: bool,
    pub error_code: Option<i64>,
    pub prev_hash: String,
    pub entry_hash: String,
}

/// Minimal cross-device audit anchor exchanged between peers (`traceId` + chain tail hash only).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditChainAnchor {
    pub trace_id: String,
    pub shard_name: String,
    pub tail_seq: u64,
    pub tail_hash: String,
    pub updated_at_unix_ms: u64,
}

/// Metadata for a single rotated audit JSONL shard recorded inside `manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditShardInfo {
    pub file_name: String,
    pub size_bytes: u64,
    pub entry_count: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub first_hash: String,
    pub last_hash: String,
    pub created_at_unix_ms: u64,
    pub updated_at_unix_ms: u64,
}

/// Manifest persisted as `manifest.json` alongside rotated audit shards.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditManifest {
    pub schema_version: u16,
    pub active_shard: String,
    pub shards: Vec<AuditShardInfo>,
    pub tail_seq: u64,
    pub tail_hash: String,
    pub updated_at_unix_ms: u64,
}

impl Default for AuditManifest {
    fn default() -> Self {
        Self {
            schema_version: AGENT_RPC_V2_VERSION,
            active_shard: "audit.jsonl".to_string(),
            shards: Vec::new(),
            tail_seq: 0,
            tail_hash: AUDIT_GENESIS_HASH.to_string(),
            updated_at_unix_ms: 0,
        }
    }
}
