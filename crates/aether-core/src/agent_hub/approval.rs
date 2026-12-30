//! HITL (Human-in-the-Loop) RiskClassifier, ApprovalGate, one-time HMAC tickets,
//! bounded FIFO challenge queue, expiration/cancellation, and AuditSink integration.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_protocol::approval::{
    ApprovalChallenge, ApprovalDecisionPayload, ApprovalDisposition, ApprovalMode, ApprovalState,
    ApprovalStatusEvent, ApprovalTicket, AuditChainAnchor, CallerKind, ConfirmationChannel,
    HitlErrorCode, RiskTier, APPROVAL_GRANT_TTL_MS, AUDIT_PREVIEW_MAX_CHARS,
    MAX_PENDING_APPROVALS_PER_DEVICE,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;

use crate::audit::{
    canonical_args_sha256, canonicalize_json, constant_time_eq_hex, hmac_sha256_hex,
    sanitize_audit_text, AuditRecordV2Input, ResilientAuditSink,
};

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

const MAX_CONSUMED_NONCE_HISTORY: usize = 4096;

type RandomFillFn = Arc<dyn Fn(&mut [u8]) -> Result<(), ()> + Send + Sync>;

fn system_random_fill(buf: &mut [u8]) -> Result<(), ()> {
    SystemRandom::new().fill(buf).map_err(|_| ())
}

fn fill_random_hex(random_fill: &RandomFillFn, bytes_len: usize) -> Result<String, GateError> {
    let mut buf = vec![0u8; bytes_len];
    random_fill(&mut buf).map_err(|()| {
        GateError::new(
            HitlErrorCode::UpstreamOrCallbackError,
            "CSPRNG failure while generating approval entropy",
        )
    })?;
    let mut out = String::with_capacity(bytes_len * 2);
    for b in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Structured error returned by `ApprovalGate` with canonical HITL JSON-RPC 2.0 code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateError {
    pub code: HitlErrorCode,
    pub message: String,
    pub challenge: Option<Box<ApprovalChallenge>>,
    pub audit_anchor: Option<Box<AuditChainAnchor>>,
}

impl GateError {
    pub fn new(code: HitlErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            challenge: None,
            audit_anchor: None,
        }
    }

    pub fn with_challenge(mut self, challenge: ApprovalChallenge) -> Self {
        self.challenge = Some(Box::new(challenge));
        self
    }

    pub fn with_anchor(mut self, anchor: Option<AuditChainAnchor>) -> Self {
        self.audit_anchor = anchor.map(Box::new);
        self
    }
}

/// Result of classifying a method + params under caller scope and protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskClassification {
    pub tier: RiskTier,
    pub disposition: ApprovalDisposition,
    pub reason: &'static str,
}

/// Determine whether `auto_approve` may ever take effect for a call.
/// Remote peers, unverified peers, and T2/T3 operations ALWAYS return `false` regardless of local config.
pub const fn effective_auto_approve(
    local_config_flag: bool,
    caller_kind: CallerKind,
    tier: RiskTier,
) -> bool {
    if caller_kind.is_remote_or_unverified() || tier.requires_physical_confirm() {
        return false;
    }
    matches!(tier, RiskTier::T1UiWrite) && local_config_flag
}

/// Detect forbidden CLI privilege-bypass flags inside `extra_args`.
/// Returns the offending flag token when a bypass flag is detected.
pub fn detect_forbidden_bypass_flag(args: &[String]) -> Option<String> {
    // Normalize each configured argument into whitespace-delimited tokens so a single token
    // such as `"--mode auto"` cannot evade the paired-flag check.
    let tokens: Vec<String> = args
        .iter()
        .flat_map(|raw| raw.split_whitespace().map(ToString::to_string))
        .collect();
    let mut idx = 0usize;
    while idx < tokens.len() {
        let trimmed = tokens[idx].trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower == "--dangerously-skip-permissions"
            || lower.starts_with("--dangerously-skip-permissions=")
        {
            return Some(trimmed.to_string());
        }
        if lower == "--mode=auto"
            || lower == "--mode=bypass"
            || lower == "--mode=bypasspermissions"
            || lower == "--mode=yolo"
            || lower == "--mode=acceptedits"
        {
            return Some(trimmed.to_string());
        }
        if lower == "--mode" {
            if let Some(next) = tokens.get(idx + 1) {
                let nv = next.trim().to_ascii_lowercase();
                if matches!(
                    nv.as_str(),
                    "auto" | "bypass" | "bypasspermissions" | "yolo" | "acceptedits"
                ) {
                    return Some(format!("{trimmed} {next}"));
                }
            }
        }
        if lower == "--permission-mode=acceptedits"
            || lower == "--permission-mode=bypasspermissions"
            || lower == "--permission-mode=auto"
            || lower == "--permission-mode=dontask"
        {
            return Some(trimmed.to_string());
        }
        if lower == "--permission-mode" {
            if let Some(next) = tokens.get(idx + 1) {
                let nv = next.trim().to_ascii_lowercase();
                if matches!(
                    nv.as_str(),
                    "acceptedits" | "bypasspermissions" | "auto" | "dontask"
                ) {
                    return Some(format!("{trimmed} {next}"));
                }
            }
        }
        idx += 1;
    }
    None
}

/// Check if a workspace path targets `skills/**` (or tries to traverse into `skills`).
pub fn is_skills_path(raw_path: &str) -> bool {
    let normalized = raw_path.trim().replace('\\', "/").to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    // Conservatively treat any traversal mentioning "skills" as T3.
    if parts.contains(&"skills") {
        return true;
    }
    // Check leading segment after stripping drive/prefix.
    parts.first().is_some_and(|first| *first == "skills")
}

/// Canonical risk classifier implementing the Spatial 2026-12-19 T0–T3 method matrix.
#[derive(Debug, Default, Clone, Copy)]
pub struct RiskClassifier;

impl RiskClassifier {
    pub fn classify(
        &self,
        method: &str,
        params: &Value,
        caller_kind: CallerKind,
        peer_supports_v2: bool,
    ) -> RiskClassification {
        let m = method.trim();
        let is_remote = caller_kind.is_remote_or_unverified();
        let is_subagent = matches!(caller_kind, CallerKind::LocalSubagent);

        let base = match m {
            // ── T0 Read-only ─────────────────────────────────────────────────
            "acp.catalog" | "workspace.get_state" | "workspace.list_capabilities" | "tasks/get" => {
                RiskClassification {
                    tier: RiskTier::T0ReadOnly,
                    disposition: ApprovalDisposition::Allow,
                    reason: "T0 read-only query",
                }
            }
            "stream.control" => {
                let action = extract_str_param(params, &["action", "command", "op"])
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if action == "status" {
                    RiskClassification {
                        tier: RiskTier::T0ReadOnly,
                        disposition: ApprovalDisposition::Allow,
                        reason: "T0 stream status query",
                    }
                } else if matches!(action.as_str(), "connect" | "disconnect" | "set_quality") {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T2 stream control mutation",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "unknown stream.control action defaults to T2",
                    }
                }
            }
            "a2a.discover_agents" | "skills.list" | "skills.load" => {
                if is_remote {
                    RiskClassification {
                        tier: RiskTier::T0ReadOnly,
                        disposition: ApprovalDisposition::Deny,
                        reason: "remote peer denied for local discovery/skills method",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T0ReadOnly,
                        disposition: ApprovalDisposition::Allow,
                        reason: "T0 local/subagent discovery or skill read",
                    }
                }
            }
            "a2a.get_or_cancel_task" => {
                let cancel = params
                    .get("cancel")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if cancel {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T2 task cancel mutation",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T0ReadOnly,
                        disposition: ApprovalDisposition::Allow,
                        reason: "T0 task status read",
                    }
                }
            }
            "web.search"
            | "web.fetch"
            | "mcp.list_servers"
            | "workspace.list_files"
            | "workspace.read_file" => {
                if is_remote {
                    RiskClassification {
                        tier: RiskTier::T0ReadOnly,
                        disposition: ApprovalDisposition::HardDeny,
                        reason: "remote peer HARD_DENY for local web/mcp/workspace read",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T0ReadOnly,
                        disposition: ApprovalDisposition::Allow,
                        reason: "T0 local/subagent read",
                    }
                }
            }

            // ── T1 UI Write (some sub-options escalate to T2) ────────────────
            "workspace.undo" | "window.set_open" | "theme.set_ui_skin" | "app.set_language"
            | "cinema.control" => RiskClassification {
                tier: RiskTier::T1UiWrite,
                disposition: ApprovalDisposition::RequireApproval,
                reason: "T1 UI/workspace state write",
            },
            _ if m.starts_with("layout.") => RiskClassification {
                tier: RiskTier::T1UiWrite,
                disposition: ApprovalDisposition::RequireApproval,
                reason: "T1 layout write",
            },
            "environment.switch" => {
                let env_target = extract_str_param(params, &["target", "env", "mode", "picker"])
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if env_target == "pico_system_env_picker" {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T2 system environment picker requires HITL confirmation",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T1UiWrite,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T1 environment switch",
                    }
                }
            }
            "input.configure" => {
                let open_sys = params
                    .get("openSystemDialog")
                    .or_else(|| params.get("open_system_dialog"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if open_sys {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T2 input.configure with openSystemDialog=true",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T1UiWrite,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T1 input configuration",
                    }
                }
            }
            "agent.spawn_subagent" => {
                if is_remote || is_subagent {
                    RiskClassification {
                        tier: RiskTier::T1UiWrite,
                        disposition: ApprovalDisposition::HardDeny,
                        reason: "subagent and remote peer HARD_DENY for agent.spawn_subagent",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T1UiWrite,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T1 cost-sensitive subagent spawn",
                    }
                }
            }

            // ── T2 Remote Control / High-Risk ────────────────────────────────
            "a2a.send_task" | "message/send" | "message/stream" | "tasks/cancel"
            | "tasks/resubscribe" => RiskClassification {
                tier: RiskTier::T2RemoteControl,
                disposition: ApprovalDisposition::RequireApproval,
                reason: "T2 agent task execution or cancellation",
            },
            "stream.send_input" => {
                let kind = extract_str_param(params, &["kind", "action", "type", "input_type"])
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(kind.as_str(), "type_text" | "shortcut") {
                    RiskClassification {
                        tier: RiskTier::T3Destructive,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T3 keyboard text/shortcut injection",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T2 pointer/click remote input",
                    }
                }
            }
            "workspace.write_file" => {
                let path =
                    extract_str_param(params, &["path", "file_path", "target"]).unwrap_or("");
                if is_skills_path(path) {
                    RiskClassification {
                        tier: RiskTier::T3Destructive,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T3 write to skills/** requires per-call physical confirm",
                    }
                } else {
                    RiskClassification {
                        tier: RiskTier::T2RemoteControl,
                        disposition: ApprovalDisposition::RequireApproval,
                        reason: "T2 workspace file write",
                    }
                }
            }

            // ── T3 Destructive / Critical ────────────────────────────────────
            "mcp.call_tool" | "workspace.delete_file" => RiskClassification {
                tier: RiskTier::T3Destructive,
                disposition: ApprovalDisposition::RequireApproval,
                reason: "T3 destructive/tool call requires per-call physical confirm",
            },

            // ── Unknown method: fail-safe T2 ─────────────────────────────────
            _ => RiskClassification {
                tier: RiskTier::T2RemoteControl,
                disposition: ApprovalDisposition::RequireApproval,
                reason: "unclassified method defaults to T2 approval",
            },
        };

        // Unverified peers never auto-approve any operation and are denied for writes/high-risk.
        if caller_kind == CallerKind::UnverifiedPeer && base.tier != RiskTier::T0ReadOnly {
            return RiskClassification {
                tier: base.tier,
                disposition: ApprovalDisposition::HardDeny,
                reason: "unverified peer denied for non-T0 operations",
            };
        }

        // Peers without v2 support may NEVER silently fall back to auto_approve=true:
        // downgrade strictly to T0 read-only and reject all write / high-risk calls.
        if !peer_supports_v2 && base.tier != RiskTier::T0ReadOnly {
            return RiskClassification {
                tier: base.tier,
                disposition: ApprovalDisposition::Deny,
                reason: "peer does not support v2 approval protocol; downgraded to T0 read-only",
            };
        }

        base
    }
}

fn extract_str_param<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = params.get(*k).and_then(Value::as_str) {
            return Some(s);
        }
    }
    None
}

/// Request metadata passed to `ApprovalGate::authorize_or_challenge` or `create_challenge`.
#[derive(Debug, Clone)]
pub struct GateRequest<'a> {
    pub request_id: &'a str,
    pub task_id: &'a str,
    pub trace_id: &'a str,
    pub caller_peer: &'a str,
    pub caller_kind: CallerKind,
    pub method: &'a str,
    pub params: &'a Value,
    pub peer_supports_v2: bool,
    pub approval_ticket: Option<&'a ApprovalTicket>,
    /// Local configuration `auto_approve`; only ever honored for local T1 calls.
    pub local_auto_approve: bool,
}

/// Permit returned when `ApprovalGate::authorize_or_challenge` approves execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatePermit {
    /// T0 read-only call allowed without HITL ticket.
    AllowedT0 {
        tier: RiskTier,
        audit_anchor: Option<AuditChainAnchor>,
    },
    /// Local T1 operation auto-approved by explicit local configuration (never remote/T2/T3).
    AutoApproved {
        tier: RiskTier,
        audit_anchor: Option<AuditChainAnchor>,
    },
    /// Gated call authorized by atomically consuming a valid one-time `ApprovalTicket`.
    TicketConsumed {
        ticket_id: String,
        tier: RiskTier,
        audit_anchor: Option<AuditChainAnchor>,
    },
}

#[derive(Clone)]
struct ChallengeRecord {
    challenge: ApprovalChallenge,
    caller_kind: CallerKind,
}

#[derive(Clone)]
struct IssuedTicketRecord {
    challenge: ApprovalChallenge,
    ticket: ApprovalTicket,
}

#[derive(Default)]
struct GateState {
    pending_fifo: VecDeque<String>,
    pending_by_id: HashMap<String, ChallengeRecord>,
    pending_by_task: HashMap<String, String>,
    issued_tickets: HashMap<String, IssuedTicketRecord>,
    consumed_nonces: HashSet<String>,
    consumed_nonce_order: VecDeque<String>,
}

struct UnavailableAuditSink;

/// Why a remote decision is rejected: anything but Deny/Cancel, or a claimed physical
/// confirmation, is outside what a remote peer may submit.
fn remote_decision_rejection(decision: &ApprovalDecisionPayload) -> Option<&'static str> {
    if !matches!(decision.mode, ApprovalMode::Deny | ApprovalMode::Cancel) {
        Some("remote_approve_rejected")
    } else if decision.channel == ConfirmationChannel::PhysicalConfirm {
        Some("remote_physical_confirm_rejected")
    } else {
        None
    }
}

/// Exact request binding between a Host-held ticket and a remote caller's retry.
fn ticket_matches_request(
    ticket: &ApprovalTicket,
    caller_peer: &str,
    method: &str,
    canonical_args_sha256: &str,
    tier: RiskTier,
    request_id: &str,
    task_id: &str,
) -> bool {
    ticket.caller_peer == caller_peer
        && ticket.method == method
        && ticket.canonical_args_sha256 == canonical_args_sha256
        && ticket.risk_tier == tier
        && ticket.request_id == request_id
        && ticket.task_id == task_id
}

impl crate::audit::AuditSink for UnavailableAuditSink {
    fn write_entry(
        &self,
        _input: AuditRecordV2Input,
    ) -> Result<aether_protocol::approval::AuditLogEntryV2, String> {
        Err("audit sink not configured".to_string())
    }

    fn tail_anchor(&self, _trace_id: &str) -> Option<AuditChainAnchor> {
        None
    }

    fn verify_chain(&self) -> Result<crate::audit::ChainVerifyResult, String> {
        Err("audit sink not configured".to_string())
    }
}

/// Thread-safe HITL approval gate enforcing bounded FIFO queue, single-pending-per-task,
/// strict TTLs, physical confirmation for T2/T3, one-time HMAC ticket consumption,
/// cancellation cleanup, and fail-closed `AuditSink` integration.
pub struct ApprovalGate {
    device_id: String,
    hmac_key: [u8; 32],
    classifier: RiskClassifier,
    audit_sink: ResilientAuditSink,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    random_fill: RandomFillFn,
    state: Mutex<GateState>,
    op_lock: Mutex<()>,
    max_pending: usize,
    audit_write_failures: AtomicU64,
}

impl ApprovalGate {
    pub fn try_new(
        device_id: impl Into<String>,
        audit_sink: ResilientAuditSink,
    ) -> Result<Self, GateError> {
        Self::try_new_with_rng(device_id, audit_sink, Arc::new(system_random_fill))
    }

    fn try_new_with_rng(
        device_id: impl Into<String>,
        audit_sink: ResilientAuditSink,
        random_fill: RandomFillFn,
    ) -> Result<Self, GateError> {
        let mut hmac_key = [0u8; 32];
        random_fill(&mut hmac_key).map_err(|()| {
            GateError::new(
                HitlErrorCode::UpstreamOrCallbackError,
                "CSPRNG failure while initializing approval HMAC key",
            )
        })?;
        Ok(Self {
            device_id: device_id.into(),
            hmac_key,
            classifier: RiskClassifier,
            audit_sink,
            clock: Arc::new(system_now_ms),
            random_fill,
            state: Mutex::new(GateState::default()),
            op_lock: Mutex::new(()),
            max_pending: MAX_PENDING_APPROVALS_PER_DEVICE,
            audit_write_failures: AtomicU64::new(0),
        })
    }

    pub fn new(device_id: impl Into<String>, audit_sink: ResilientAuditSink) -> Self {
        Self::try_new(device_id, audit_sink)
            .expect("CSPRNG failure while initializing ApprovalGate HMAC key")
    }

    fn random_hex(&self, bytes_len: usize) -> Result<String, GateError> {
        fill_random_hex(&self.random_fill, bytes_len)
    }

    /// Whether `caller_peer` is the Host's own local user (`"local"` or this device id). Only
    /// local callers may approve, or ever obtain, a signed `ApprovalTicket`.
    fn caller_is_local(&self, caller_peer: &str) -> bool {
        caller_peer == "local" || caller_peer.eq_ignore_ascii_case(&self.device_id)
    }

    fn caller_is_owner(&self, challenge_owner: &str, caller_peer: &str) -> bool {
        if caller_peer.is_empty() {
            return false;
        }
        self.caller_is_local(caller_peer) || challenge_owner.eq_ignore_ascii_case(caller_peer)
    }

    fn caller_kind_for_peer_id(&self, caller_peer: &str) -> CallerKind {
        if self.caller_is_local(caller_peer) {
            CallerKind::LocalUser
        } else {
            CallerKind::RemotePeer
        }
    }

    #[cfg(test)]
    fn with_random_fill(mut self, random_fill: RandomFillFn) -> Self {
        self.random_fill = random_fill;
        self
    }

    /// Construct a gate with no configured audit sink. T2/T3 calls fail closed with `-32008`.
    pub fn new_without_audit_sink(device_id: impl Into<String>) -> Self {
        Self::new(
            device_id,
            ResilientAuditSink::new(Arc::new(UnavailableAuditSink)),
        )
    }

    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    pub fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    pub fn classify(
        &self,
        method: &str,
        params: &Value,
        caller_kind: CallerKind,
        peer_supports_v2: bool,
    ) -> RiskClassification {
        self.classifier
            .classify(method, params, caller_kind, peer_supports_v2)
    }

    pub fn pending_count(&self) -> usize {
        self.state.lock().map(|g| g.pending_fifo.len()).unwrap_or(0)
    }

    /// Count of lifecycle/rejection audit writes that failed (e.g. during cancel, expire,
    /// queue-full, or non-owner rejection). Never silently discarded.
    pub fn audit_write_failures(&self) -> u64 {
        self.audit_write_failures.load(Ordering::SeqCst)
    }

    fn record_lifecycle_audit(&self, input: AuditRecordV2Input) -> Option<(HitlErrorCode, String)> {
        let action = input.action.clone();
        let tier = input.risk_tier;
        match self.audit_sink.record(input) {
            Ok(_) => None,
            Err((code, msg)) => {
                self.audit_write_failures.fetch_add(1, Ordering::SeqCst);
                tracing::error!(
                    action = %action,
                    tier = tier.as_str(),
                    error_code = code.code(),
                    error = %msg,
                    "HITL lifecycle audit write failed"
                );
                Some((code, msg))
            }
        }
    }

    pub fn issued_ticket_count(&self) -> usize {
        self.state
            .lock()
            .map(|g| g.issued_tickets.len())
            .unwrap_or(0)
    }

    pub fn pending_fifo(&self) -> Vec<ApprovalChallenge> {
        let Ok(g) = self.state.lock() else {
            return Vec::new();
        };
        g.pending_fifo
            .iter()
            .filter_map(|cid| g.pending_by_id.get(cid).map(|r| r.challenge.clone()))
            .collect()
    }

    fn sign_ticket(&self, ticket: &ApprovalTicket) -> String {
        let canonical = canonicalize_json(&serde_json::json!({
            "ticket_id": ticket.ticket_id,
            "challenge_id": ticket.challenge_id,
            "request_id": ticket.request_id,
            "task_id": ticket.task_id,
            "caller_peer": ticket.caller_peer,
            "method": ticket.method,
            "risk_tier": ticket.risk_tier,
            "canonical_args_sha256": ticket.canonical_args_sha256,
            "channel": ticket.channel,
            "mode": ticket.mode,
            "issued_at_unix_ms": ticket.issued_at_unix_ms,
            "expires_at_unix_ms": ticket.expires_at_unix_ms,
            "nonce": ticket.nonce,
        }));
        hmac_sha256_hex(&self.hmac_key, canonical.as_bytes())
    }

    fn remove_pending_locked(st: &mut GateState, challenge_id: &str) -> Option<ChallengeRecord> {
        st.pending_fifo.retain(|id| id != challenge_id);
        let rec = st.pending_by_id.remove(challenge_id)?;
        if st
            .pending_by_task
            .get(&rec.challenge.task_id)
            .is_some_and(|mapped| mapped == challenge_id)
        {
            st.pending_by_task.remove(&rec.challenge.task_id);
        }
        Some(rec)
    }

    fn sweep_expired_locked(
        st: &mut GateState,
        now_ms: u64,
    ) -> Vec<(ApprovalChallenge, CallerKind, &'static str)> {
        let mut expired = Vec::new();
        let expired_pending_ids: Vec<String> = st
            .pending_fifo
            .iter()
            .filter(|cid| {
                st.pending_by_id
                    .get(*cid)
                    .is_some_and(|r| now_ms >= r.challenge.expires_at_unix_ms)
            })
            .cloned()
            .collect();
        for cid in expired_pending_ids {
            if let Some(mut rec) = Self::remove_pending_locked(st, &cid) {
                if rec
                    .challenge
                    .state
                    .can_transition_to(ApprovalState::Expired)
                {
                    rec.challenge.state = ApprovalState::Expired;
                }
                expired.push((rec.challenge, rec.caller_kind, "challenge_expired"));
            }
        }

        let expired_ticket_ids: Vec<String> = st
            .issued_tickets
            .iter()
            .filter(|(_, rec)| now_ms >= rec.ticket.expires_at_unix_ms)
            .map(|(tid, _)| tid.clone())
            .collect();
        for tid in expired_ticket_ids {
            if let Some(mut rec) = st.issued_tickets.remove(&tid) {
                let caller_kind = rec.challenge.caller_kind;
                if rec
                    .challenge
                    .state
                    .can_transition_to(ApprovalState::Expired)
                {
                    rec.challenge.state = ApprovalState::Expired;
                }
                expired.push((rec.challenge, caller_kind, "ticket_expired"));
            }
        }
        expired
    }

    fn audit_expired_events(&self, expired: Vec<(ApprovalChallenge, CallerKind, &'static str)>) {
        for (ch, caller_kind, decision) in expired {
            let _ = self.record_lifecycle_audit(AuditRecordV2Input {
                trace_id: ch.trace_id,
                request_id: ch.request_id,
                task_id: Some(ch.task_id),
                peer_id: ch.caller_peer,
                caller_kind,
                action: "approval_expire".to_string(),
                method: ch.method,
                risk_tier: ch.risk_tier,
                canonical_args_sha256: ch.canonical_args_sha256,
                raw_preview: ch.args_preview,
                decision: decision.to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalExpired.code()),
            });
        }
    }

    pub fn sweep_expired(&self) -> usize {
        let Ok(_op) = self.op_lock.lock() else {
            return 0;
        };
        let now_ms = self.now_ms();
        let expired = {
            let Ok(mut st) = self.state.lock() else {
                return 0;
            };
            Self::sweep_expired_locked(&mut st, now_ms)
        };
        let count = expired.len();
        self.audit_expired_events(expired);
        count
    }

    fn record_audit_checked(
        &self,
        input: AuditRecordV2Input,
    ) -> Result<Option<AuditChainAnchor>, GateError> {
        let trace_id = input.trace_id.clone();
        self.audit_sink
            .record(input)
            .map(|entry| {
                entry
                    .map(|e| {
                        let shard_name = self
                            .audit_sink
                            .tail_anchor(&trace_id)
                            .map(|a| a.shard_name)
                            .unwrap_or_else(|| "audit.jsonl".to_string());
                        AuditChainAnchor {
                            trace_id: e.trace_id,
                            shard_name,
                            tail_seq: e.seq,
                            tail_hash: e.entry_hash,
                            updated_at_unix_ms: e.timestamp_unix_ms,
                        }
                    })
                    .or_else(|| self.audit_sink.tail_anchor(&trace_id))
            })
            .map_err(|(code, msg)| GateError::new(code, msg))
    }

    /// Primary single entry point enforcing risk tier, v2 downgrade, queue, tickets, and audit.
    pub fn authorize_or_challenge(&self, req: GateRequest<'_>) -> Result<GatePermit, GateError> {
        let cls = self.classify(
            req.method,
            req.params,
            req.caller_kind,
            req.peer_supports_v2,
        );
        let canon_json = canonicalize_json(req.params);
        let args_sha = canonical_args_sha256(&canon_json);
        let preview = sanitize_audit_text(&canon_json, AUDIT_PREVIEW_MAX_CHARS);

        // Policy DENY / HARD_DENY
        if matches!(
            cls.disposition,
            ApprovalDisposition::Deny | ApprovalDisposition::HardDeny
        ) {
            // Unverified peers are always denied for write/high-risk operations even when a
            // valid-looking ticket is supplied; this prevents degraded pairing from bypassing
            // the physical-confirmation boundary.
            if req.caller_kind == CallerKind::UnverifiedPeer && cls.tier != RiskTier::T0ReadOnly {
                let anchor = self
                    .record_audit_checked(AuditRecordV2Input {
                        trace_id: req.trace_id.to_string(),
                        request_id: req.request_id.to_string(),
                        task_id: Some(req.task_id.to_string()),
                        peer_id: req.caller_peer.to_string(),
                        caller_kind: req.caller_kind,
                        action: "policy_deny".to_string(),
                        method: req.method.to_string(),
                        risk_tier: cls.tier,
                        canonical_args_sha256: args_sha,
                        raw_preview: preview,
                        decision: "unverified_peer_deny".to_string(),
                        allowed: false,
                        error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
                    })
                    .map(|a| a.or_else(|| self.audit_sink.tail_anchor(req.trace_id)))?;
                return Err(
                    GateError::new(HitlErrorCode::ApprovalBypassRejected, cls.reason)
                        .with_anchor(anchor),
                );
            }
            let code = if !req.peer_supports_v2 && cls.tier != RiskTier::T0ReadOnly {
                HitlErrorCode::ApprovalBypassRejected
            } else {
                HitlErrorCode::ApprovalDenied
            };
            let anchor = self
                .record_audit_checked(AuditRecordV2Input {
                    trace_id: req.trace_id.to_string(),
                    request_id: req.request_id.to_string(),
                    task_id: Some(req.task_id.to_string()),
                    peer_id: req.caller_peer.to_string(),
                    caller_kind: req.caller_kind,
                    action: "policy_deny".to_string(),
                    method: req.method.to_string(),
                    risk_tier: cls.tier,
                    canonical_args_sha256: args_sha,
                    raw_preview: preview,
                    decision: if cls.disposition == ApprovalDisposition::HardDeny {
                        "hard_deny".to_string()
                    } else {
                        "deny".to_string()
                    },
                    allowed: false,
                    error_code: Some(code.code()),
                })
                .map(|a| a.or_else(|| self.audit_sink.tail_anchor(req.trace_id)))?;
            return Err(GateError::new(code, cls.reason).with_anchor(anchor));
        }

        // T0 read-only allowed without challenge (audit failure buffers in memory + warns).
        if cls.tier == RiskTier::T0ReadOnly && cls.disposition == ApprovalDisposition::Allow {
            let anchor = self.record_audit_checked(AuditRecordV2Input {
                trace_id: req.trace_id.to_string(),
                request_id: req.request_id.to_string(),
                task_id: Some(req.task_id.to_string()),
                peer_id: req.caller_peer.to_string(),
                caller_kind: req.caller_kind,
                action: "rpc_allow_t0".to_string(),
                method: req.method.to_string(),
                risk_tier: cls.tier,
                canonical_args_sha256: args_sha,
                raw_preview: preview,
                decision: "allowed".to_string(),
                allowed: true,
                error_code: None,
            })?;
            return Ok(GatePermit::AllowedT0 {
                tier: cls.tier,
                audit_anchor: anchor,
            });
        }

        // Local T1 operations may honor explicit local auto_approve configuration. Remote,
        // unverified, T2, and T3 calls are never eligible (see `effective_auto_approve`).
        if effective_auto_approve(req.local_auto_approve, req.caller_kind, cls.tier) {
            let anchor = self.record_audit_checked(AuditRecordV2Input {
                trace_id: req.trace_id.to_string(),
                request_id: req.request_id.to_string(),
                task_id: Some(req.task_id.to_string()),
                peer_id: req.caller_peer.to_string(),
                caller_kind: req.caller_kind,
                action: "rpc_auto_approve_t1".to_string(),
                method: req.method.to_string(),
                risk_tier: cls.tier,
                canonical_args_sha256: args_sha,
                raw_preview: preview,
                decision: "auto_approved_local_t1".to_string(),
                allowed: true,
                error_code: None,
            })?;
            return Ok(GatePermit::AutoApproved {
                tier: cls.tier,
                audit_anchor: anchor,
            });
        }

        // Ticket provided: verify and atomically consume.
        if let Some(ticket) = req.approval_ticket {
            let ev = {
                let _op = self.op_lock.lock().map_err(|_| {
                    GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
                })?;
                self.consume_ticket_inner(
                    ticket,
                    req.caller_peer,
                    req.method,
                    &args_sha,
                    cls.tier,
                    req.request_id,
                    req.task_id,
                    req.trace_id,
                    req.caller_kind,
                )?
            };
            let anchor = self.audit_sink.tail_anchor(&ev.trace_id);
            return Ok(GatePermit::TicketConsumed {
                ticket_id: ticket.ticket_id.clone(),
                tier: cls.tier,
                audit_anchor: anchor,
            });
        }

        // Remote callers are never handed a signed ticket (0x1D withholds it). Once the Host has
        // approved their challenge, the identical request is executed by consuming the ticket the
        // Host still holds, strictly bound to peer, method, canonical args, tier, request, and
        // task. Any other retry falls through and raises a fresh challenge.
        if req.caller_kind == CallerKind::RemotePeer {
            // Lookup and consumption share one `op_lock` critical section so no concurrent
            // settle/cancel can slip between finding the Host-held ticket and consuming it.
            let consumed = {
                let _op = self.op_lock.lock().map_err(|_| {
                    GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
                })?;
                let bound_ticket = {
                    let st = self.state.lock().map_err(|_| {
                        GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
                    })?;
                    st.issued_tickets
                        .values()
                        .find(|rec| {
                            ticket_matches_request(
                                &rec.ticket,
                                req.caller_peer,
                                req.method,
                                &args_sha,
                                cls.tier,
                                req.request_id,
                                req.task_id,
                            )
                        })
                        .map(|rec| rec.ticket.clone())
                };
                bound_ticket.map(|ticket| {
                    self.consume_ticket_inner(
                        &ticket,
                        req.caller_peer,
                        req.method,
                        &args_sha,
                        cls.tier,
                        req.request_id,
                        req.task_id,
                        req.trace_id,
                        req.caller_kind,
                    )
                    .map(|ev| (ticket, ev))
                })
            };
            if let Some((ticket, ev)) = consumed.transpose()? {
                let anchor = self.audit_sink.tail_anchor(&ev.trace_id);
                return Ok(GatePermit::TicketConsumed {
                    ticket_id: ticket.ticket_id.clone(),
                    tier: cls.tier,
                    audit_anchor: anchor,
                });
            }
        }

        // No ticket supplied: enqueue a pending HITL challenge and return -32005 with zero side effects.
        let challenge = self.create_challenge(&req, cls.tier, args_sha, preview)?;
        let anchor = self.audit_sink.tail_anchor(&challenge.trace_id);
        Err(GateError::new(
            HitlErrorCode::ApprovalRequired,
            format!(
                "HITL approval required for {} ({})",
                req.method,
                cls.tier.as_str()
            ),
        )
        .with_challenge(challenge)
        .with_anchor(anchor))
    }

    fn create_challenge(
        &self,
        req: &GateRequest<'_>,
        tier: RiskTier,
        args_sha: String,
        preview: String,
    ) -> Result<ApprovalChallenge, GateError> {
        let _op = self.op_lock.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        let now_ms = self.now_ms();
        let ttl_ms = tier
            .approval_ttl_ms()
            .unwrap_or(aether_protocol::approval::APPROVAL_TTL_T1_T2_MS);

        // Snapshot and release the state lock before any audit I/O. `op_lock` serializes
        // mutating gate operations so the queue checks remain authoritative on re-lock.
        let expired = {
            let mut st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            Self::sweep_expired_locked(&mut st, now_ms)
        };
        self.audit_expired_events(expired);

        let queue_full = {
            let st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            if st.pending_by_task.contains_key(req.task_id) {
                return Err(GateError::new(
                    HitlErrorCode::ApprovalBypassRejected,
                    format!(
                        "task '{}' already has a pending approval challenge",
                        req.task_id
                    ),
                ));
            }
            st.pending_fifo.len() >= self.max_pending
        };
        if queue_full {
            let _ = self.record_lifecycle_audit(AuditRecordV2Input {
                trace_id: req.trace_id.to_string(),
                request_id: req.request_id.to_string(),
                task_id: Some(req.task_id.to_string()),
                peer_id: req.caller_peer.to_string(),
                caller_kind: req.caller_kind,
                action: "approval_queue_full".to_string(),
                method: req.method.to_string(),
                risk_tier: tier,
                canonical_args_sha256: args_sha,
                raw_preview: preview,
                decision: "queue_full_rejected".to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalRequired.code()),
            });
            return Err(GateError::new(
                HitlErrorCode::ApprovalRequired,
                format!(
                    "pending approval queue full (max {} per device)",
                    self.max_pending
                ),
            ));
        }

        let challenge_id = format!("chl_{}", self.random_hex(12)?);
        let challenge = ApprovalChallenge {
            challenge_id: challenge_id.clone(),
            request_id: req.request_id.to_string(),
            task_id: req.task_id.to_string(),
            trace_id: req.trace_id.to_string(),
            device_id: self.device_id.clone(),
            caller_peer: req.caller_peer.to_string(),
            caller_kind: req.caller_kind,
            method: req.method.to_string(),
            risk_tier: tier,
            canonical_args_sha256: args_sha.clone(),
            args_preview: preview.clone(),
            requires_physical_confirm: tier.requires_physical_confirm(),
            issued_at_unix_ms: now_ms,
            expires_at_unix_ms: now_ms.saturating_add(ttl_ms),
            state: ApprovalState::Pending,
        };

        // Fail-closed audit BEFORE enqueue. On failure nothing is inserted into the queue.
        self.record_audit_checked(AuditRecordV2Input {
            trace_id: req.trace_id.to_string(),
            request_id: req.request_id.to_string(),
            task_id: Some(req.task_id.to_string()),
            peer_id: req.caller_peer.to_string(),
            caller_kind: req.caller_kind,
            action: "approval_challenge".to_string(),
            method: req.method.to_string(),
            risk_tier: tier,
            canonical_args_sha256: args_sha,
            raw_preview: preview,
            decision: "approval_required".to_string(),
            allowed: false,
            error_code: Some(HitlErrorCode::ApprovalRequired.code()),
        })?;

        let mut st = self.state.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        st.pending_fifo.push_back(challenge_id.clone());
        st.pending_by_task
            .insert(challenge.task_id.clone(), challenge_id.clone());
        st.pending_by_id.insert(
            challenge_id,
            ChallengeRecord {
                challenge: challenge.clone(),
                caller_kind: req.caller_kind,
            },
        );
        Ok(challenge)
    }

    /// Process a human decision against a pending challenge on behalf of a trusted local caller.
    /// Enforces state machine transitions, TTL expiration, physical confirmation for T2/T3,
    /// strict `ApproveOnce`, and fail-closed audit logging.
    pub fn decide(
        &self,
        decision: ApprovalDecisionPayload,
    ) -> Result<ApprovalStatusEvent, GateError> {
        self.decide_for_peer(decision, "local")
    }

    /// Process an approval decision bound to `caller_peer`. Remote peers may only act on
    /// challenges they own; non-owner attempts are rejected with `-32011` and audited without
    /// modifying challenge state.
    pub fn decide_for_peer(
        &self,
        decision: ApprovalDecisionPayload,
        caller_peer: &str,
    ) -> Result<ApprovalStatusEvent, GateError> {
        let _op = self.op_lock.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        let now_ms = self.now_ms();
        let expired = {
            let mut st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            Self::sweep_expired_locked(&mut st, now_ms)
        };
        self.audit_expired_events(expired);

        // OKR6: a remote peer, even the challenge owner, may only Deny or Cancel and can never
        // claim a physical confirmation. This is decided before the ownership lookup so every
        // remote approval attempt gets the same public error (-32011) and message, regardless of
        // whether the challenge is unknown, someone else's, the caller's own, signed, or already
        // consumed. The lookup below only enriches the internal audit record.
        let remote_forbidden = if self.caller_is_local(caller_peer) {
            None
        } else {
            remote_decision_rejection(&decision)
        };
        if let Some(reason) = remote_forbidden {
            let audit_challenge = {
                let st = self.state.lock().map_err(|_| {
                    GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
                })?;
                st.pending_by_id
                    .get(&decision.challenge_id)
                    .map(|live| live.challenge.clone())
                    .or_else(|| {
                        st.issued_tickets
                            .values()
                            .find(|rec| rec.challenge.challenge_id == decision.challenge_id)
                            .map(|rec| rec.challenge.clone())
                    })
            };
            // Unknown challenge ids carry no method/tier; the record keeps the decision data and
            // the conservative T2 tier so a broken sink still fails closed.
            let (trace_id, request_id, task_id, method, risk_tier, args_sha) = match audit_challenge
            {
                Some(ch) => (
                    ch.trace_id,
                    ch.request_id,
                    Some(ch.task_id),
                    ch.method,
                    ch.risk_tier,
                    ch.canonical_args_sha256,
                ),
                None => (
                    String::new(),
                    decision.request_id.clone(),
                    None,
                    "approval_decision".to_string(),
                    RiskTier::T2RemoteControl,
                    String::new(),
                ),
            };
            let _ = self.record_lifecycle_audit(AuditRecordV2Input {
                trace_id,
                request_id,
                task_id,
                peer_id: caller_peer.to_string(),
                caller_kind: CallerKind::RemotePeer,
                action: "approval_decision_rejected".to_string(),
                method,
                risk_tier,
                canonical_args_sha256: args_sha,
                raw_preview: format!(
                    "challenge={} mode={:?} channel={:?} reason={reason}",
                    decision.challenge_id, decision.mode, decision.channel
                ),
                decision: reason.to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
            });
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "remote peer may only deny or cancel without physical confirmation",
            ));
        }
        let mut decision_snapshot = None;
        let mut challenge_exists = false;
        let mut owner_mismatch_snapshot = None;
        let mut is_queue_front = false;
        let snapshot_st = self.state.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        let front_id = snapshot_st.pending_fifo.front().cloned();
        if let Some(live) = snapshot_st.pending_by_id.get(&decision.challenge_id) {
            challenge_exists = true;
            if !self.caller_is_owner(&live.challenge.caller_peer, caller_peer) {
                owner_mismatch_snapshot = Some(live.challenge.clone());
            } else {
                is_queue_front = front_id.as_deref() == Some(decision.challenge_id.as_str());
                if live.challenge.request_id == decision.request_id {
                    decision_snapshot = Some(live.clone());
                }
            }
        }
        drop(snapshot_st);
        if let Some(ch) = owner_mismatch_snapshot {
            let _ = self.record_lifecycle_audit(AuditRecordV2Input {
                trace_id: ch.trace_id,
                request_id: ch.request_id,
                task_id: Some(ch.task_id),
                peer_id: caller_peer.to_string(),
                caller_kind: self.caller_kind_for_peer_id(caller_peer),
                action: "approval_decision_rejected".to_string(),
                method: ch.method,
                risk_tier: ch.risk_tier,
                canonical_args_sha256: ch.canonical_args_sha256,
                raw_preview: format!(
                    "challenge={} mode={:?} reason=non_owner_rejected",
                    decision.challenge_id, decision.mode
                ),
                decision: "non_owner_rejected".to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
            });
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "caller peer is not the owner of this approval challenge",
            ));
        }
        let Some(rec) = decision_snapshot else {
            if !challenge_exists {
                return Err(GateError::new(
                    HitlErrorCode::ApprovalExpired,
                    "approval challenge not found or expired",
                ));
            }
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "decision challenge changed or request_id mismatch",
            ));
        };
        if !is_queue_front {
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "approval decisions must follow strict FIFO order",
            ));
        }

        if rec.challenge.request_id != decision.request_id {
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "decision request_id does not match challenge",
            ));
        }

        if now_ms >= rec.challenge.expires_at_unix_ms {
            let audit_res = self.record_audit_checked(AuditRecordV2Input {
                trace_id: rec.challenge.trace_id.clone(),
                request_id: rec.challenge.request_id.clone(),
                task_id: Some(rec.challenge.task_id.clone()),
                peer_id: rec.challenge.caller_peer.clone(),
                caller_kind: rec.caller_kind,
                action: "approval_expired".to_string(),
                method: rec.challenge.method.clone(),
                risk_tier: rec.challenge.risk_tier,
                canonical_args_sha256: rec.challenge.canonical_args_sha256.clone(),
                raw_preview: rec.challenge.args_preview.clone(),
                decision: "expired".to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalExpired.code()),
            });
            if let Err(err) = audit_res {
                if rec.challenge.risk_tier.audit_fail_closed() {
                    return Err(err);
                }
            }
            let mut st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            if let Some(mut expired) = Self::remove_pending_locked(&mut st, &decision.challenge_id)
            {
                expired.challenge.state = ApprovalState::Expired;
            }
            return Err(GateError::new(
                HitlErrorCode::ApprovalExpired,
                "approval challenge expired",
            ));
        }

        let target_state = match decision.mode {
            ApprovalMode::ApproveOnce => ApprovalState::Approved,
            ApprovalMode::Deny => ApprovalState::Denied,
            ApprovalMode::Cancel => ApprovalState::Canceled,
            ApprovalMode::Timeout | ApprovalMode::Expire => ApprovalState::Expired,
        };
        if !rec.challenge.state.can_transition_to(target_state) {
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                format!(
                    "illegal approval state transition {:?} -> {:?}",
                    rec.challenge.state, target_state
                ),
            ));
        }

        // Voice is strictly hint-only and MUST NEVER approve any operation. T2/T3 require
        // explicit physical confirmation; T1 may be approved by a trusted local UI gesture.
        let voice_only = decision.mode == ApprovalMode::ApproveOnce
            && decision.channel == ConfirmationChannel::VoiceHintOnly;
        let missing_physical = decision.mode == ApprovalMode::ApproveOnce
            && rec.challenge.risk_tier.requires_physical_confirm()
            && decision.channel != ConfirmationChannel::PhysicalConfirm;
        if voice_only || missing_physical {
            let ch = rec.challenge.clone();
            let ck = rec.caller_kind;
            self.record_audit_checked(AuditRecordV2Input {
                trace_id: ch.trace_id,
                request_id: ch.request_id,
                task_id: Some(ch.task_id),
                peer_id: ch.caller_peer,
                caller_kind: ck,
                action: "approval_bypass_attempt".to_string(),
                method: ch.method,
                risk_tier: ch.risk_tier,
                canonical_args_sha256: ch.canonical_args_sha256,
                raw_preview: ch.args_preview,
                decision: "voice_hint_rejected".to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
            })
            .or_else(|err| {
                if ch.risk_tier.audit_fail_closed() {
                    Err(err)
                } else {
                    Ok(None)
                }
            })?;
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                if voice_only {
                    "voice hint is not an approval; explicit confirmation is required"
                } else {
                    "T2/T3 approval requires explicit physical confirmation"
                },
            ));
        }

        let ch_snapshot = rec.challenge.clone();
        let caller_kind = rec.caller_kind;

        {
            let st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            let Some(live) = st.pending_by_id.get(&decision.challenge_id) else {
                return Err(GateError::new(
                    HitlErrorCode::ApprovalExpired,
                    "approval challenge already settled or expired",
                ));
            };
            if live.challenge.request_id != decision.request_id
                || live.challenge.state != rec.challenge.state
            {
                return Err(GateError::new(
                    HitlErrorCode::ApprovalBypassRejected,
                    "approval challenge changed concurrently",
                ));
            }
        }

        // Audit decision fail-closed BEFORE minting ticket or mutating queue state for T2/T3!
        let (decision_label, allowed, err_code) = match target_state {
            ApprovalState::Approved => ("approved_once", true, None),
            ApprovalState::Denied => ("denied", false, Some(HitlErrorCode::ApprovalDenied.code())),
            ApprovalState::Canceled => (
                "canceled",
                false,
                Some(HitlErrorCode::RequestCanceledOrTimedOut.code()),
            ),
            ApprovalState::Expired => (
                "expired",
                false,
                Some(HitlErrorCode::ApprovalExpired.code()),
            ),
            _ => (
                "rejected",
                false,
                Some(HitlErrorCode::ApprovalBypassRejected.code()),
            ),
        };
        let _anchor = self.record_audit_checked(AuditRecordV2Input {
            trace_id: ch_snapshot.trace_id.clone(),
            request_id: ch_snapshot.request_id.clone(),
            task_id: Some(ch_snapshot.task_id.clone()),
            peer_id: ch_snapshot.caller_peer.clone(),
            caller_kind,
            action: "approval_decision".to_string(),
            method: ch_snapshot.method.clone(),
            risk_tier: ch_snapshot.risk_tier,
            canonical_args_sha256: ch_snapshot.canonical_args_sha256.clone(),
            raw_preview: format!(
                "approver={} channel={:?} mode={:?}",
                decision.approver_id, decision.channel, decision.mode
            ),
            decision: decision_label.to_string(),
            allowed,
            error_code: err_code,
        })?;

        let ticket = if target_state == ApprovalState::Approved {
            // Defense in depth: never mint an approval ticket whose channel cannot satisfy the
            // risk tier's confirmation requirement.
            if ch_snapshot.risk_tier.requires_physical_confirm()
                && decision.channel != ConfirmationChannel::PhysicalConfirm
            {
                return Err(GateError::new(
                    HitlErrorCode::ApprovalBypassRejected,
                    "T2/T3 approval ticket requires physical confirmation",
                ));
            }
            let mut t = ApprovalTicket {
                ticket_id: format!("tkt_{}", self.random_hex(12)?),
                challenge_id: ch_snapshot.challenge_id.clone(),
                request_id: ch_snapshot.request_id.clone(),
                task_id: ch_snapshot.task_id.clone(),
                caller_peer: ch_snapshot.caller_peer.clone(),
                method: ch_snapshot.method.clone(),
                risk_tier: ch_snapshot.risk_tier,
                canonical_args_sha256: ch_snapshot.canonical_args_sha256.clone(),
                channel: decision.channel,
                mode: ApprovalMode::ApproveOnce,
                issued_at_unix_ms: now_ms,
                expires_at_unix_ms: now_ms.saturating_add(APPROVAL_GRANT_TTL_MS),
                nonce: self.random_hex(16)?,
                signature_hex: String::new(),
            };
            t.signature_hex = self.sign_ticket(&t);
            Some(t)
        } else {
            None
        };

        let mut st = self.state.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        let Some(mut removed) = Self::remove_pending_locked(&mut st, &decision.challenge_id) else {
            return Err(GateError::new(
                HitlErrorCode::ApprovalExpired,
                "approval challenge already settled or expired",
            ));
        };
        removed.challenge.state = target_state;
        if let Some(t) = &ticket {
            st.issued_tickets.insert(
                t.ticket_id.clone(),
                IssuedTicketRecord {
                    challenge: removed.challenge.clone(),
                    ticket: t.clone(),
                },
            );
        }

        Ok(ApprovalStatusEvent {
            challenge_id: removed.challenge.challenge_id,
            request_id: removed.challenge.request_id,
            task_id: removed.challenge.task_id,
            trace_id: removed.challenge.trace_id,
            state: target_state,
            ticket,
            error_code: err_code,
            message: decision.reason,
            updated_at_unix_ms: now_ms,
        })
    }

    /// Atomically verify and consume a single-use `ApprovalTicket`.
    /// Rejects forged signatures, replays, cross-peer reuse, method swap, argument hash mismatch,
    /// wrong confirmation channel, and expired tickets.
    pub fn consume_ticket(
        &self,
        ticket: &ApprovalTicket,
        expected_caller_peer: &str,
        expected_method: &str,
        expected_canonical_args_sha256: &str,
        expected_tier: RiskTier,
    ) -> Result<ApprovalStatusEvent, GateError> {
        self.consume_ticket_bound(
            ticket,
            expected_caller_peer,
            expected_method,
            expected_canonical_args_sha256,
            expected_tier,
            &ticket.request_id,
            &ticket.task_id,
        )
    }

    /// Atomically verify and consume a single-use ticket bound to an exact request/task.
    // reason: keeps explicit ticket-binding fields flat across call sites to prevent accidental mismatch
    #[allow(clippy::too_many_arguments)]
    pub fn consume_ticket_bound(
        &self,
        ticket: &ApprovalTicket,
        expected_caller_peer: &str,
        expected_method: &str,
        expected_canonical_args_sha256: &str,
        expected_tier: RiskTier,
        expected_request_id: &str,
        expected_task_id: &str,
    ) -> Result<ApprovalStatusEvent, GateError> {
        let caller_kind = if expected_caller_peer == "local" {
            CallerKind::LocalUser
        } else {
            CallerKind::RemotePeer
        };
        self.consume_ticket_bound_kind(
            ticket,
            expected_caller_peer,
            expected_method,
            expected_canonical_args_sha256,
            expected_tier,
            expected_request_id,
            expected_task_id,
            caller_kind,
        )
    }

    /// Atomically verify and consume a single-use ticket bound to caller kind, exact request,
    /// task, method, risk tier, and canonical argument hash.
    // reason: keeps explicit caller_kind and ticket-binding parameters flat across call sites
    #[allow(clippy::too_many_arguments)]
    pub fn consume_ticket_bound_kind(
        &self,
        ticket: &ApprovalTicket,
        expected_caller_peer: &str,
        expected_method: &str,
        expected_canonical_args_sha256: &str,
        expected_tier: RiskTier,
        expected_request_id: &str,
        expected_task_id: &str,
        caller_kind: CallerKind,
    ) -> Result<ApprovalStatusEvent, GateError> {
        let _op = self.op_lock.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        self.consume_ticket_inner(
            ticket,
            expected_caller_peer,
            expected_method,
            expected_canonical_args_sha256,
            expected_tier,
            expected_request_id,
            expected_task_id,
            "",
            caller_kind,
        )
    }

    // reason: internal ticket verification helper taking explicit bound context fields
    #[allow(clippy::too_many_arguments)]
    fn consume_ticket_inner(
        &self,
        ticket: &ApprovalTicket,
        expected_caller_peer: &str,
        expected_method: &str,
        expected_canonical_args_sha256: &str,
        expected_tier: RiskTier,
        expected_request_id: &str,
        expected_task_id: &str,
        trace_id: &str,
        caller_kind: CallerKind,
    ) -> Result<ApprovalStatusEvent, GateError> {
        let now_ms = self.now_ms();
        // Capture the ticket record BEFORE sweeping expired entries. Otherwise a just-expired
        // ticket disappears from `issued_tickets` and is indistinguishable from an unknown or
        // forged ticket, returning -32011 instead of the canonical -32007 ApprovalExpired.
        let pre_sweep = {
            let st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            (
                st.consumed_nonces.contains(&ticket.nonce),
                st.issued_tickets.get(&ticket.ticket_id).cloned(),
            )
        };
        let expired = {
            let Ok(mut st) = self.state.lock() else {
                return Err(GateError::new(
                    HitlErrorCode::UpstreamOrCallbackError,
                    "gate lock poisoned",
                ));
            };
            Self::sweep_expired_locked(&mut st, now_ms)
        };
        self.audit_expired_events(expired);
        let expected_sig = self.sign_ticket(ticket);
        if ticket.mode != ApprovalMode::ApproveOnce
            || !constant_time_eq_hex(&ticket.signature_hex, &expected_sig)
        {
            return self.reject_bypass(
                ticket,
                expected_caller_peer,
                expected_method,
                expected_canonical_args_sha256,
                expected_tier,
                expected_request_id,
                expected_task_id,
                trace_id,
                caller_kind,
                "forged or invalid ticket signature/mode",
            );
        }

        if ticket.caller_peer != expected_caller_peer
            || ticket.method != expected_method
            || ticket.canonical_args_sha256 != expected_canonical_args_sha256
            || ticket.risk_tier != expected_tier
            || ticket.request_id != expected_request_id
            || ticket.task_id != expected_task_id
        {
            return self.reject_bypass(
                ticket,
                expected_caller_peer,
                expected_method,
                expected_canonical_args_sha256,
                expected_tier,
                expected_request_id,
                expected_task_id,
                trace_id,
                caller_kind,
                "ticket binding mismatch (peer, method, args hash, tier, request, or task)",
            );
        }

        if expected_tier.requires_physical_confirm()
            && ticket.channel != ConfirmationChannel::PhysicalConfirm
        {
            return self.reject_bypass(
                ticket,
                expected_caller_peer,
                expected_method,
                expected_canonical_args_sha256,
                expected_tier,
                expected_request_id,
                expected_task_id,
                trace_id,
                caller_kind,
                "ticket missing required physical confirmation channel",
            );
        }

        if pre_sweep.0 {
            return self.reject_bypass(
                ticket,
                expected_caller_peer,
                expected_method,
                expected_canonical_args_sha256,
                expected_tier,
                expected_request_id,
                expected_task_id,
                trace_id,
                caller_kind,
                "ticket replay detected (nonce already consumed)",
            );
        }
        let Some(rec) = pre_sweep.1 else {
            return self.reject_bypass(
                ticket,
                expected_caller_peer,
                expected_method,
                expected_canonical_args_sha256,
                expected_tier,
                expected_request_id,
                expected_task_id,
                trace_id,
                caller_kind,
                "ticket unknown, revoked, or already consumed",
            );
        };
        // The record may have been swept out of `issued_tickets` above. Preserve the canonical
        // expiry result whenever the captured grant is past its TTL.
        if now_ms >= rec.ticket.expires_at_unix_ms || now_ms >= ticket.expires_at_unix_ms {
            let audit_res = self.record_audit_checked(AuditRecordV2Input {
                trace_id: rec.challenge.trace_id.clone(),
                request_id: rec.challenge.request_id.clone(),
                task_id: Some(rec.challenge.task_id.clone()),
                peer_id: expected_caller_peer.to_string(),
                caller_kind: rec.challenge.caller_kind,
                action: "ticket_expired".to_string(),
                method: expected_method.to_string(),
                risk_tier: expected_tier,
                canonical_args_sha256: expected_canonical_args_sha256.to_string(),
                raw_preview: format!("ticket={}", ticket.ticket_id),
                decision: "expired".to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::ApprovalExpired.code()),
            });
            if let Err(err) = audit_res {
                if expected_tier.audit_fail_closed() {
                    return Err(err);
                }
            }
            let mut st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            if let Some(mut expired) = st.issued_tickets.remove(&ticket.ticket_id) {
                expired.challenge.state = ApprovalState::Expired;
            }
            return Err(GateError::new(
                HitlErrorCode::ApprovalExpired,
                "approval grant ticket expired (grant_ttl_ms=15s)",
            ));
        }

        if !rec
            .challenge
            .state
            .can_transition_to(ApprovalState::Consumed)
        {
            return self.reject_bypass(
                ticket,
                expected_caller_peer,
                expected_method,
                expected_canonical_args_sha256,
                expected_tier,
                expected_request_id,
                expected_task_id,
                trace_id,
                caller_kind,
                "illegal state transition to Consumed",
            );
        }

        let ch_snapshot = rec.challenge.clone();

        // Fail-closed audit check BEFORE consuming/executing T2/T3.
        self.record_audit_checked(AuditRecordV2Input {
            trace_id: ch_snapshot.trace_id.clone(),
            request_id: ch_snapshot.request_id.clone(),
            task_id: Some(ch_snapshot.task_id.clone()),
            peer_id: expected_caller_peer.to_string(),
            caller_kind: ch_snapshot.caller_kind,
            action: "ticket_consume".to_string(),
            method: expected_method.to_string(),
            risk_tier: expected_tier,
            canonical_args_sha256: expected_canonical_args_sha256.to_string(),
            raw_preview: format!("ticket={}", ticket.ticket_id),
            decision: "consumed".to_string(),
            allowed: true,
            error_code: None,
        })?;

        let mut st = self.state.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        let Some(mut removed) = st.issued_tickets.remove(&ticket.ticket_id) else {
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "concurrent ticket consumption rejected",
            ));
        };
        if !st.consumed_nonces.insert(removed.ticket.nonce.clone()) {
            return Err(GateError::new(
                HitlErrorCode::ApprovalBypassRejected,
                "concurrent nonce replay rejected",
            ));
        }
        st.consumed_nonce_order
            .push_back(removed.ticket.nonce.clone());
        while st.consumed_nonce_order.len() > MAX_CONSUMED_NONCE_HISTORY {
            if let Some(oldest) = st.consumed_nonce_order.pop_front() {
                st.consumed_nonces.remove(&oldest);
            }
        }
        removed.challenge.state = ApprovalState::Consumed;

        Ok(ApprovalStatusEvent {
            challenge_id: removed.challenge.challenge_id,
            request_id: removed.challenge.request_id,
            task_id: removed.challenge.task_id,
            trace_id: removed.challenge.trace_id,
            state: ApprovalState::Consumed,
            ticket: None,
            error_code: None,
            message: Some("approval ticket consumed once".to_string()),
            updated_at_unix_ms: now_ms,
        })
    }

    // reason: internal audit helper logging explicit ticket-binding context fields on bypass rejection
    #[allow(clippy::too_many_arguments)]
    fn reject_bypass(
        &self,
        ticket: &ApprovalTicket,
        caller_peer: &str,
        method: &str,
        args_sha: &str,
        tier: RiskTier,
        request_id: &str,
        task_id: &str,
        trace_id: &str,
        caller_kind: CallerKind,
        reason: &str,
    ) -> Result<ApprovalStatusEvent, GateError> {
        let audit_res = self.record_audit_checked(AuditRecordV2Input {
            trace_id: trace_id.to_string(),
            request_id: if request_id.is_empty() {
                ticket.request_id.clone()
            } else {
                request_id.to_string()
            },
            task_id: Some(if task_id.is_empty() {
                ticket.task_id.clone()
            } else {
                task_id.to_string()
            }),
            peer_id: caller_peer.to_string(),
            caller_kind,
            action: "ticket_bypass_rejected".to_string(),
            method: method.to_string(),
            risk_tier: tier,
            canonical_args_sha256: args_sha.to_string(),
            raw_preview: format!("ticket={} reason={reason}", ticket.ticket_id),
            decision: "bypass_rejected".to_string(),
            allowed: false,
            error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
        });
        if let Err(err) = audit_res {
            if tier.audit_fail_closed() {
                return Err(err);
            }
        }
        Err(GateError::new(
            HitlErrorCode::ApprovalBypassRejected,
            reason,
        ))
    }

    /// Cancel any pending challenge or unconsumed approved ticket associated with `task_id`.
    /// Guarantees cleanup with zero leaked queue/map entries.
    pub fn cancel_by_task(&self, task_id: &str) -> Option<ApprovalStatusEvent> {
        let _op = self.op_lock.lock().ok()?;
        let now_ms = self.now_ms();
        let canceled = {
            let mut st = self.state.lock().ok()?;
            let mut events = Vec::new();
            let pending_ids: Vec<String> = st
                .pending_by_id
                .iter()
                .filter(|(_, r)| r.challenge.task_id == task_id)
                .map(|(id, _)| id.clone())
                .collect();
            for cid in pending_ids {
                if let Some(mut r) = Self::remove_pending_locked(&mut st, &cid) {
                    r.challenge.state = ApprovalState::Canceled;
                    events.push((r.challenge, r.caller_kind));
                }
            }
            let ticket_ids: Vec<String> = st
                .issued_tickets
                .iter()
                .filter(|(_, r)| r.challenge.task_id == task_id)
                .map(|(id, _)| id.clone())
                .collect();
            for tid in ticket_ids {
                if let Some(mut r) = st.issued_tickets.remove(&tid) {
                    let caller_kind = r.challenge.caller_kind;
                    r.challenge.state = ApprovalState::Canceled;
                    events.push((r.challenge, caller_kind));
                }
            }
            events
        };

        if canceled.is_empty() {
            return None;
        }
        // Fail-safe cancellation: always disarm pending challenges and unconsumed tickets so a
        // full/broken audit sink can never keep a live approval grant alive. Any T2/T3 audit
        // failure is counted, logged, and surfaced as -32008 on the returned status event.
        let mut t2_t3_audit_err: Option<(HitlErrorCode, String)> = None;
        for (ch, caller_kind) in &canceled {
            let err = self.record_lifecycle_audit(AuditRecordV2Input {
                trace_id: ch.trace_id.clone(),
                request_id: ch.request_id.clone(),
                task_id: Some(ch.task_id.clone()),
                peer_id: ch.caller_peer.clone(),
                caller_kind: *caller_kind,
                action: "approval_cancel".to_string(),
                method: ch.method.clone(),
                risk_tier: ch.risk_tier,
                canonical_args_sha256: ch.canonical_args_sha256.clone(),
                raw_preview: ch.args_preview.clone(),
                decision: "canceled".to_string(),
                allowed: false,
                error_code: Some(HitlErrorCode::RequestCanceledOrTimedOut.code()),
            });
            if err.is_some() && ch.risk_tier.audit_fail_closed() && t2_t3_audit_err.is_none() {
                t2_t3_audit_err = err;
            }
        }
        let (ch, _) = canceled.into_iter().next()?;
        let (error_code, message) = match t2_t3_audit_err {
            Some((code, msg)) => (
                Some(code.code()),
                Some(format!(
                    "approval canceled due to task cancellation (audit sink unavailable: {msg})"
                )),
            ),
            None => (
                Some(HitlErrorCode::RequestCanceledOrTimedOut.code()),
                Some("approval canceled due to task cancellation".to_string()),
            ),
        };

        Some(ApprovalStatusEvent {
            challenge_id: ch.challenge_id,
            request_id: ch.request_id,
            task_id: ch.task_id,
            trace_id: ch.trace_id,
            state: ApprovalState::Canceled,
            ticket: None,
            error_code,
            message,
            updated_at_unix_ms: now_ms,
        })
    }

    /// Query a challenge's current state on behalf of a trusted local caller.
    /// Never returns raw args.
    pub fn query_status(
        &self,
        challenge_id: &str,
        request_id: &str,
    ) -> Option<ApprovalStatusEvent> {
        self.query_status_for_peer(challenge_id, request_id, "local")
            .ok()
    }

    /// Query a challenge's current state bound to `caller_peer`.
    /// Only the owning peer (or trusted local host) may inspect the challenge; all other peers
    /// are rejected with `-32011` and audited. The signed ticket is released to the local Host
    /// only: a remote owner sees `Approved` with `ticket == None`, and the withheld release is
    /// audited.
    pub fn query_status_for_peer(
        &self,
        challenge_id: &str,
        request_id: &str,
        caller_peer: &str,
    ) -> Result<ApprovalStatusEvent, GateError> {
        let _op = self.op_lock.lock().map_err(|_| {
            GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
        })?;
        let now_ms = self.now_ms();
        let expired = {
            let mut st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            Self::sweep_expired_locked(&mut st, now_ms)
        };
        self.audit_expired_events(expired);

        enum Lookup {
            NotFound,
            NonOwner(Box<ApprovalChallenge>),
            Found {
                event: Box<ApprovalStatusEvent>,
                /// Ticket existed but the caller is remote: state only, never the signature.
                withheld_for: Option<Box<ApprovalChallenge>>,
            },
        }

        let lookup = {
            let st = self.state.lock().map_err(|_| {
                GateError::new(HitlErrorCode::UpstreamOrCallbackError, "gate lock poisoned")
            })?;
            if let Some(rec) = st.pending_by_id.get(challenge_id) {
                if !self.caller_is_owner(&rec.challenge.caller_peer, caller_peer) {
                    Lookup::NonOwner(Box::new(rec.challenge.clone()))
                } else if !request_id.is_empty() && rec.challenge.request_id != request_id {
                    Lookup::NotFound
                } else {
                    Lookup::Found {
                        event: Box::new(ApprovalStatusEvent {
                            challenge_id: rec.challenge.challenge_id.clone(),
                            request_id: rec.challenge.request_id.clone(),
                            task_id: rec.challenge.task_id.clone(),
                            trace_id: rec.challenge.trace_id.clone(),
                            state: ApprovalState::Pending,
                            ticket: None,
                            error_code: None,
                            message: None,
                            updated_at_unix_ms: now_ms,
                        }),
                        withheld_for: None,
                    }
                }
            } else if let Some(rec) = st
                .issued_tickets
                .values()
                .find(|r| r.ticket.challenge_id == challenge_id)
            {
                if !self.caller_is_owner(&rec.challenge.caller_peer, caller_peer) {
                    Lookup::NonOwner(Box::new(rec.challenge.clone()))
                } else if !request_id.is_empty() && rec.ticket.request_id != request_id {
                    Lookup::NotFound
                } else {
                    let is_local = self.caller_is_local(caller_peer);
                    Lookup::Found {
                        event: Box::new(ApprovalStatusEvent {
                            challenge_id: rec.challenge.challenge_id.clone(),
                            request_id: rec.challenge.request_id.clone(),
                            task_id: rec.challenge.task_id.clone(),
                            trace_id: rec.challenge.trace_id.clone(),
                            state: ApprovalState::Approved,
                            ticket: is_local.then(|| rec.ticket.clone()),
                            error_code: None,
                            message: (!is_local).then(|| {
                                "approval ticket is issued only to the local host".to_string()
                            }),
                            updated_at_unix_ms: now_ms,
                        }),
                        withheld_for: (!is_local).then(|| Box::new(rec.challenge.clone())),
                    }
                }
            } else {
                Lookup::NotFound
            }
        };

        match lookup {
            Lookup::Found {
                event,
                withheld_for,
            } => {
                if let Some(ch) = withheld_for {
                    let _ = self.record_lifecycle_audit(AuditRecordV2Input {
                        trace_id: ch.trace_id,
                        request_id: ch.request_id,
                        task_id: Some(ch.task_id),
                        peer_id: caller_peer.to_string(),
                        caller_kind: CallerKind::RemotePeer,
                        action: "approval_ticket_withheld".to_string(),
                        method: ch.method,
                        risk_tier: ch.risk_tier,
                        canonical_args_sha256: ch.canonical_args_sha256,
                        raw_preview: format!(
                            "challenge={challenge_id} reason=ticket_withheld_remote_peer"
                        ),
                        decision: "ticket_withheld_remote_peer".to_string(),
                        allowed: false,
                        error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
                    });
                }
                Ok(*event)
            }
            Lookup::NotFound => Err(GateError::new(
                HitlErrorCode::ApprovalExpired,
                "approval challenge not found or expired",
            )),
            Lookup::NonOwner(ch) => {
                let _ = self.record_lifecycle_audit(AuditRecordV2Input {
                    trace_id: ch.trace_id,
                    request_id: ch.request_id,
                    task_id: Some(ch.task_id),
                    peer_id: caller_peer.to_string(),
                    caller_kind: self.caller_kind_for_peer_id(caller_peer),
                    action: "approval_status_rejected".to_string(),
                    method: ch.method,
                    risk_tier: ch.risk_tier,
                    canonical_args_sha256: ch.canonical_args_sha256,
                    raw_preview: format!("challenge={challenge_id} reason=non_owner_rejected"),
                    decision: "non_owner_rejected".to_string(),
                    allowed: false,
                    error_code: Some(HitlErrorCode::ApprovalBypassRejected.code()),
                });
                Err(GateError::new(
                    HitlErrorCode::ApprovalBypassRejected,
                    "caller peer is not the owner of this approval challenge",
                ))
            }
        }
    }

    /// Current persisted chain tail hash, if an audit sink is available.
    pub fn tail_hash(&self) -> Option<String> {
        self.audit_sink
            .tail_anchor("")
            .map(|a| a.tail_hash)
            .filter(|h| !h.is_empty())
    }

    /// Whether a method+params call is forbidden to bypass via `extra_args` or v1 downgrade.
    pub fn check_bypass_flag(&self, args: &[String]) -> Option<String> {
        detect_forbidden_bypass_flag(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{AuditLogger, AuditSink, ChainVerifyResult};
    use aether_protocol::approval::AuditLogEntryV2;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "aether-hitl-approval-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct FailingAuditSink;

    impl AuditSink for FailingAuditSink {
        fn write_entry(&self, _input: AuditRecordV2Input) -> Result<AuditLogEntryV2, String> {
            Err("disk offline".to_string())
        }

        fn tail_anchor(&self, _trace_id: &str) -> Option<AuditChainAnchor> {
            None
        }

        fn verify_chain(&self) -> Result<ChainVerifyResult, String> {
            Err("disk offline".to_string())
        }
    }

    fn gate_with_clock(label: &str) -> (TempDir, ApprovalGate, Arc<AtomicU64>) {
        let dir = TempDir::new(label);
        let logger = AuditLogger::new(dir.path().join("audit.jsonl"));
        let now = Arc::new(AtomicU64::new(1_000_000));
        let clock_now = Arc::clone(&now);
        let gate = ApprovalGate::new("device-test", ResilientAuditSink::new(Arc::new(logger)))
            .with_clock(Arc::new(move || clock_now.load(Ordering::SeqCst)));
        (dir, gate, now)
    }

    fn gate_request<'a>(
        request_id: &'a str,
        task_id: &'a str,
        method: &'a str,
        params: &'a Value,
    ) -> GateRequest<'a> {
        GateRequest {
            request_id,
            task_id,
            trace_id: "trace-test",
            caller_peer: "peer-a",
            caller_kind: CallerKind::LocalUser,
            method,
            params,
            peer_supports_v2: true,
            approval_ticket: None,
            local_auto_approve: false,
        }
    }

    #[test]
    fn risk_classifier_matches_spatial_matrix_and_downgrade_rules() {
        let c = RiskClassifier;
        let empty = serde_json::json!({});
        let allow = |method: &str, params: &Value, kind: CallerKind, v2: bool| {
            c.classify(method, params, kind, v2)
        };

        let t0 = allow("workspace.get_state", &empty, CallerKind::LocalUser, true);
        assert_eq!(t0.tier, RiskTier::T0ReadOnly);
        assert_eq!(t0.disposition, ApprovalDisposition::Allow);

        let status = serde_json::json!({"action": "status"});
        assert_eq!(
            allow("stream.control", &status, CallerKind::LocalUser, true).tier,
            RiskTier::T0ReadOnly
        );
        let connect = serde_json::json!({"action": "connect"});
        assert_eq!(
            allow("stream.control", &connect, CallerKind::LocalUser, true).tier,
            RiskTier::T2RemoteControl
        );
        let disconnect = serde_json::json!({"action": "disconnect"});
        assert_eq!(
            allow("stream.control", &disconnect, CallerKind::LocalUser, true).tier,
            RiskTier::T2RemoteControl
        );
        let set_quality = serde_json::json!({"action": "set_quality"});
        assert_eq!(
            allow("stream.control", &set_quality, CallerKind::LocalUser, true).tier,
            RiskTier::T2RemoteControl
        );

        assert_eq!(
            allow("environment.switch", &empty, CallerKind::LocalUser, true).tier,
            RiskTier::T1UiWrite
        );
        let picker = serde_json::json!({"target": "pico_system_env_picker"});
        assert_eq!(
            allow("environment.switch", &picker, CallerKind::LocalUser, true).tier,
            RiskTier::T2RemoteControl
        );
        assert_eq!(
            allow(
                "input.configure",
                &serde_json::json!({"openSystemDialog": false}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T1UiWrite
        );
        assert_eq!(
            allow(
                "input.configure",
                &serde_json::json!({"openSystemDialog": true}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T2RemoteControl
        );

        let normal_write = serde_json::json!({"path": "src/lib.rs"});
        assert_eq!(
            allow(
                "workspace.write_file",
                &normal_write,
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T2RemoteControl
        );
        let skills_write = serde_json::json!({"path": "skills/demo/SKILL.md"});
        assert_eq!(
            allow(
                "workspace.write_file",
                &skills_write,
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T3Destructive
        );
        assert_eq!(
            allow(
                "stream.send_input",
                &serde_json::json!({"kind": "type_text"}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T3Destructive
        );
        assert_eq!(
            allow(
                "stream.send_input",
                &serde_json::json!({"kind": "shortcut"}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T3Destructive
        );
        assert_eq!(
            allow(
                "stream.send_input",
                &serde_json::json!({"kind": "click"}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T2RemoteControl
        );

        let spawn = allow("agent.spawn_subagent", &empty, CallerKind::LocalUser, true);
        assert_eq!(spawn.tier, RiskTier::T1UiWrite);
        assert_eq!(spawn.disposition, ApprovalDisposition::RequireApproval);
        for kind in [CallerKind::LocalSubagent, CallerKind::RemotePeer] {
            let denied = allow("agent.spawn_subagent", &empty, kind, true);
            assert_eq!(denied.disposition, ApprovalDisposition::HardDeny);
        }

        for method in [
            "web.search",
            "web.fetch",
            "mcp.list_servers",
            "workspace.read_file",
        ] {
            assert_eq!(
                allow(method, &empty, CallerKind::RemotePeer, true).disposition,
                ApprovalDisposition::HardDeny,
                "{method}"
            );
            assert_eq!(
                allow(method, &empty, CallerKind::LocalSubagent, true).disposition,
                ApprovalDisposition::Allow,
                "{method}"
            );
        }
        for method in ["a2a.discover_agents", "skills.list", "skills.load"] {
            assert_eq!(
                allow(method, &empty, CallerKind::RemotePeer, true).disposition,
                ApprovalDisposition::Deny,
                "{method}"
            );
        }
        assert_eq!(
            allow(
                "a2a.get_or_cancel_task",
                &serde_json::json!({"cancel": false}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T0ReadOnly
        );
        assert_eq!(
            allow(
                "a2a.get_or_cancel_task",
                &serde_json::json!({"cancel": true}),
                CallerKind::LocalUser,
                true
            )
            .tier,
            RiskTier::T2RemoteControl
        );
        assert_eq!(
            allow("unknown.future.method", &empty, CallerKind::LocalUser, true).tier,
            RiskTier::T2RemoteControl
        );

        // Missing v2 support downgrades writes to denial while T0 remains readable.
        let no_v2 = allow("workspace.undo", &empty, CallerKind::RemotePeer, false);
        assert_eq!(no_v2.disposition, ApprovalDisposition::Deny);
        assert_eq!(
            allow("workspace.get_state", &empty, CallerKind::RemotePeer, false).disposition,
            ApprovalDisposition::Allow
        );
        assert_eq!(
            allow("workspace.undo", &empty, CallerKind::UnverifiedPeer, true).disposition,
            ApprovalDisposition::HardDeny
        );
    }

    #[test]
    fn unapproved_t2_t3_returns_approval_required_without_permit() {
        let (_dir, gate, _now) = gate_with_clock("unapproved");
        let params = serde_json::json!({"path": "skills/demo/SKILL.md"});
        let err = gate
            .authorize_or_challenge(gate_request(
                "req-1",
                "task-1",
                "workspace.write_file",
                &params,
            ))
            .expect_err("T3 must require approval");
        assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
        let challenge = err.challenge.expect("challenge returned");
        assert_eq!(challenge.risk_tier, RiskTier::T3Destructive);
        assert!(challenge.requires_physical_confirm);
        assert_eq!(
            challenge.expires_at_unix_ms - challenge.issued_at_unix_ms,
            60_000
        );
        assert_eq!(gate.pending_count(), 1);
        assert_eq!(gate.issued_ticket_count(), 0);
    }

    #[test]
    fn queue_is_bounded_single_pending_per_task_and_strict_fifo() {
        let (_dir, gate, _now) = gate_with_clock("queue");
        let params = serde_json::json!({});
        for i in 0..MAX_PENDING_APPROVALS_PER_DEVICE {
            let req_id = format!("req-{i}");
            let task_id = format!("task-{i}");
            let err = gate
                .authorize_or_challenge(gate_request(&req_id, &task_id, "workspace.undo", &params))
                .expect_err("T1 requires approval");
            assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
        }
        assert_eq!(gate.pending_count(), MAX_PENDING_APPROVALS_PER_DEVICE);
        let overflow = gate
            .authorize_or_challenge(gate_request(
                "req-overflow",
                "task-overflow",
                "workspace.undo",
                &params,
            ))
            .expect_err("queue full");
        assert_eq!(overflow.code, HitlErrorCode::ApprovalRequired);
        assert!(overflow.message.contains("queue full"));
        assert_eq!(gate.pending_count(), MAX_PENDING_APPROVALS_PER_DEVICE);

        // Duplicate pending task is rejected before queue growth.
        let (_dir2, gate2, _now2) = gate_with_clock("duplicate");
        let first = gate2
            .authorize_or_challenge(gate_request("r1", "same-task", "workspace.undo", &params))
            .expect_err("pending");
        let ch1 = first.challenge.expect("challenge");
        let dup = gate2
            .authorize_or_challenge(gate_request("r2", "same-task", "workspace.undo", &params))
            .expect_err("duplicate task");
        assert_eq!(dup.code, HitlErrorCode::ApprovalBypassRejected);
        assert_eq!(gate2.pending_count(), 1);

        let ch2 = gate2
            .authorize_or_challenge(gate_request("r2", "task-2", "workspace.undo", &params))
            .expect_err("second pending")
            .challenge
            .expect("challenge");
        // Strict FIFO: deciding the second challenge before the first is rejected.
        let out_of_order = gate2
            .decide(ApprovalDecisionPayload {
                challenge_id: ch2.challenge_id.clone(),
                request_id: ch2.request_id.clone(),
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-user".into(),
                decided_at_unix_ms: 1_000_000,
                reason: None,
            })
            .expect_err("strict FIFO");
        assert_eq!(out_of_order.code, HitlErrorCode::ApprovalBypassRejected);
        let fifo = gate2.pending_fifo();
        assert_eq!(fifo[0].challenge_id, ch1.challenge_id);
        assert_eq!(fifo[1].challenge_id, ch2.challenge_id);
    }

    #[test]
    fn challenge_and_ticket_ttl_expire_with_canonical_code() {
        let (_dir, gate, now) = gate_with_clock("ttl");
        let params = serde_json::json!({});
        let t1 = gate
            .authorize_or_challenge(gate_request("r1", "t1", "workspace.undo", &params))
            .expect_err("T1")
            .challenge
            .unwrap();
        assert_eq!(t1.expires_at_unix_ms - t1.issued_at_unix_ms, 120_000);
        let t3 = gate
            .authorize_or_challenge(gate_request("r3", "t3", "workspace.delete_file", &params))
            .expect_err("T3")
            .challenge
            .unwrap();
        assert_eq!(t3.expires_at_unix_ms - t3.issued_at_unix_ms, 60_000);

        // Advance beyond T3 TTL; deciding it returns -32007 and removes pending state.
        now.fetch_add(60_000, Ordering::SeqCst);
        let expired = gate
            .decide(ApprovalDecisionPayload {
                challenge_id: t3.challenge_id,
                request_id: t3.request_id,
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-user".into(),
                decided_at_unix_ms: now.load(Ordering::SeqCst),
                reason: None,
            })
            .expect_err("expired challenge");
        assert_eq!(expired.code, HitlErrorCode::ApprovalExpired);
        assert_eq!(gate.pending_count(), 1, "only T1 challenge remains");

        // Clear the older T1 challenge so FIFO ordering does not block the T2 decision,
        // then issue a T2 ticket and let its 15s grant expire.
        gate.cancel_by_task("t1").expect("cancel older challenge");
        let t2 = gate
            .authorize_or_challenge(gate_request(
                "r2",
                "t2",
                "workspace.write_file",
                &serde_json::json!({"path": "notes.txt"}),
            ))
            .expect_err("T2")
            .challenge
            .unwrap();
        let approved = gate
            .decide(ApprovalDecisionPayload {
                challenge_id: t2.challenge_id.clone(),
                request_id: t2.request_id.clone(),
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-user".into(),
                decided_at_unix_ms: now.load(Ordering::SeqCst),
                reason: None,
            })
            .expect("physical approval");
        let ticket = approved.ticket.expect("ticket");
        assert_eq!(ticket.expires_at_unix_ms - ticket.issued_at_unix_ms, 15_000);
        now.fetch_add(15_000, Ordering::SeqCst);
        let ticket_params = serde_json::json!({"path": "notes.txt"});
        let req = GateRequest {
            approval_ticket: Some(&ticket),
            ..gate_request("r2", "t2", "workspace.write_file", &ticket_params)
        };
        let err = gate
            .authorize_or_challenge(req)
            .expect_err("expired ticket");
        assert_eq!(err.code, HitlErrorCode::ApprovalExpired);
        assert_eq!(gate.issued_ticket_count(), 0);
    }

    #[test]
    fn forged_mismatched_and_replayed_tickets_are_rejected() {
        let (_dir, gate, _now) = gate_with_clock("ticket");
        let params = serde_json::json!({"path": "notes.txt"});
        let challenge = gate
            .authorize_or_challenge(gate_request(
                "req-1",
                "task-1",
                "workspace.write_file",
                &params,
            ))
            .expect_err("T2 challenge")
            .challenge
            .unwrap();
        let ticket = gate
            .decide(ApprovalDecisionPayload {
                challenge_id: challenge.challenge_id,
                request_id: challenge.request_id,
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-user".into(),
                decided_at_unix_ms: 1_000_000,
                reason: None,
            })
            .expect("approved")
            .ticket
            .expect("ticket");
        let args_sha = canonical_args_sha256(&canonicalize_json(&params));

        let mut forged = ticket.clone();
        forged.signature_hex = format!("0{}", &ticket.signature_hex[1..]);
        if forged.signature_hex == ticket.signature_hex {
            forged.signature_hex.replace_range(0..1, "1");
        }
        assert_eq!(
            gate.consume_ticket(
                &forged,
                "peer-a",
                "workspace.write_file",
                &args_sha,
                RiskTier::T2RemoteControl
            )
            .unwrap_err()
            .code,
            HitlErrorCode::ApprovalBypassRejected
        );
        assert_eq!(
            gate.consume_ticket_bound(
                &ticket,
                "peer-other",
                "workspace.write_file",
                &args_sha,
                RiskTier::T2RemoteControl,
                "req-1",
                "task-1",
            )
            .unwrap_err()
            .code,
            HitlErrorCode::ApprovalBypassRejected
        );
        assert_eq!(
            gate.consume_ticket_bound(
                &ticket,
                "peer-a",
                "workspace.write_file",
                &"f".repeat(64),
                RiskTier::T2RemoteControl,
                "req-1",
                "task-1",
            )
            .unwrap_err()
            .code,
            HitlErrorCode::ApprovalBypassRejected
        );
        assert_eq!(
            gate.consume_ticket_bound(
                &ticket,
                "peer-a",
                "workspace.write_file",
                &args_sha,
                RiskTier::T2RemoteControl,
                "req-other",
                "task-1",
            )
            .unwrap_err()
            .code,
            HitlErrorCode::ApprovalBypassRejected
        );
        assert_eq!(
            gate.consume_ticket_bound(
                &ticket,
                "peer-a",
                "workspace.write_file",
                &args_sha,
                RiskTier::T2RemoteControl,
                "req-1",
                "task-other",
            )
            .unwrap_err()
            .code,
            HitlErrorCode::ApprovalBypassRejected
        );
        assert_eq!(
            gate.consume_ticket(
                &ticket,
                "peer-a",
                "workspace.write_file",
                &args_sha,
                RiskTier::T3Destructive
            )
            .unwrap_err()
            .code,
            HitlErrorCode::ApprovalBypassRejected
        );
        // Original ticket is still valid once and only once.
        let consumed = gate
            .consume_ticket(
                &ticket,
                "peer-a",
                "workspace.write_file",
                &args_sha,
                RiskTier::T2RemoteControl,
            )
            .expect("consume once");
        assert_eq!(consumed.state, ApprovalState::Consumed);
        let replay = gate
            .consume_ticket(
                &ticket,
                "peer-a",
                "workspace.write_file",
                &args_sha,
                RiskTier::T2RemoteControl,
            )
            .unwrap_err();
        assert_eq!(replay.code, HitlErrorCode::ApprovalBypassRejected);
    }

    #[test]
    fn t2_t3_require_physical_confirm_and_voice_is_never_approval() {
        let (_dir, gate, _now) = gate_with_clock("confirm");
        let params = serde_json::json!({"path": "notes.txt"});
        for (tier_method, mode, channel, expect_code) in [
            (
                "workspace.write_file",
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::VoiceHintOnly,
                HitlErrorCode::ApprovalBypassRejected,
            ),
            (
                "workspace.delete_file",
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::VoiceHintOnly,
                HitlErrorCode::ApprovalBypassRejected,
            ),
            (
                "workspace.write_file",
                ApprovalMode::Deny,
                ConfirmationChannel::VoiceHintOnly,
                HitlErrorCode::ApprovalDenied,
            ),
        ] {
            let ch = gate
                .authorize_or_challenge(gate_request("req", tier_method, tier_method, &params))
                .expect_err("challenge")
                .challenge
                .unwrap();
            let res = gate.decide(ApprovalDecisionPayload {
                challenge_id: ch.challenge_id.clone(),
                request_id: ch.request_id.clone(),
                mode,
                channel,
                approver_id: "local-user".into(),
                decided_at_unix_ms: 1_000_000,
                reason: None,
            });
            if matches!(mode, ApprovalMode::ApproveOnce) {
                assert_eq!(res.unwrap_err().code, expect_code);
                assert_eq!(
                    gate.pending_count(),
                    1,
                    "rejected voice leaves pending intact"
                );
                let ok = gate
                    .decide(ApprovalDecisionPayload {
                        challenge_id: ch.challenge_id,
                        request_id: ch.request_id,
                        mode: ApprovalMode::ApproveOnce,
                        channel: ConfirmationChannel::PhysicalConfirm,
                        approver_id: "local-user".into(),
                        decided_at_unix_ms: 1_000_000,
                        reason: None,
                    })
                    .expect("physical confirm approves");
                assert_eq!(ok.state, ApprovalState::Approved);
                assert!(ok.ticket.is_some());
            } else {
                let denied = res.expect("deny transition");
                assert_eq!(denied.state, ApprovalState::Denied);
                assert_eq!(denied.error_code, Some(expect_code.code()));
                assert!(denied.ticket.is_none());
            }
        }
    }

    #[test]
    fn audit_failure_fails_closed_for_t2_t3_and_t0_buffers() {
        let failing = ResilientAuditSink::new(Arc::new(FailingAuditSink));
        let gate = ApprovalGate::new("device-fail", failing.clone());
        let params = serde_json::json!({"path": "notes.txt"});
        let err = gate
            .authorize_or_challenge(gate_request(
                "req-audit",
                "task-audit",
                "workspace.write_file",
                &params,
            ))
            .expect_err("audit failure");
        assert_eq!(err.code, HitlErrorCode::AuditSinkUnavailable);
        assert_eq!(
            gate.pending_count(),
            0,
            "no challenge enqueued on audit failure"
        );
        let t0 = gate
            .authorize_or_challenge(gate_request(
                "req-t0",
                "task-t0",
                "workspace.get_state",
                &params,
            ))
            .expect("T0 allowed with buffered audit warning");
        assert!(matches!(t0, GatePermit::AllowedT0 { .. }));
        assert_eq!(failing.buffered_t0_entries().len(), 1);
        // Current implementation is intentionally stricter: all non-T0 writes fail closed.
        let t1_err = gate
            .authorize_or_challenge(gate_request("req-t1", "task-t1", "workspace.undo", &params))
            .expect_err("T1 also fails closed");
        assert_eq!(t1_err.code, HitlErrorCode::AuditSinkUnavailable);
    }

    #[test]
    fn timeout_and_cancel_cleanup_pending_and_issued_tickets() {
        let (_dir, gate, now) = gate_with_clock("cleanup");
        let params = serde_json::json!({"path": "notes.txt"});
        let ch = gate
            .authorize_or_challenge(gate_request(
                "req-cancel",
                "task-cancel",
                "workspace.write_file",
                &params,
            ))
            .expect_err("pending")
            .challenge
            .unwrap();
        assert_eq!(gate.pending_count(), 1);
        let canceled = gate.cancel_by_task("task-cancel").expect("cancel event");
        assert_eq!(canceled.state, ApprovalState::Canceled);
        assert_eq!(
            canceled.error_code,
            Some(HitlErrorCode::RequestCanceledOrTimedOut.code())
        );
        assert_eq!(gate.pending_count(), 0);
        assert!(gate
            .query_status(&ch.challenge_id, &ch.request_id)
            .is_none());

        let ch2 = gate
            .authorize_or_challenge(gate_request(
                "req-2",
                "task-2",
                "workspace.write_file",
                &params,
            ))
            .expect_err("pending")
            .challenge
            .unwrap();
        let ticket = gate
            .decide(ApprovalDecisionPayload {
                challenge_id: ch2.challenge_id.clone(),
                request_id: ch2.request_id.clone(),
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-user".into(),
                decided_at_unix_ms: now.load(Ordering::SeqCst),
                reason: None,
            })
            .expect("approved")
            .ticket
            .unwrap();
        assert_eq!(gate.issued_ticket_count(), 1);
        let canceled_ticket = gate.cancel_by_task("task-2").expect("cancel issued ticket");
        assert_eq!(canceled_ticket.state, ApprovalState::Canceled);
        assert_eq!(gate.issued_ticket_count(), 0);

        let _ = gate
            .authorize_or_challenge(gate_request(
                "req-3",
                "task-3",
                "workspace.write_file",
                &params,
            ))
            .expect_err("pending");
        now.fetch_add(120_000, Ordering::SeqCst);
        let swept = gate.sweep_expired();
        assert!(swept >= 1);
        assert_eq!(gate.pending_count(), 0);
        assert!(gate
            .query_status(&ch2.challenge_id, &ch2.request_id)
            .is_none());
        let _ = ticket;
    }

    #[test]
    fn auto_approve_policy_and_bypass_flag_detection() {
        assert!(!effective_auto_approve(
            true,
            CallerKind::RemotePeer,
            RiskTier::T1UiWrite
        ));
        assert!(!effective_auto_approve(
            true,
            CallerKind::UnverifiedPeer,
            RiskTier::T1UiWrite
        ));
        assert!(!effective_auto_approve(
            true,
            CallerKind::LocalUser,
            RiskTier::T2RemoteControl
        ));
        assert!(!effective_auto_approve(
            true,
            CallerKind::LocalUser,
            RiskTier::T3Destructive
        ));
        assert!(!effective_auto_approve(
            false,
            CallerKind::LocalUser,
            RiskTier::T1UiWrite
        ));
        assert!(effective_auto_approve(
            true,
            CallerKind::LocalUser,
            RiskTier::T1UiWrite
        ));

        let dangerous = vec![
            "--dangerously-skip-permissions".to_string(),
            "--DANGEROUSLY-SKIP-PERMISSIONS=1".to_string(),
            "--mode auto".to_string(),
            "--mode=bypassPermissions".to_string(),
            "--permission-mode acceptEdits".to_string(),
            "--permission-mode=auto".to_string(),
        ];
        for flag in dangerous {
            assert!(
                detect_forbidden_bypass_flag(std::slice::from_ref(&flag)).is_some(),
                "{flag}"
            );
        }
        assert!(detect_forbidden_bypass_flag(&[
            "--model".to_string(),
            "gpt-6.3-astra".to_string()
        ])
        .is_none());
        assert!(is_skills_path("skills/demo/SKILL.md"));
        assert!(is_skills_path("nested\\skills\\x"));
        assert!(!is_skills_path("src/skills.md"));
    }

    #[test]
    fn non_owner_peer_cannot_query_status_or_decide_and_is_audited() {
        let dir = TempDir::new("ownership");
        let audit_path = dir.path().join("audit.jsonl");
        let logger = AuditLogger::new(audit_path.clone());
        let now = Arc::new(AtomicU64::new(1_000_000));
        let clock_now = Arc::clone(&now);
        let gate = ApprovalGate::new("device-host", ResilientAuditSink::new(Arc::new(logger)))
            .with_clock(Arc::new(move || clock_now.load(Ordering::SeqCst)));

        let params = serde_json::json!({"path": "notes.txt"});
        let owner_req = GateRequest {
            caller_peer: "peer-owner",
            caller_kind: CallerKind::RemotePeer,
            ..gate_request("req-own-1", "task-own-1", "workspace.write_file", &params)
        };
        let ch = gate
            .authorize_or_challenge(owner_req)
            .expect_err("T2 challenge")
            .challenge
            .unwrap();

        // Non-owner peer cannot deny/cancel the owner's pending challenge.
        for mode in [ApprovalMode::Deny, ApprovalMode::Cancel] {
            let err = gate
                .decide_for_peer(
                    ApprovalDecisionPayload {
                        challenge_id: ch.challenge_id.clone(),
                        request_id: ch.request_id.clone(),
                        mode,
                        channel: ConfirmationChannel::VoiceHintOnly,
                        approver_id: "attacker".into(),
                        decided_at_unix_ms: now.load(Ordering::SeqCst),
                        reason: None,
                    },
                    "peer-attacker",
                )
                .expect_err("non-owner decision must be rejected");
            assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
        }
        assert_eq!(
            gate.pending_count(),
            1,
            "rejected non-owner decisions must not mutate pending challenge"
        );

        // Non-owner peer cannot query the pending challenge.
        let status_err = gate
            .query_status_for_peer(&ch.challenge_id, &ch.request_id, "peer-attacker")
            .expect_err("non-owner status query must be rejected");
        assert_eq!(status_err.code, HitlErrorCode::ApprovalBypassRejected);

        // Owner peer can query its pending challenge.
        let owner_pending = gate
            .query_status_for_peer(&ch.challenge_id, &ch.request_id, "peer-owner")
            .expect("owner can query pending challenge");
        assert_eq!(owner_pending.state, ApprovalState::Pending);
        assert!(owner_pending.ticket.is_none());

        // Host local user approves; non-owner still cannot fetch the signed ticket.
        let approved = gate
            .decide(ApprovalDecisionPayload {
                challenge_id: ch.challenge_id.clone(),
                request_id: ch.request_id.clone(),
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-host".into(),
                decided_at_unix_ms: now.load(Ordering::SeqCst),
                reason: None,
            })
            .expect("local host approves");
        assert_eq!(approved.state, ApprovalState::Approved);
        assert!(approved.ticket.is_some());

        let leak_err = gate
            .query_status_for_peer(&ch.challenge_id, &ch.request_id, "peer-attacker")
            .expect_err("non-owner must not retrieve signed ticket");
        assert_eq!(leak_err.code, HitlErrorCode::ApprovalBypassRejected);
        assert_eq!(
            gate.issued_ticket_count(),
            1,
            "issued ticket must remain available for owner"
        );

        // OKR6: even the owner peer only ever sees `Approved` with no ticket over 0x1D.
        let owner_approved = gate
            .query_status_for_peer(&ch.challenge_id, &ch.request_id, "peer-owner")
            .expect("owner can query its approved challenge");
        assert_eq!(owner_approved.state, ApprovalState::Approved);
        assert!(
            owner_approved.ticket.is_none(),
            "remote owner never receives a ticket"
        );
        assert_eq!(owner_approved.error_code, None);
        let issued_ticket_id = approved.ticket.expect("local ticket").ticket_id;
        // Only the local Host retrieves the signed ticket.
        let local_status = gate
            .query_status(&ch.challenge_id, &ch.request_id)
            .expect("local host retrieves ticket");
        assert_eq!(local_status.state, ApprovalState::Approved);
        assert_eq!(
            local_status.ticket.expect("local ticket").ticket_id,
            issued_ticket_id
        );

        // Remote owner cannot approve (or fake a physical confirmation) even at the gate.
        let ch_ap = gate
            .authorize_or_challenge(GateRequest {
                caller_peer: "peer-owner",
                caller_kind: CallerKind::RemotePeer,
                ..gate_request("req-own-ap", "task-own-ap", "workspace.write_file", &params)
            })
            .expect_err("challenge for remote approval attempt")
            .challenge
            .unwrap();
        for (mode, channel, reason) in [
            (
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
                "remote_approve_rejected",
            ),
            (
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::VoiceHintOnly,
                "remote_approve_rejected",
            ),
            (
                ApprovalMode::Deny,
                ConfirmationChannel::PhysicalConfirm,
                "remote_physical_confirm_rejected",
            ),
        ] {
            let err = gate
                .decide_for_peer(
                    ApprovalDecisionPayload {
                        challenge_id: ch_ap.challenge_id.clone(),
                        request_id: ch_ap.request_id.clone(),
                        mode,
                        channel,
                        approver_id: "peer-owner".into(),
                        decided_at_unix_ms: now.load(Ordering::SeqCst),
                        reason: None,
                    },
                    "peer-owner",
                )
                .expect_err("remote approval must be rejected");
            assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected);
            assert_eq!(
                gate.issued_ticket_count(),
                1,
                "no ticket minted for remote approval"
            );
            assert_eq!(gate.pending_count(), 1, "challenge stays pending");
            assert!(audit_v2_entries(&audit_path)
                .iter()
                .any(|e| e.action == "approval_decision_rejected" && e.decision == reason));
        }
        gate.cancel_by_task("task-own-ap")
            .expect("disarm remote-approval challenge");

        // Owner can cancel its own pending challenge.
        let ch2 = gate
            .authorize_or_challenge(GateRequest {
                caller_peer: "peer-owner",
                caller_kind: CallerKind::RemotePeer,
                ..gate_request("req-own-2", "task-own-2", "workspace.write_file", &params)
            })
            .expect_err("second challenge")
            .challenge
            .unwrap();
        let owner_cancel = gate
            .decide_for_peer(
                ApprovalDecisionPayload {
                    challenge_id: ch2.challenge_id,
                    request_id: ch2.request_id,
                    mode: ApprovalMode::Cancel,
                    channel: ConfirmationChannel::VoiceHintOnly,
                    approver_id: "peer-owner".into(),
                    decided_at_unix_ms: now.load(Ordering::SeqCst),
                    reason: None,
                },
                "peer-owner",
            )
            .expect("owner can cancel own challenge");
        assert_eq!(owner_cancel.state, ApprovalState::Canceled);
        assert_eq!(gate.pending_count(), 0);

        let entries = crate::audit::read_recent_audit_entries(&audit_path, 50);
        assert!(entries
            .iter()
            .any(|e| e.action == "approval_decision_rejected" && !e.allowed));
        assert!(entries
            .iter()
            .any(|e| e.action == "approval_status_rejected" && !e.allowed));
        assert!(entries
            .iter()
            .any(|e| e.action == "approval_ticket_withheld" && !e.allowed));
    }

    fn audit_v2_entries(path: &std::path::Path) -> Vec<AuditLogEntryV2> {
        let dir = path.parent().expect("audit dir");
        let mut entries = Vec::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                if entry.path().extension().is_some_and(|e| e == "jsonl") {
                    if let Ok(raw) = std::fs::read_to_string(entry.path()) {
                        entries.extend(
                            raw.lines()
                                .filter_map(|l| serde_json::from_str::<AuditLogEntryV2>(l).ok()),
                        );
                    }
                }
            }
        }
        entries.sort_by_key(|e| e.seq);
        entries
    }

    #[test]
    fn csprng_failure_fails_closed_and_queue_full_writes_audit() {
        let dir = TempDir::new("csprng-and-queue");
        let audit_path = dir.path().join("audit.jsonl");
        let logger = AuditLogger::new(audit_path.clone());
        let fail_rng: RandomFillFn = Arc::new(|_buf| Err(()));

        // Key init failure fails closed.
        let init_err = ApprovalGate::try_new_with_rng(
            "device-csprng",
            ResilientAuditSink::new(Arc::new(logger.clone())),
            Arc::clone(&fail_rng),
        )
        .err()
        .expect("CSPRNG init failure must return Err");
        assert_eq!(init_err.code, HitlErrorCode::UpstreamOrCallbackError);

        // Challenge creation failure fails closed without enqueueing.
        let gate_fail = ApprovalGate::new(
            "device-csprng",
            ResilientAuditSink::new(Arc::new(logger.clone())),
        )
        .with_random_fill(Arc::clone(&fail_rng));
        let params = serde_json::json!({"path": "notes.txt"});
        let chl_err = gate_fail
            .authorize_or_challenge(gate_request(
                "req-rng",
                "task-rng",
                "workspace.write_file",
                &params,
            ))
            .expect_err("CSPRNG failure during challenge must fail closed");
        assert_eq!(chl_err.code, HitlErrorCode::UpstreamOrCallbackError);
        assert_eq!(gate_fail.pending_count(), 0);

        // Ticket creation failure fails closed and preserves pending challenge.
        let gate = ApprovalGate::new(
            "device-csprng",
            ResilientAuditSink::new(Arc::new(logger.clone())),
        );
        let ch = gate
            .authorize_or_challenge(gate_request(
                "req-tkt",
                "task-tkt",
                "workspace.write_file",
                &params,
            ))
            .expect_err("challenge")
            .challenge
            .unwrap();
        let gate_tkt_fail = gate.with_random_fill(fail_rng);
        let tkt_err = gate_tkt_fail
            .decide(ApprovalDecisionPayload {
                challenge_id: ch.challenge_id,
                request_id: ch.request_id,
                mode: ApprovalMode::ApproveOnce,
                channel: ConfirmationChannel::PhysicalConfirm,
                approver_id: "local-host".into(),
                decided_at_unix_ms: 1_000_000,
                reason: None,
            })
            .expect_err("CSPRNG failure during ticket mint must fail closed");
        assert_eq!(tkt_err.code, HitlErrorCode::UpstreamOrCallbackError);
        assert_eq!(gate_tkt_fail.pending_count(), 1);
        assert_eq!(gate_tkt_fail.issued_ticket_count(), 0);

        // Queue full writes an audit entry.
        let (_dir2, q_gate, _now) = gate_with_clock("queue-audit");
        let q_audit_path = _dir2.path().join("audit.jsonl");
        for i in 0..MAX_PENDING_APPROVALS_PER_DEVICE {
            let err = q_gate
                .authorize_or_challenge(gate_request(
                    &format!("qr-{i}"),
                    &format!("qt-{i}"),
                    "workspace.undo",
                    &params,
                ))
                .expect_err("pending");
            assert_eq!(err.code, HitlErrorCode::ApprovalRequired);
        }
        let overflow = q_gate
            .authorize_or_challenge(gate_request(
                "qr-over",
                "qt-over",
                "workspace.undo",
                &params,
            ))
            .expect_err("queue full");
        assert_eq!(overflow.code, HitlErrorCode::ApprovalRequired);
        let entries = crate::audit::read_recent_audit_entries(&q_audit_path, 50);
        assert!(
            entries
                .iter()
                .any(|e| e.action == "approval_queue_full" && !e.allowed),
            "expected approval_queue_full audit entry"
        );
    }

    #[test]
    fn cancel_and_expire_disarm_state_and_surface_audit_failures() {
        use std::sync::atomic::AtomicBool;
        struct ToggleFailSink {
            fail: Arc<AtomicBool>,
            inner: Arc<AuditLogger>,
        }
        impl AuditSink for ToggleFailSink {
            fn write_entry(&self, input: AuditRecordV2Input) -> Result<AuditLogEntryV2, String> {
                if self.fail.load(Ordering::SeqCst) {
                    return Err("disk full".to_string());
                }
                self.inner.write_entry(input)
            }
            fn tail_anchor(&self, trace_id: &str) -> Option<AuditChainAnchor> {
                self.inner.tail_anchor(trace_id)
            }
            fn verify_chain(&self) -> Result<ChainVerifyResult, String> {
                self.inner.verify_chain()
            }
        }

        let dir = TempDir::new("lifecycle-audit-fail");
        let logger = Arc::new(AuditLogger::new(dir.path().join("audit.jsonl")));
        let fail = Arc::new(AtomicBool::new(false));
        let sink = ResilientAuditSink::new(Arc::new(ToggleFailSink {
            fail: Arc::clone(&fail),
            inner: logger,
        }));
        let now = Arc::new(AtomicU64::new(1_700_000_000_000));
        let now_c = Arc::clone(&now);
        let gate = ApprovalGate::new("dev-lifecycle", sink)
            .with_clock(Arc::new(move || now_c.load(Ordering::SeqCst)));

        let params = serde_json::json!({"cmd": "ls"});
        // Seed two T2 pending challenges while sink is healthy.
        let ch_cancel = gate
            .authorize_or_challenge(gate_request("req-c", "task-c", "message/send", &params))
            .expect_err("challenge c")
            .challenge
            .expect("challenge c payload");
        let _ch_expire = gate
            .authorize_or_challenge(gate_request("req-e", "task-e", "message/send", &params))
            .expect_err("challenge e")
            .challenge
            .expect("challenge e payload");
        assert_eq!(gate.pending_count(), 2);
        assert_eq!(gate.audit_write_failures(), 0);

        // Flip sink into failure mode: cancel must still disarm the challenge and report -32008.
        fail.store(true, Ordering::SeqCst);
        let cancel_ev = gate
            .cancel_by_task("task-c")
            .expect("cancel event returned");
        assert_eq!(cancel_ev.state, ApprovalState::Canceled);
        assert_eq!(
            cancel_ev.error_code,
            Some(HitlErrorCode::AuditSinkUnavailable.code())
        );
        assert!(
            cancel_ev
                .message
                .as_deref()
                .unwrap_or("")
                .contains("audit sink unavailable"),
            "expected observable audit warning in cancel message"
        );
        assert_eq!(gate.audit_write_failures(), 1);
        assert_eq!(
            gate.pending_count(),
            1,
            "canceled challenge must be disarmed"
        );
        assert!(!ch_cancel.challenge_id.is_empty());

        // Advance past T2 TTL (120s): sweep_expired must still remove the expired challenge
        // and increment audit_write_failures instead of silently swallowing the error.
        now.fetch_add(120_001, Ordering::SeqCst);
        let swept = gate.sweep_expired();
        assert_eq!(swept, 1);
        assert_eq!(gate.pending_count(), 0);
        assert_eq!(gate.audit_write_failures(), 2);
    }

    #[test]
    fn remote_invalid_decision_error_is_uniform_across_all_states() {
        let dir = TempDir::new("remote-uniform");
        let audit_path = dir.path().join("audit.jsonl");
        let logger = AuditLogger::new(audit_path.clone());
        let now = Arc::new(AtomicU64::new(1_000_000));
        let clock_now = Arc::clone(&now);
        let gate = ApprovalGate::new("device-host", ResilientAuditSink::new(Arc::new(logger)))
            .with_clock(Arc::new(move || clock_now.load(Ordering::SeqCst)));
        let params = serde_json::json!({"path": "notes.txt"});
        let challenge = |request_id: &str, task_id: &str, peer: &str| {
            gate.authorize_or_challenge(GateRequest {
                caller_peer: peer,
                caller_kind: CallerKind::RemotePeer,
                ..gate_request(request_id, task_id, "workspace.write_file", &params)
            })
            .expect_err("challenge")
            .challenge
            .expect("challenge payload")
        };
        let payload =
            |challenge_id: &str,
             request_id: &str,
             mode: ApprovalMode,
             channel: ConfirmationChannel| ApprovalDecisionPayload {
                challenge_id: challenge_id.to_string(),
                request_id: request_id.to_string(),
                mode,
                channel,
                approver_id: "peer-attacker".into(),
                decided_at_unix_ms: now.load(Ordering::SeqCst),
                reason: None,
            };
        let expected_message = "remote peer may only deny or cancel without physical confirmation";
        let assert_uniform = |label: &str, decision: ApprovalDecisionPayload, caller: &str| {
            let before_rejected = audit_v2_entries(&audit_path)
                .iter()
                .filter(|e| e.action == "approval_decision_rejected")
                .count();
            let err = gate
                .decide_for_peer(decision, caller)
                .expect_err("remote invalid decision must fail");
            assert_eq!(err.code, HitlErrorCode::ApprovalBypassRejected, "{label}");
            assert_eq!(
                err.message, expected_message,
                "{label}: public message uniform"
            );
            let after_rejected = audit_v2_entries(&audit_path)
                .iter()
                .filter(|e| e.action == "approval_decision_rejected")
                .count();
            assert_eq!(
                after_rejected,
                before_rejected + 1,
                "{label}: exactly one rejection audit"
            );
        };

        // 1. Unknown challenge id.
        assert_uniform(
            "unknown",
            payload(
                "chl_unknown",
                "req-unknown",
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            "peer-owner",
        );

        // 2. Someone else's pending challenge.
        let others = challenge("req-other", "task-other", "peer-owner");
        assert_uniform(
            "other_pending",
            payload(
                &others.challenge_id,
                &others.request_id,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            "peer-attacker",
        );
        assert_eq!(gate.pending_count(), 1, "other's pending stays queued");
        let denied = gate
            .decide_for_peer(
                payload(
                    &others.challenge_id,
                    &others.request_id,
                    ApprovalMode::Deny,
                    ConfirmationChannel::VoiceHintOnly,
                ),
                "peer-owner",
            )
            .expect("owner may deny its own challenge");
        assert_eq!(denied.state, ApprovalState::Denied);
        assert_eq!(gate.pending_count(), 0);

        // 3. Caller's own pending challenge.
        let own = challenge("req-own", "task-own", "peer-owner");
        assert_uniform(
            "own_pending",
            payload(
                &own.challenge_id,
                &own.request_id,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            "peer-owner",
        );
        assert_eq!(gate.pending_count(), 1, "own pending stays queued");
        assert_eq!(gate.issued_ticket_count(), 0, "no ticket minted");

        // 4. Signed (issued) ticket held by the Host.
        let approved = gate
            .decide(payload(
                &own.challenge_id,
                &own.request_id,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ))
            .expect("local host approves own challenge");
        assert_eq!(approved.state, ApprovalState::Approved);
        assert!(approved.ticket.is_some());
        assert_eq!(gate.issued_ticket_count(), 1);
        assert_uniform(
            "issued",
            payload(
                &own.challenge_id,
                &own.request_id,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            "peer-owner",
        );
        assert_eq!(gate.issued_ticket_count(), 1, "issued ticket untouched");
        assert_eq!(gate.pending_count(), 0, "settled challenge left the queue");

        // 5. Consumed ticket: identical Host-held retry consumes once, then a remote approval
        // attempt against the settled challenge is still the same uniform bypass error.
        let consumed = gate
            .authorize_or_challenge(GateRequest {
                caller_peer: "peer-owner",
                caller_kind: CallerKind::RemotePeer,
                ..gate_request("req-own", "task-own", "workspace.write_file", &params)
            })
            .expect("Host-held ticket consumed");
        assert!(matches!(consumed, GatePermit::TicketConsumed { .. }));
        assert_eq!(gate.issued_ticket_count(), 0);
        assert_uniform(
            "consumed",
            payload(
                &own.challenge_id,
                &own.request_id,
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            ),
            "peer-owner",
        );
        assert_eq!(gate.audit_write_failures(), 0);
        assert_eq!(
            gate.pending_count(),
            0,
            "invalid remote decisions never enqueue or clear challenges"
        );
        assert_eq!(
            gate.issued_ticket_count(),
            0,
            "invalid remote decisions never mint or restore tickets"
        );
    }
}
