//! **FROZEN / NON-MAINLINE** — KR1.10 TASK-01..05 orchestration semantics. Not wired into
//! `aether-host`, `aether-viewer`, GUI, CLI, FFI, or tunnel handlers, and must not be exposed on
//! runtime entry points. Task boards, dispatch policy, model selection and concurrency limits
//! belong to the Orca orchestration layer; kept only as an offline reference library for existing
//! tests and may be deleted in a follow-up.
//!
//! Offline protocol / core-layer capabilities for network-wide hub tasks
//! (AD-MAINLINE-20261220 KR1.10 TASK-01..05).
//!
//! Scope and honesty boundaries:
//! - This module is an **in-memory, offline core-library** implementation with synthetic
//!   fixtures. It is deliberately not wired into the runtime main loop, GUI, CLI, FFI, or
//!   tunnel transport yet (see `docs/MAINLINE_TASK01_05_HUB_TASKS.md`).
//! - Device/instance/session bindings are recorded by the hub registry; dispatch callers only
//!   supply a session id, and the hub resolves the source device/instance from that binding.
//!   The registry itself still trusts whatever identity the (future) transport layer binds a
//!   session to; without transport-level authentication of the peer, permission/approval
//!   semantics are not enforceable end-to-end.
//! - Clocks are injectable logical clocks (`Arc<dyn Fn() -> u64 + Send + Sync>`) so tests and
//!   callers never depend on wall-clock time for ordering or expiry assertions.
//! - State is kept in process memory only (no persistence, no reload, no crash recovery).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_protocol::approval::{
    ApprovalMode, ApprovalState, ConfirmationChannel, APPROVAL_GRANT_TTL_MS,
};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::audit::{
    canonicalize_json, constant_time_eq_hex, hmac_sha256_hex, sanitize_audit_text, sha256_hex,
};

/// Default approval request time-to-live used by callers that do not override it.
pub const DEFAULT_APPROVAL_TTL_MS: u64 = 120_000;
/// Default scene-jump descriptor validity window (descriptor only, no real window is opened).
pub const DEFAULT_SCENE_JUMP_TTL_MS: u64 = 60_000;
/// Maximum characters retained for audit detail strings.
const AUDIT_DETAIL_MAX_CHARS: usize = 512;

/// Structured error for hub task and approval operations. Every variant maps to an explicit
/// failure reason so callers never have to guess why an action was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TaskHubError {
    #[error("task not found: {task_id}")]
    TaskNotFound { task_id: String },
    #[error("session not registered: {session_id}")]
    SessionNotFound { session_id: String },
    #[error("device not found: {device_id}")]
    DeviceNotFound { device_id: String },
    #[error("instance not found: {instance_id}")]
    InstanceNotFound { instance_id: String },
    #[error("device offline: {device_id}")]
    DeviceOffline { device_id: String },
    #[error("instance offline: {instance_id}")]
    InstanceOffline { instance_id: String },
    #[error("permission denied: {reason}")]
    PermissionDenied { reason: String },
    #[error("invalid request: {reason}")]
    InvalidRequest { reason: String },
    #[error("idempotency key conflict: {idempotency_key}")]
    IdempotencyConflict { idempotency_key: String },
    #[error("invalid task transition for {task_id}: {from:?} -> {to:?}")]
    InvalidTransition {
        task_id: String,
        from: HubTaskState,
        to: HubTaskState,
    },
    #[error("session {session_id} is not the executor of task {task_id}")]
    NotExecutor { task_id: String, session_id: String },
    #[error("session {session_id} is not attached to task {task_id}")]
    SessionNotAttached { task_id: String, session_id: String },
    #[error(
        "late receipt rejected after cancellation for task {task_id} (attempted {attempted:?})"
    )]
    LateReceiptAfterCancel {
        task_id: String,
        attempted: HubTaskState,
    },
    #[error("step not found in task {task_id}: {step_id}")]
    StepNotFound { task_id: String, step_id: String },
    #[error("task has no active blocker: {task_id}")]
    NoBlocker { task_id: String },
    #[error("target instance has no bound session: {instance_id}")]
    NoTargetSession { instance_id: String },
    #[error("scene jump not found: {jump_id}")]
    SceneJumpNotFound { jump_id: String },
    #[error("scene jump already returned: {jump_id}")]
    SceneJumpAlreadyReturned { jump_id: String },
    #[error("scene jump expired: {jump_id}")]
    SceneJumpExpired { jump_id: String },
    #[error("unknown approval request: {request_id}")]
    UnknownApprovalRequest { request_id: String },
    #[error("approval request {request_id} already decided in state {state:?}")]
    ApprovalAlreadyDecided {
        request_id: String,
        state: ApprovalState,
    },
    #[error("approval expired: {request_id}")]
    ApprovalExpired { request_id: String },
    #[error("approval denied: {request_id}")]
    ApprovalDenied { request_id: String },
    #[error("approval request {request_id} is not approved (state {state:?})")]
    ApprovalNotApproved {
        request_id: String,
        state: ApprovalState,
    },
    #[error("approval bypass rejected: {reason}")]
    ApprovalBypassRejected { reason: String },
    #[error("approval target mismatch for request {request_id}; re-approval required")]
    TargetMismatch { request_id: String },
    #[error("approval action mismatch for request {request_id}; re-approval required")]
    ActionMismatch { request_id: String },
    #[error("forged approval ticket: {ticket_id}")]
    ForgedTicket { ticket_id: String },
    #[error("unknown approval ticket: {ticket_id}")]
    UnknownTicket { ticket_id: String },
    #[error("approval ticket already used: {ticket_id}")]
    TicketAlreadyUsed { ticket_id: String },
    #[error("operation not found: {operation_id}")]
    OperationNotFound { operation_id: String },
    #[error("operation id already bound to a different ticket/request: {operation_id}")]
    OperationIdConflict { operation_id: String },
    #[error("approval request has no execution receipt: {request_id}")]
    RequestHasNoExecution { request_id: String },
    #[error("internal error: {reason}")]
    Internal { reason: String },
}

/// Explicit presence wrapper for projected task fields. Missing data is never silently
/// omitted or fabricated: it is either `Absent` (legitimately not applicable, with reason)
/// or `Unknown` (missing/corrupt/orphan data, with reason).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskField<T> {
    Known(T),
    Absent { reason: String },
    Unknown { reason: String },
}

impl<T> TaskField<T> {
    pub fn known(&self) -> Option<&T> {
        match self {
            Self::Known(value) => Some(value),
            Self::Absent { .. } | Self::Unknown { .. } => None,
        }
    }

    pub fn unknown_reason(&self) -> Option<&str> {
        match self {
            Self::Unknown { reason } => Some(reason),
            Self::Known(_) | Self::Absent { .. } => None,
        }
    }
}

/// Task lifecycle states for hub tasks (queued/running/blocked/succeeded/failed/cancelled)
/// plus `CancelRequested` for cancellation requested on an already-started task.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum HubTaskState {
    Queued,
    Running,
    Blocked,
    Succeeded,
    Failed,
    Cancelled,
    CancelRequested,
}

impl HubTaskState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Blocked => "blocked",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::CancelRequested => "cancel_requested",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// Step state inside a task's step sequence.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl StepState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

fn parse_step_state(raw: &str) -> Option<StepState> {
    match raw {
        "pending" => Some(StepState::Pending),
        "running" => Some(StepState::Running),
        "done" => Some(StepState::Done),
        "failed" => Some(StepState::Failed),
        "skipped" => Some(StepState::Skipped),
        _ => None,
    }
}

fn parse_hub_state(raw: &str) -> Option<HubTaskState> {
    match raw {
        "queued" => Some(HubTaskState::Queued),
        "running" => Some(HubTaskState::Running),
        "blocked" => Some(HubTaskState::Blocked),
        "succeeded" => Some(HubTaskState::Succeeded),
        "failed" => Some(HubTaskState::Failed),
        "cancelled" => Some(HubTaskState::Cancelled),
        "cancel_requested" => Some(HubTaskState::CancelRequested),
        _ => None,
    }
}

/// A single step in a task's step sequence with its own status and update timestamp.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskStep {
    pub step_id: String,
    pub title: String,
    pub state: StepState,
    pub updated_at_ms: TaskField<u64>,
    pub note: Option<String>,
}

/// Blocker classification for a stuck or blocked task.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockerKind {
    ApprovalRequired,
    MissingInput,
    DeviceUnavailable,
    ExternalDependency,
    ExecutionError,
    Other,
}

fn parse_blocker_kind(raw: &str) -> Option<BlockerKind> {
    match raw {
        "approval_required" => Some(BlockerKind::ApprovalRequired),
        "missing_input" => Some(BlockerKind::MissingInput),
        "device_unavailable" => Some(BlockerKind::DeviceUnavailable),
        "external_dependency" => Some(BlockerKind::ExternalDependency),
        "execution_error" => Some(BlockerKind::ExecutionError),
        "other" => Some(BlockerKind::Other),
        _ => None,
    }
}

/// Current blocker of a task: kind, human-readable reason, and optional reference id.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskBlocker {
    pub kind: BlockerKind,
    pub reason: String,
    pub reference: Option<String>,
}

/// Terminal result summary of a task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskResult {
    pub summary: String,
    pub detail: Option<String>,
    pub completed_at_ms: TaskField<u64>,
}

/// Recorded task state transition (every legal transition appends one entry).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StateTransition {
    pub seq: u64,
    pub from: Option<HubTaskState>,
    pub to: HubTaskState,
    pub at_ms: u64,
    pub actor_session: String,
    pub actor_device: String,
    pub reason: String,
}

/// Kind of late receipt rejected after cancellation was requested/confirmed.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LateReceiptKind {
    Completion,
    Failure,
    Artifact,
    StepUpdate,
}

/// Record of a late receipt rejected after cancellation (never changes terminal state).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RejectedLateReceipt {
    pub at_ms: u64,
    pub actor_session: String,
    pub kind: LateReceiptKind,
    pub attempted_state: Option<HubTaskState>,
    pub detail: String,
}

/// Integrity annotation for a projected task record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskIntegrity {
    Valid,
    Partial {
        reason: String,
        missing_fields: Vec<String>,
    },
    Orphan {
        reason: String,
    },
    Corrupt {
        reason: String,
    },
}

/// Projection of a hub task for the network-wide overview (TASK-01).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskProjection {
    pub task_id: String,
    pub state: TaskField<HubTaskState>,
    pub cancel_requested: TaskField<bool>,
    pub source_device: TaskField<String>,
    pub source_instance: TaskField<String>,
    pub target_device: TaskField<String>,
    pub target_instance: TaskField<String>,
    pub instruction_summary: TaskField<String>,
    pub steps: TaskField<Vec<TaskStep>>,
    pub blocker: TaskField<TaskBlocker>,
    pub result: TaskField<TaskResult>,
    pub updated_at_ms: TaskField<u64>,
    pub integrity: TaskIntegrity,
}

impl TaskProjection {
    /// Sort key for deterministic overview ordering: known timestamp, or `0` when unknown.
    pub fn updated_at_sort_key(&self) -> u64 {
        self.updated_at_ms.known().copied().unwrap_or(0)
    }
}

/// Query parameters for the network-wide task overview.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskOverviewQuery {
    /// Optional registered viewer session (validated when supplied).
    pub viewer_session: Option<String>,
    /// Optional device filter: keeps tasks whose source or target device equals this id.
    pub device_id: Option<String>,
}

/// Deterministic network-wide task overview (TASK-01).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskOverview {
    pub generated_at_ms: u64,
    /// Number of registered records (valid tasks + imported external + corrupt records).
    pub total_registered: usize,
    /// Projected entries sorted by updated_at_ms descending, then task_id ascending.
    pub entries: Vec<TaskProjection>,
}

/// Audit event recorded in-memory by the task hub or approval broker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubAuditEvent {
    pub seq: u64,
    pub at_ms: u64,
    pub action: String,
    pub task_id: Option<String>,
    pub request_id: Option<String>,
    pub session_id: Option<String>,
    pub device_id: Option<String>,
    pub allowed: bool,
    pub detail: String,
}

/// Registered device in the hub registry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubDevice {
    pub device_id: String,
    pub label: String,
    pub online: bool,
}

/// Registered executor/agent instance belonging to a device.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubInstance {
    pub instance_id: String,
    pub device_id: String,
    pub online: bool,
}

/// Session binding recorded by the (future) transport layer: session -> instance/device/peer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionBinding {
    pub session_id: String,
    pub device_id: String,
    pub instance_id: String,
    pub peer_id: String,
}

/// Request to dispatch a task to a target device/instance (TASK-02).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchRequest {
    pub idempotency_key: String,
    /// Registered source session. The hub resolves source device/instance from the registry
    /// binding instead of trusting caller-supplied source device metadata.
    pub source_session: String,
    pub target_device: String,
    pub target_instance: String,
    pub instruction_summary: String,
    pub steps: Vec<String>,
}

/// Result of a dispatch call; `reused` marks an idempotent replay.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DispatchOutcome {
    pub task_id: String,
    pub reused: bool,
    pub state: HubTaskState,
}

/// Attachment record when another device joins an existing task context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskAttachment {
    pub task_id: String,
    pub session_id: String,
    pub device_id: String,
    pub instance_id: String,
    pub attached_at_ms: u64,
    pub already_attached: bool,
}

/// Message in the shared per-task conversation history (never duplicated on attach).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskMessage {
    pub message_id: String,
    pub task_id: String,
    pub session_id: String,
    pub device_id: String,
    pub text: String,
    pub at_ms: u64,
}

/// Artifact published by the executor and retrievable by the source device.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskArtifact {
    pub artifact_id: String,
    pub sha256: String,
    pub size_bytes: usize,
    pub mime_type: String,
    pub content: Vec<u8>,
    pub metadata: Value,
    pub published_at_ms: u64,
}

/// Result of a cancellation request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CancelOutcome {
    pub task_id: String,
    pub state: HubTaskState,
    pub cancel_requested: bool,
    pub confirmed: bool,
}

/// Scope requested when jumping from a blocked task to the live scene (TASK-05).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SceneScope {
    Desktop,
    Terminal,
    Files { path_prefix: String },
}

/// Capability descriptor for a scene route (descriptive only; no real window is opened).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneCapability {
    pub capability_id: String,
    pub scope: SceneScope,
    pub readonly: bool,
    pub description: String,
}

/// Explicit route descriptor for opening a task's target scene.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneRoute {
    pub target_device: String,
    pub target_instance: String,
    pub target_session: String,
    pub capability: SceneCapability,
}

/// Explicit open request emitted for "直达现场"; runtime layer would consume this descriptor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneOpenRequest {
    pub open_request_id: String,
    pub task_id: String,
    pub blocker: TaskBlocker,
    pub route: SceneRoute,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub note: String,
}

/// Grant returned when a scene jump request is accepted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneJumpGrant {
    pub jump_id: String,
    pub open_request: SceneOpenRequest,
}

/// Step update applied by a synthetic scene action before returning to the task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StepPatch {
    pub step_id: String,
    pub state: StepState,
    pub note: Option<String>,
}

/// Synthetic scene action applied while visiting the scene (no real device I/O).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneAction {
    pub description: String,
    pub step_updates: Vec<StepPatch>,
    pub blocker_addressed: bool,
}

/// Context snapshot taken before/after a scene visit and return to the task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskContextSnapshot {
    pub task_id: String,
    pub state: HubTaskState,
    pub owner_device: String,
    pub owner_instance: String,
    pub owner_session: String,
    pub target_device: String,
    pub target_instance: String,
    pub progress: Vec<TaskStep>,
    pub blocker: TaskField<TaskBlocker>,
    pub captured_at_ms: u64,
}

/// Record of returning to the original task after a scene visit, with before/after snapshots.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneReturnRecord {
    pub jump_id: String,
    pub task_id: String,
    pub actor_session: String,
    pub before: TaskContextSnapshot,
    pub after: TaskContextSnapshot,
    pub action: SceneAction,
    pub returned_at_ms: u64,
    pub blocker_preserved: TaskField<TaskBlocker>,
    pub context_points_to_task: bool,
}

/// Query view for a scene jump and optional return record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SceneJumpView {
    pub jump_id: String,
    pub open_request: SceneOpenRequest,
    pub returned: bool,
    pub return_record: Option<SceneReturnRecord>,
}

/// Action being approved: type, target, canonicalizable params, and human summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionDescriptor {
    pub action_type: String,
    pub target: String,
    pub params: Value,
    pub summary: String,
}

/// Input for creating a remote action approval request (TASK-03).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalRequestInput {
    pub request_id: String,
    pub device_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub action: ActionDescriptor,
    pub impact: String,
    pub ttl_ms: u64,
    pub grant_ttl_ms: Option<u64>,
}

/// Approval request view returned to approval UI / queries, exposing all bound fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalRequestView {
    pub request_id: String,
    pub device_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub action_type: String,
    pub action_target: String,
    pub action_params_summary: String,
    pub target_fingerprint: String,
    pub action_fingerprint: String,
    pub impact: String,
    pub state: ApprovalState,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub decided_by: Option<String>,
    pub decided_at_ms: Option<u64>,
    pub decision_mode: Option<ApprovalMode>,
    pub ticket_available: bool,
}

/// Single-use approval ticket bound to device+instance+session+action+params fingerprint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoundActionTicket {
    pub ticket_id: String,
    pub request_id: String,
    pub device_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub action_type: String,
    pub action_target: String,
    pub target_fingerprint: String,
    pub action_fingerprint: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub nonce: String,
    pub signature_hex: String,
}

/// Outcome of an approval decision. `newly_decided` is true for exactly one racing caller.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionOutcome {
    pub request_id: String,
    pub state: ApprovalState,
    pub newly_decided: bool,
    pub ticket: Option<BoundActionTicket>,
}

/// Live context at execution time, checked against the ticket's bound fingerprints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionLiveContext {
    pub device_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub action: ActionDescriptor,
}

/// Terminal execution receipt retrievable by `operation_id` / `request_id` after receipt loss.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionExecutionReceipt {
    pub operation_id: String,
    pub request_id: String,
    pub ticket_id: String,
    pub state: ApprovalState,
    pub result: String,
    pub executed_at_ms: u64,
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn random_hex(bytes_len: usize) -> Result<String, TaskHubError> {
    let mut buf = vec![0u8; bytes_len];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| TaskHubError::Internal {
            reason: "CSPRNG failure while generating hub task entropy".to_string(),
        })?;
    let mut out = String::with_capacity(bytes_len * 2);
    for b in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    if cleaned.chars().count() <= max_chars {
        cleaned
    } else {
        let mut out: String = cleaned.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn target_fingerprint(
    device_id: &str,
    instance_id: &str,
    session_id: &str,
    target: &str,
) -> String {
    let payload = serde_json::json!({
        "device_id": device_id,
        "instance_id": instance_id,
        "session_id": session_id,
        "target": target,
    });
    sha256_hex(canonicalize_json(&payload).as_bytes())
}

fn normalize_action_descriptor(action: &ActionDescriptor) -> ActionDescriptor {
    ActionDescriptor {
        action_type: action.action_type.trim().to_string(),
        target: action.target.trim().to_string(),
        params: action.params.clone(),
        summary: action.summary.trim().to_string(),
    }
}

fn action_fingerprint(
    device_id: &str,
    instance_id: &str,
    session_id: &str,
    action: &ActionDescriptor,
) -> String {
    let payload = serde_json::json!({
        "device_id": device_id,
        "instance_id": instance_id,
        "session_id": session_id,
        "action_type": action.action_type,
        "target": action.target,
        "params": &action.params,
    });
    sha256_hex(canonicalize_json(&payload).as_bytes())
}

fn ticket_signature_payload(ticket: &BoundActionTicket) -> String {
    let payload = serde_json::json!({
        "ticket_id": ticket.ticket_id,
        "request_id": ticket.request_id,
        "device_id": ticket.device_id,
        "instance_id": ticket.instance_id,
        "session_id": ticket.session_id,
        "action_type": ticket.action_type,
        "action_target": ticket.action_target,
        "target_fingerprint": ticket.target_fingerprint,
        "action_fingerprint": ticket.action_fingerprint,
        "issued_at_ms": ticket.issued_at_ms,
        "expires_at_ms": ticket.expires_at_ms,
        "nonce": ticket.nonce,
    });
    canonicalize_json(&payload)
}

fn sign_ticket(key: &[u8; 32], ticket: &BoundActionTicket) -> String {
    hmac_sha256_hex(key, ticket_signature_payload(ticket).as_bytes())
}

fn dispatch_fingerprint(
    source_device: &str,
    source_instance: &str,
    req: &DispatchRequest,
) -> String {
    let payload = serde_json::json!({
        "source_device": source_device,
        "source_instance": source_instance,
        "target_device": req.target_device,
        "target_instance": req.target_instance,
        "instruction_summary": req.instruction_summary,
        "steps": req.steps,
    });
    sha256_hex(canonicalize_json(&payload).as_bytes())
}

fn blocker_reason(blocker: Option<&TaskBlocker>, state: HubTaskState) -> TaskField<TaskBlocker> {
    match blocker {
        Some(value) => TaskField::Known(value.clone()),
        None if state == HubTaskState::Blocked => TaskField::Unknown {
            reason: "blocked task has no blocker record".to_string(),
        },
        None => TaskField::Absent {
            reason: "no active blocker".to_string(),
        },
    }
}

fn result_field(result: Option<&TaskResult>, state: HubTaskState) -> TaskField<TaskResult> {
    if let Some(value) = result {
        return TaskField::Known(value.clone());
    }
    match state {
        HubTaskState::Succeeded => TaskField::Unknown {
            reason: "succeeded task has no recorded result".to_string(),
        },
        HubTaskState::Failed => TaskField::Unknown {
            reason: "failed task has no recorded failure reason".to_string(),
        },
        HubTaskState::Cancelled => TaskField::Absent {
            reason: "task cancelled without a result".to_string(),
        },
        other => TaskField::Unknown {
            reason: format!("task not finished (state={})", other.as_str()),
        },
    }
}

fn binding_is_executor(task: &TaskRecord, binding: &SessionBinding) -> bool {
    binding.instance_id == task.target_instance && binding.device_id == task.target_device
}

fn binding_is_participant(task: &TaskRecord, session_id: &str) -> bool {
    task.source_session == session_id || task.attachments.contains_key(session_id)
}

fn participant_denied_reason(task_id: &str, session_id: &str) -> String {
    format!("session {session_id} is not a participant of task {task_id}")
}

fn snapshot_task_record(task: &TaskRecord, captured_at_ms: u64) -> TaskContextSnapshot {
    TaskContextSnapshot {
        task_id: task.task_id.clone(),
        state: task.state,
        owner_device: task.source_device.clone(),
        owner_instance: task.source_instance.clone(),
        owner_session: task.source_session.clone(),
        target_device: task.target_device.clone(),
        target_instance: task.target_instance.clone(),
        progress: task.steps.clone(),
        blocker: blocker_reason(task.blocker.as_ref(), task.state),
        captured_at_ms,
    }
}

fn record_device<'a>(record: &'a ExternalTaskRecord, field: &str) -> Option<&'a String> {
    match field {
        "source_device" => record.source_device.as_ref(),
        "target_device" => record.target_device.as_ref(),
        _ => None,
    }
}

fn record_instance<'a>(record: &'a ExternalTaskRecord, field: &str) -> Option<&'a String> {
    match field {
        "source_instance" => record.source_instance.as_ref(),
        "target_instance" => record.target_instance.as_ref(),
        _ => None,
    }
}

fn read_optional_string(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    field_reasons: &mut BTreeMap<String, String>,
) -> Option<String> {
    match obj.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                field_reasons.insert(field.to_string(), format!("empty field: {field}"));
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => {
            field_reasons.insert(
                field.to_string(),
                format!("invalid field: {field} must be a string"),
            );
            None
        }
    }
}

#[derive(Clone)]
struct TaskRecord {
    task_id: String,
    state: HubTaskState,
    cancel_requested: bool,
    source_session: String,
    source_device: String,
    source_instance: String,
    target_device: String,
    target_instance: String,
    instruction_summary: String,
    steps: Vec<TaskStep>,
    blocker: Option<TaskBlocker>,
    blocker_history: Vec<TaskBlocker>,
    result: Option<TaskResult>,
    artifacts: Vec<TaskArtifact>,
    messages: Vec<TaskMessage>,
    attachments: BTreeMap<String, TaskAttachment>,
    invited_sessions: BTreeSet<String>,
    transitions: Vec<StateTransition>,
    late_receipts: Vec<RejectedLateReceipt>,
    scene_returns: Vec<SceneReturnRecord>,
    created_at_ms: u64,
    updated_at_ms: u64,
    idempotency_key: String,
    idempotency_fingerprint: String,
}

impl TaskRecord {
    fn record_transition(
        &mut self,
        from: Option<HubTaskState>,
        to: HubTaskState,
        at_ms: u64,
        actor_session: &str,
        actor_device: &str,
        reason: &str,
    ) {
        let seq = self.transitions.len() as u64 + 1;
        self.transitions.push(StateTransition {
            seq,
            from,
            to,
            at_ms,
            actor_session: actor_session.to_string(),
            actor_device: actor_device.to_string(),
            reason: reason.to_string(),
        });
    }
}

struct ExternalTaskRecord {
    task_id: String,
    state: Option<HubTaskState>,
    cancel_requested: Option<bool>,
    source_device: Option<String>,
    source_instance: Option<String>,
    target_device: Option<String>,
    target_instance: Option<String>,
    instruction_summary: Option<String>,
    steps: Option<Vec<TaskStep>>,
    steps_missing_fields: Vec<String>,
    blocker: Option<TaskBlocker>,
    result: Option<TaskResult>,
    result_missing_fields: Vec<String>,
    updated_at_ms: Option<u64>,
    field_reasons: BTreeMap<String, String>,
}

struct CorruptRecord {
    record_id: String,
    task_id_hint: Option<String>,
    reason: String,
    preview: String,
}

#[derive(Clone)]
struct SceneJumpRecord {
    jump_id: String,
    open_request: SceneOpenRequest,
    requester_session: String,
    return_record: Option<SceneReturnRecord>,
}

struct HubState {
    devices: BTreeMap<String, HubDevice>,
    instances: BTreeMap<String, HubInstance>,
    sessions: BTreeMap<String, SessionBinding>,
    scene_grants: BTreeSet<(String, String)>,
    tasks: BTreeMap<String, TaskRecord>,
    idempotency: BTreeMap<(String, String, String), String>,
    external_tasks: BTreeMap<String, ExternalTaskRecord>,
    corrupt_records: Vec<CorruptRecord>,
    jumps: BTreeMap<String, SceneJumpRecord>,
    task_seq: u64,
    message_seq: u64,
    artifact_seq: u64,
    jump_seq: u64,
    corrupt_seq: u64,
    audit_seq: u64,
    audit: Vec<HubAuditEvent>,
}

impl HubState {
    fn session(&self, session_id: &str) -> Result<SessionBinding, TaskHubError> {
        self.sessions
            .get(session_id)
            .cloned()
            .ok_or_else(|| TaskHubError::SessionNotFound {
                session_id: session_id.to_string(),
            })
    }

    // reason: audit events carry the full context (task/request/session/device) at every site.
    #[allow(clippy::too_many_arguments)]
    fn push_audit(
        &mut self,
        at_ms: u64,
        action: &str,
        task_id: Option<&str>,
        request_id: Option<&str>,
        session_id: Option<&str>,
        device_id: Option<&str>,
        allowed: bool,
        detail: impl Into<String>,
    ) {
        self.audit_seq += 1;
        let detail = sanitize_audit_text(&detail.into(), AUDIT_DETAIL_MAX_CHARS);
        self.audit.push(HubAuditEvent {
            seq: self.audit_seq,
            at_ms,
            action: action.to_string(),
            task_id: task_id.map(ToString::to_string),
            request_id: request_id.map(ToString::to_string),
            session_id: session_id.map(ToString::to_string),
            device_id: device_id.map(ToString::to_string),
            allowed,
            detail,
        });
    }

    fn project_device(&self, device_id: &str, label: &str) -> (TaskField<String>, Option<String>) {
        if self.devices.contains_key(device_id) {
            (TaskField::Known(device_id.to_string()), None)
        } else {
            let reason = format!("orphan: {label} device '{device_id}' is not registered");
            (
                TaskField::Unknown {
                    reason: reason.clone(),
                },
                Some(reason),
            )
        }
    }

    fn project_instance(
        &self,
        instance_id: &str,
        device_id: &str,
        label: &str,
    ) -> (TaskField<String>, Option<String>) {
        match self.instances.get(instance_id) {
            Some(inst) if inst.device_id == device_id => {
                (TaskField::Known(instance_id.to_string()), None)
            }
            Some(inst) => {
                let reason = format!(
                    "orphan: {label} instance '{instance_id}' belongs to device '{}' not '{device_id}'",
                    inst.device_id
                );
                (
                    TaskField::Unknown {
                        reason: reason.clone(),
                    },
                    Some(reason),
                )
            }
            None => {
                let reason = format!("orphan: {label} instance '{instance_id}' is not registered");
                (
                    TaskField::Unknown {
                        reason: reason.clone(),
                    },
                    Some(reason),
                )
            }
        }
    }

    fn project_valid_task(&self, task: &TaskRecord) -> TaskProjection {
        let mut orphan_reasons: Vec<String> = Vec::new();
        let (source_device, orphan) = self.project_device(&task.source_device, "source");
        if let Some(reason) = orphan {
            orphan_reasons.push(reason);
        }
        let (source_instance, orphan) =
            self.project_instance(&task.source_instance, &task.source_device, "source");
        if let Some(reason) = orphan {
            orphan_reasons.push(reason);
        }
        let (target_device, orphan) = self.project_device(&task.target_device, "target");
        if let Some(reason) = orphan {
            orphan_reasons.push(reason);
        }
        let (target_instance, orphan) =
            self.project_instance(&task.target_instance, &task.target_device, "target");
        if let Some(reason) = orphan {
            orphan_reasons.push(reason);
        }

        let integrity = if orphan_reasons.is_empty() {
            TaskIntegrity::Valid
        } else {
            TaskIntegrity::Orphan {
                reason: orphan_reasons.join("; "),
            }
        };

        let steps = if task.steps.is_empty() {
            TaskField::Unknown {
                reason: "no step records registered".to_string(),
            }
        } else {
            TaskField::Known(task.steps.clone())
        };

        TaskProjection {
            task_id: task.task_id.clone(),
            state: TaskField::Known(task.state),
            cancel_requested: TaskField::Known(task.cancel_requested),
            source_device,
            source_instance,
            target_device,
            target_instance,
            instruction_summary: TaskField::Known(task.instruction_summary.clone()),
            steps,
            blocker: blocker_reason(task.blocker.as_ref(), task.state),
            result: result_field(task.result.as_ref(), task.state),
            updated_at_ms: TaskField::Known(task.updated_at_ms),
            integrity,
        }
    }

    fn missing_reason(&self, record: &ExternalTaskRecord, field: &str) -> String {
        record
            .field_reasons
            .get(field)
            .cloned()
            .unwrap_or_else(|| format!("missing field: {field}"))
    }

    fn project_external_device(
        &self,
        record: &ExternalTaskRecord,
        field: &str,
        missing: &mut Vec<String>,
        orphans: &mut Vec<String>,
    ) -> TaskField<String> {
        match record_device(record, field) {
            Some(device_id) => {
                if self.devices.contains_key(device_id) {
                    TaskField::Known(device_id.clone())
                } else {
                    let reason = format!("orphan: device '{device_id}' is not registered");
                    orphans.push(reason.clone());
                    TaskField::Unknown { reason }
                }
            }
            None => {
                missing.push(field.to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, field),
                }
            }
        }
    }

    fn project_external_instance(
        &self,
        record: &ExternalTaskRecord,
        field: &str,
        device_field: &str,
        missing: &mut Vec<String>,
        orphans: &mut Vec<String>,
    ) -> TaskField<String> {
        match record_instance(record, field) {
            Some(instance_id) => match self.instances.get(instance_id) {
                Some(inst) => {
                    if let Some(device_id) = record_device(record, device_field) {
                        if &inst.device_id != device_id {
                            let reason = format!(
                                "orphan: instance '{instance_id}' belongs to device '{}' not '{device_id}'",
                                inst.device_id
                            );
                            orphans.push(reason.clone());
                            return TaskField::Unknown { reason };
                        }
                    }
                    TaskField::Known(instance_id.clone())
                }
                None => {
                    let reason = format!("orphan: instance '{instance_id}' is not registered");
                    orphans.push(reason.clone());
                    TaskField::Unknown { reason }
                }
            },
            None => {
                missing.push(field.to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, field),
                }
            }
        }
    }

    fn project_external_task(&self, record: &ExternalTaskRecord) -> TaskProjection {
        let mut missing_fields: Vec<String> = Vec::new();
        let mut orphan_reasons: Vec<String> = Vec::new();
        let source_device = self.project_external_device(
            record,
            "source_device",
            &mut missing_fields,
            &mut orphan_reasons,
        );
        let source_instance = self.project_external_instance(
            record,
            "source_instance",
            "source_device",
            &mut missing_fields,
            &mut orphan_reasons,
        );
        let target_device = self.project_external_device(
            record,
            "target_device",
            &mut missing_fields,
            &mut orphan_reasons,
        );
        let target_instance = self.project_external_instance(
            record,
            "target_instance",
            "target_device",
            &mut missing_fields,
            &mut orphan_reasons,
        );

        let state = match record.state {
            Some(state) => TaskField::Known(state),
            None => {
                missing_fields.push("state".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "state"),
                }
            }
        };
        let cancel_requested = match record.cancel_requested {
            Some(value) => TaskField::Known(value),
            None => {
                missing_fields.push("cancel_requested".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "cancel_requested"),
                }
            }
        };
        let instruction_summary = match &record.instruction_summary {
            Some(value) => TaskField::Known(value.clone()),
            None => {
                missing_fields.push("instruction_summary".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "instruction_summary"),
                }
            }
        };
        let steps = match &record.steps {
            Some(steps) if !steps.is_empty() => {
                missing_fields.extend(record.steps_missing_fields.iter().cloned());
                TaskField::Known(steps.clone())
            }
            Some(_) => {
                missing_fields.push("steps".to_string());
                TaskField::Unknown {
                    reason: "no step records registered".to_string(),
                }
            }
            None => {
                missing_fields.push("steps".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "steps"),
                }
            }
        };
        let blocker = match &record.blocker {
            Some(blocker) => TaskField::Known(blocker.clone()),
            None => {
                missing_fields.push("blocker".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "blocker"),
                }
            }
        };
        let result = match &record.result {
            Some(result) => {
                missing_fields.extend(record.result_missing_fields.iter().cloned());
                TaskField::Known(result.clone())
            }
            None => {
                missing_fields.push("result".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "result"),
                }
            }
        };
        let updated_at_ms = match record.updated_at_ms {
            Some(value) => TaskField::Known(value),
            None => {
                missing_fields.push("updated_at_ms".to_string());
                TaskField::Unknown {
                    reason: self.missing_reason(record, "updated_at_ms"),
                }
            }
        };

        let integrity = if !orphan_reasons.is_empty() {
            TaskIntegrity::Orphan {
                reason: orphan_reasons.join("; "),
            }
        } else if !missing_fields.is_empty() {
            TaskIntegrity::Partial {
                reason: format!(
                    "{} field(s) unknown/missing: {}",
                    missing_fields.len(),
                    missing_fields.join(", ")
                ),
                missing_fields,
            }
        } else {
            TaskIntegrity::Valid
        };

        TaskProjection {
            task_id: record.task_id.clone(),
            state,
            cancel_requested,
            source_device,
            source_instance,
            target_device,
            target_instance,
            instruction_summary,
            steps,
            blocker,
            result,
            updated_at_ms,
            integrity,
        }
    }

    fn project_corrupt_record(&self, record: &CorruptRecord) -> TaskProjection {
        let hint_part = record
            .task_id_hint
            .as_ref()
            .map(|hint| format!("; task_id_hint={hint}"))
            .unwrap_or_default();
        let reason = format!(
            "corrupt record: {}{} (preview: {})",
            record.reason, hint_part, record.preview
        );
        TaskProjection {
            task_id: format!("corrupt:{}", record.record_id),
            state: TaskField::Unknown {
                reason: reason.clone(),
            },
            cancel_requested: TaskField::Unknown {
                reason: reason.clone(),
            },
            source_device: TaskField::Unknown {
                reason: reason.clone(),
            },
            source_instance: TaskField::Unknown {
                reason: reason.clone(),
            },
            target_device: TaskField::Unknown {
                reason: reason.clone(),
            },
            target_instance: TaskField::Unknown {
                reason: reason.clone(),
            },
            instruction_summary: TaskField::Unknown {
                reason: reason.clone(),
            },
            steps: TaskField::Unknown {
                reason: reason.clone(),
            },
            blocker: TaskField::Unknown {
                reason: reason.clone(),
            },
            result: TaskField::Unknown {
                reason: reason.clone(),
            },
            updated_at_ms: TaskField::Unknown { reason },
            integrity: TaskIntegrity::Corrupt {
                reason: record.reason.clone(),
            },
        }
    }
}

/// In-memory hub task registry implementing TASK-01, TASK-02, and TASK-05.
pub struct TaskHub {
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    state: Mutex<HubState>,
}

impl Default for TaskHub {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskHub {
    pub fn new() -> Self {
        Self::with_clock(Arc::new(system_now_ms))
    }

    pub fn with_clock(clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            clock,
            state: Mutex::new(HubState {
                devices: BTreeMap::new(),
                instances: BTreeMap::new(),
                sessions: BTreeMap::new(),
                scene_grants: BTreeSet::new(),
                tasks: BTreeMap::new(),
                idempotency: BTreeMap::new(),
                external_tasks: BTreeMap::new(),
                corrupt_records: Vec::new(),
                jumps: BTreeMap::new(),
                task_seq: 0,
                message_seq: 0,
                artifact_seq: 0,
                jump_seq: 0,
                corrupt_seq: 0,
                audit_seq: 0,
                audit: Vec::new(),
            }),
        }
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, HubState>, TaskHubError> {
        self.state.lock().map_err(|_| TaskHubError::Internal {
            reason: "task hub lock poisoned".to_string(),
        })
    }

    /// Register a device in the hub registry.
    pub fn register_device(&self, device_id: &str, label: &str) -> Result<(), TaskHubError> {
        let device_id = device_id.trim();
        if device_id.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "device_id must not be empty".to_string(),
            });
        }
        let mut state = self.lock_state()?;
        if state.devices.contains_key(device_id) {
            return Err(TaskHubError::InvalidRequest {
                reason: format!("device already registered: {device_id}"),
            });
        }
        state.devices.insert(
            device_id.to_string(),
            HubDevice {
                device_id: device_id.to_string(),
                label: label.to_string(),
                online: true,
            },
        );
        Ok(())
    }

    /// Toggle device online state (simulates connectivity changes).
    pub fn set_device_online(&self, device_id: &str, online: bool) -> Result<(), TaskHubError> {
        let mut state = self.lock_state()?;
        let device =
            state
                .devices
                .get_mut(device_id)
                .ok_or_else(|| TaskHubError::DeviceNotFound {
                    device_id: device_id.to_string(),
                })?;
        device.online = online;
        Ok(())
    }

    /// Register an agent/executor instance on a device.
    pub fn register_instance(
        &self,
        instance_id: &str,
        device_id: &str,
    ) -> Result<(), TaskHubError> {
        let instance_id = instance_id.trim();
        let device_id = device_id.trim();
        if instance_id.is_empty() || device_id.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "instance_id and device_id must not be empty".to_string(),
            });
        }
        let mut state = self.lock_state()?;
        if !state.devices.contains_key(device_id) {
            return Err(TaskHubError::DeviceNotFound {
                device_id: device_id.to_string(),
            });
        }
        if state.instances.contains_key(instance_id) {
            return Err(TaskHubError::InvalidRequest {
                reason: format!("instance already registered: {instance_id}"),
            });
        }
        state.instances.insert(
            instance_id.to_string(),
            HubInstance {
                instance_id: instance_id.to_string(),
                device_id: device_id.to_string(),
                online: true,
            },
        );
        Ok(())
    }

    /// Remove an instance from the registry (e.g. instance disappeared). Existing tasks keep
    /// referencing it and are projected as orphans instead of being dropped.
    pub fn unregister_instance(&self, instance_id: &str) -> Result<(), TaskHubError> {
        let mut state = self.lock_state()?;
        if state.instances.remove(instance_id).is_none() {
            return Err(TaskHubError::InstanceNotFound {
                instance_id: instance_id.to_string(),
            });
        }
        Ok(())
    }

    /// Toggle instance online state.
    pub fn set_instance_online(&self, instance_id: &str, online: bool) -> Result<(), TaskHubError> {
        let mut state = self.lock_state()?;
        let instance =
            state
                .instances
                .get_mut(instance_id)
                .ok_or_else(|| TaskHubError::InstanceNotFound {
                    instance_id: instance_id.to_string(),
                })?;
        instance.online = online;
        Ok(())
    }

    /// Bind a session id (provided by the transport layer) to an instance/peer identity.
    pub fn bind_session(
        &self,
        session_id: &str,
        instance_id: &str,
        peer_id: &str,
    ) -> Result<SessionBinding, TaskHubError> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "session_id must not be empty".to_string(),
            });
        }
        let mut state = self.lock_state()?;
        let instance = state.instances.get(instance_id).cloned().ok_or_else(|| {
            TaskHubError::InstanceNotFound {
                instance_id: instance_id.to_string(),
            }
        })?;
        if let Some(existing) = state.sessions.get(session_id) {
            if existing.instance_id == instance.instance_id
                && existing.device_id == instance.device_id
                && existing.peer_id == peer_id
            {
                return Ok(existing.clone());
            }
            return Err(TaskHubError::InvalidRequest {
                reason: format!("session already bound with a different identity: {session_id}"),
            });
        }
        let binding = SessionBinding {
            session_id: session_id.to_string(),
            device_id: instance.device_id,
            instance_id: instance.instance_id,
            peer_id: peer_id.to_string(),
        };
        state
            .sessions
            .insert(session_id.to_string(), binding.clone());
        Ok(binding)
    }

    /// Grant a grantee device access to jump into scenes on a target device (TASK-05).
    pub fn grant_scene_access(
        &self,
        grantee_device: &str,
        target_device: &str,
    ) -> Result<(), TaskHubError> {
        let mut state = self.lock_state()?;
        if !state.devices.contains_key(grantee_device) {
            return Err(TaskHubError::DeviceNotFound {
                device_id: grantee_device.to_string(),
            });
        }
        if !state.devices.contains_key(target_device) {
            return Err(TaskHubError::DeviceNotFound {
                device_id: target_device.to_string(),
            });
        }
        state
            .scene_grants
            .insert((grantee_device.to_string(), target_device.to_string()));
        Ok(())
    }

    /// Revoke a previously granted scene access pair.
    pub fn revoke_scene_access(&self, grantee_device: &str, target_device: &str) -> bool {
        let Ok(mut state) = self.lock_state() else {
            return false;
        };
        state
            .scene_grants
            .remove(&(grantee_device.to_string(), target_device.to_string()))
    }

    /// Dispatch a task to a target device/instance (TASK-02). Idempotency is scoped to
    /// `(source_device, source_instance, idempotency_key)`; keys from another source scope do
    /// not collide, and replay visibility is checked against task participants/executor.
    pub fn dispatch_task(&self, req: DispatchRequest) -> Result<DispatchOutcome, TaskHubError> {
        let idempotency_key = req.idempotency_key.trim().to_string();
        if idempotency_key.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "idempotency_key must not be empty".to_string(),
            });
        }
        if req.instruction_summary.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "instruction_summary must not be empty".to_string(),
            });
        }
        for (idx, title) in req.steps.iter().enumerate() {
            if title.trim().is_empty() {
                return Err(TaskHubError::InvalidRequest {
                    reason: format!("step[{}] title must not be empty", idx + 1),
                });
            }
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let source = state.session(&req.source_session)?;
        let fingerprint = dispatch_fingerprint(&source.device_id, &source.instance_id, &req);
        let scope = (
            source.device_id.clone(),
            source.instance_id.clone(),
            idempotency_key.clone(),
        );
        if let Some(existing_id) = state.idempotency.get(&scope).cloned() {
            let (visible, reused_outcome, fingerprint_matches) =
                {
                    let task = state.tasks.get(&existing_id).ok_or_else(|| {
                        TaskHubError::TaskNotFound {
                            task_id: existing_id.clone(),
                        }
                    })?;
                    let visible = binding_is_participant(task, &source.session_id)
                        || binding_is_executor(task, &source);
                    (
                        visible,
                        DispatchOutcome {
                            task_id: task.task_id.clone(),
                            reused: true,
                            state: task.state,
                        },
                        task.idempotency_key == idempotency_key
                            && task.source_device == source.device_id
                            && task.source_instance == source.instance_id
                            && task.idempotency_fingerprint == fingerprint,
                    )
                };
            if fingerprint_matches {
                if !visible {
                    state.push_audit(
                        now,
                        "task.dispatch_replay_rejected",
                        Some(&existing_id),
                        None,
                        Some(&source.session_id),
                        Some(&source.device_id),
                        false,
                        "idempotency replay caller is not a task participant",
                    );
                    return Err(TaskHubError::PermissionDenied {
                        reason: participant_denied_reason(&existing_id, &source.session_id),
                    });
                }
                return Ok(reused_outcome);
            }
            return Err(TaskHubError::IdempotencyConflict { idempotency_key });
        }
        let target_instance = state
            .instances
            .get(&req.target_instance)
            .cloned()
            .ok_or_else(|| TaskHubError::InstanceNotFound {
                instance_id: req.target_instance.clone(),
            })?;
        if target_instance.device_id != req.target_device {
            return Err(TaskHubError::InstanceNotFound {
                instance_id: req.target_instance.clone(),
            });
        }
        let target_device = state
            .devices
            .get(&req.target_device)
            .cloned()
            .ok_or_else(|| TaskHubError::DeviceNotFound {
                device_id: req.target_device.clone(),
            })?;
        if !target_device.online {
            return Err(TaskHubError::DeviceOffline {
                device_id: target_device.device_id,
            });
        }
        if !target_instance.online {
            return Err(TaskHubError::InstanceOffline {
                instance_id: target_instance.instance_id,
            });
        }

        state.task_seq += 1;
        let task_id = format!("task-{:04}", state.task_seq);
        let steps: Vec<TaskStep> = req
            .steps
            .iter()
            .enumerate()
            .map(|(idx, title)| TaskStep {
                step_id: format!("step-{}", idx + 1),
                title: title.clone(),
                state: StepState::Pending,
                updated_at_ms: TaskField::Known(now),
                note: None,
            })
            .collect();
        let mut task = TaskRecord {
            task_id: task_id.clone(),
            state: HubTaskState::Queued,
            cancel_requested: false,
            source_session: source.session_id.clone(),
            source_device: source.device_id.clone(),
            source_instance: source.instance_id.clone(),
            target_device: req.target_device.clone(),
            target_instance: req.target_instance.clone(),
            instruction_summary: req.instruction_summary.clone(),
            steps,
            blocker: None,
            blocker_history: Vec::new(),
            result: None,
            artifacts: Vec::new(),
            messages: Vec::new(),
            attachments: BTreeMap::new(),
            invited_sessions: BTreeSet::new(),
            transitions: Vec::new(),
            late_receipts: Vec::new(),
            scene_returns: Vec::new(),
            created_at_ms: now,
            updated_at_ms: now,
            idempotency_key: idempotency_key.clone(),
            idempotency_fingerprint: fingerprint,
        };
        task.record_transition(
            None,
            HubTaskState::Queued,
            now,
            &source.session_id,
            &source.device_id,
            "dispatched",
        );
        state.tasks.insert(task_id.clone(), task);
        state.idempotency.insert(scope, task_id.clone());
        state.push_audit(
            now,
            "task.dispatched",
            Some(&task_id),
            None,
            Some(&source.session_id),
            Some(&source.device_id),
            true,
            format!(
                "target_device={} target_instance={}",
                req.target_device, req.target_instance
            ),
        );
        Ok(DispatchOutcome {
            task_id,
            reused: false,
            state: HubTaskState::Queued,
        })
    }

    /// Fetch the current state of a task (TASK-02 helper).
    pub fn task_state(&self, task_id: &str) -> Result<HubTaskState, TaskHubError> {
        let state = self.lock_state()?;
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        Ok(task.state)
    }

    /// Start a queued task; only the target executor session may start it.
    pub fn start_task(&self, task_id: &str, executor_session: &str) -> Result<(), TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let task = state
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        if !binding_is_executor(task, &binding) {
            return Err(TaskHubError::NotExecutor {
                task_id: task_id.to_string(),
                session_id: executor_session.to_string(),
            });
        }
        if task.state != HubTaskState::Queued {
            return Err(TaskHubError::InvalidTransition {
                task_id: task_id.to_string(),
                from: task.state,
                to: HubTaskState::Running,
            });
        }
        let from = task.state;
        task.state = HubTaskState::Running;
        task.updated_at_ms = now;
        task.record_transition(
            Some(from),
            HubTaskState::Running,
            now,
            &binding.session_id,
            &binding.device_id,
            "started by executor",
        );
        Ok(())
    }

    /// Update a step's state/timestamp; executor only. Rejected as late receipt after cancel.
    pub fn update_step(
        &self,
        task_id: &str,
        executor_session: &str,
        step_id: &str,
        new_state: StepState,
        note: Option<&str>,
    ) -> Result<TaskStep, TaskHubError> {
        enum StepOutcome {
            Late(HubTaskState),
            InvalidState(HubTaskState),
            Updated(TaskStep),
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let outcome = {
            let task = state
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            if !binding_is_executor(task, &binding) {
                return Err(TaskHubError::NotExecutor {
                    task_id: task_id.to_string(),
                    session_id: executor_session.to_string(),
                });
            }
            if matches!(
                task.state,
                HubTaskState::CancelRequested | HubTaskState::Cancelled
            ) {
                let task_state = task.state;
                task.late_receipts.push(RejectedLateReceipt {
                    at_ms: now,
                    actor_session: executor_session.to_string(),
                    kind: LateReceiptKind::StepUpdate,
                    attempted_state: None,
                    detail: format!(
                        "late step update '{step_id}' rejected in state {}",
                        task_state.as_str()
                    ),
                });
                StepOutcome::Late(task_state)
            } else if !matches!(task.state, HubTaskState::Running | HubTaskState::Blocked) {
                StepOutcome::InvalidState(task.state)
            } else {
                let step = task
                    .steps
                    .iter_mut()
                    .find(|s| s.step_id == step_id)
                    .ok_or_else(|| TaskHubError::StepNotFound {
                        task_id: task_id.to_string(),
                        step_id: step_id.to_string(),
                    })?;
                step.state = new_state;
                step.updated_at_ms = TaskField::Known(now);
                step.note = note.map(ToString::to_string);
                let updated = step.clone();
                task.updated_at_ms = now;
                StepOutcome::Updated(updated)
            }
        };
        match outcome {
            StepOutcome::Updated(step) => Ok(step),
            StepOutcome::InvalidState(current) => Err(TaskHubError::InvalidRequest {
                reason: format!("cannot update step in state {}", current.as_str()),
            }),
            StepOutcome::Late(current) => {
                state.push_audit(
                    now,
                    "task.late_receipt_rejected",
                    Some(task_id),
                    None,
                    Some(executor_session),
                    Some(&binding.device_id),
                    false,
                    format!("late step update rejected (state={})", current.as_str()),
                );
                Err(TaskHubError::LateReceiptAfterCancel {
                    task_id: task_id.to_string(),
                    attempted: current,
                })
            }
        }
    }

    /// Block a running task with an explicit blocker (TASK-01/TASK-05).
    pub fn block_task(
        &self,
        task_id: &str,
        executor_session: &str,
        blocker: TaskBlocker,
    ) -> Result<(), TaskHubError> {
        if blocker.reason.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "blocker reason must not be empty".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let task = state
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        if !binding_is_executor(task, &binding) {
            return Err(TaskHubError::NotExecutor {
                task_id: task_id.to_string(),
                session_id: executor_session.to_string(),
            });
        }
        if task.state != HubTaskState::Running {
            return Err(TaskHubError::InvalidTransition {
                task_id: task_id.to_string(),
                from: task.state,
                to: HubTaskState::Blocked,
            });
        }
        let from = task.state;
        task.state = HubTaskState::Blocked;
        task.blocker = Some(blocker.clone());
        task.blocker_history.push(blocker);
        task.updated_at_ms = now;
        task.record_transition(
            Some(from),
            HubTaskState::Blocked,
            now,
            &binding.session_id,
            &binding.device_id,
            "blocked by executor",
        );
        Ok(())
    }

    /// Resume a blocked task; blocker info remains in blocker history.
    pub fn resume_task(&self, task_id: &str, executor_session: &str) -> Result<(), TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let task = state
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        if !binding_is_executor(task, &binding) {
            return Err(TaskHubError::NotExecutor {
                task_id: task_id.to_string(),
                session_id: executor_session.to_string(),
            });
        }
        if task.state != HubTaskState::Blocked {
            return Err(TaskHubError::InvalidTransition {
                task_id: task_id.to_string(),
                from: task.state,
                to: HubTaskState::Running,
            });
        }
        let from = task.state;
        task.state = HubTaskState::Running;
        task.blocker = None;
        task.updated_at_ms = now;
        task.record_transition(
            Some(from),
            HubTaskState::Running,
            now,
            &binding.session_id,
            &binding.device_id,
            "resumed by executor",
        );
        Ok(())
    }

    fn reject_late_receipt_locked(
        state: &mut HubState,
        task_id: &str,
        executor_session: &str,
        device_id: &str,
        receipt: RejectedLateReceipt,
    ) {
        let at_ms = receipt.at_ms;
        let detail = receipt.detail.clone();
        if let Some(task) = state.tasks.get_mut(task_id) {
            task.late_receipts.push(receipt);
        }
        state.push_audit(
            at_ms,
            "task.late_receipt_rejected",
            Some(task_id),
            None,
            Some(executor_session),
            Some(device_id),
            false,
            detail,
        );
    }

    /// Complete a running task with a result; executor only. Late receipts after cancellation
    /// are rejected and recorded without changing the cancelled/cancel-requested state.
    pub fn complete_task(
        &self,
        task_id: &str,
        executor_session: &str,
        summary: &str,
    ) -> Result<(), TaskHubError> {
        if summary.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "completion summary must not be empty".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let outcome = {
            let task = state
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            if !binding_is_executor(task, &binding) {
                return Err(TaskHubError::NotExecutor {
                    task_id: task_id.to_string(),
                    session_id: executor_session.to_string(),
                });
            }
            if matches!(
                task.state,
                HubTaskState::CancelRequested | HubTaskState::Cancelled
            ) {
                Some(task.state)
            } else if task.state != HubTaskState::Running {
                return Err(TaskHubError::InvalidTransition {
                    task_id: task_id.to_string(),
                    from: task.state,
                    to: HubTaskState::Succeeded,
                });
            } else {
                let from = task.state;
                task.state = HubTaskState::Succeeded;
                task.result = Some(TaskResult {
                    summary: summary.to_string(),
                    detail: None,
                    completed_at_ms: TaskField::Known(now),
                });
                task.updated_at_ms = now;
                task.record_transition(
                    Some(from),
                    HubTaskState::Succeeded,
                    now,
                    &binding.session_id,
                    &binding.device_id,
                    "completed by executor",
                );
                None
            }
        };
        if let Some(current) = outcome {
            Self::reject_late_receipt_locked(
                &mut state,
                task_id,
                executor_session,
                &binding.device_id,
                RejectedLateReceipt {
                    at_ms: now,
                    actor_session: executor_session.to_string(),
                    kind: LateReceiptKind::Completion,
                    attempted_state: Some(HubTaskState::Succeeded),
                    detail: format!(
                        "late completion receipt rejected in state {}",
                        current.as_str()
                    ),
                },
            );
            return Err(TaskHubError::LateReceiptAfterCancel {
                task_id: task_id.to_string(),
                attempted: HubTaskState::Succeeded,
            });
        }
        state.push_audit(
            now,
            "task.completed",
            Some(task_id),
            None,
            Some(executor_session),
            Some(&binding.device_id),
            true,
            format!("summary={}", truncate_preview(summary, 160)),
        );
        Ok(())
    }

    /// Fail a running/blocked task with a failure reason; executor only.
    pub fn fail_task(
        &self,
        task_id: &str,
        executor_session: &str,
        reason: &str,
    ) -> Result<(), TaskHubError> {
        if reason.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "failure reason must not be empty".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let outcome = {
            let task = state
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            if !binding_is_executor(task, &binding) {
                return Err(TaskHubError::NotExecutor {
                    task_id: task_id.to_string(),
                    session_id: executor_session.to_string(),
                });
            }
            if matches!(
                task.state,
                HubTaskState::CancelRequested | HubTaskState::Cancelled
            ) {
                Some(task.state)
            } else if !matches!(task.state, HubTaskState::Running | HubTaskState::Blocked) {
                return Err(TaskHubError::InvalidTransition {
                    task_id: task_id.to_string(),
                    from: task.state,
                    to: HubTaskState::Failed,
                });
            } else {
                let from = task.state;
                task.state = HubTaskState::Failed;
                task.blocker = None;
                task.result = Some(TaskResult {
                    summary: reason.to_string(),
                    detail: None,
                    completed_at_ms: TaskField::Known(now),
                });
                task.updated_at_ms = now;
                task.record_transition(
                    Some(from),
                    HubTaskState::Failed,
                    now,
                    &binding.session_id,
                    &binding.device_id,
                    "failed by executor",
                );
                None
            }
        };
        if let Some(current) = outcome {
            Self::reject_late_receipt_locked(
                &mut state,
                task_id,
                executor_session,
                &binding.device_id,
                RejectedLateReceipt {
                    at_ms: now,
                    actor_session: executor_session.to_string(),
                    kind: LateReceiptKind::Failure,
                    attempted_state: Some(HubTaskState::Failed),
                    detail: format!(
                        "late failure receipt rejected in state {}",
                        current.as_str()
                    ),
                },
            );
            return Err(TaskHubError::LateReceiptAfterCancel {
                task_id: task_id.to_string(),
                attempted: HubTaskState::Failed,
            });
        }
        state.push_audit(
            now,
            "task.failed",
            Some(task_id),
            None,
            Some(executor_session),
            Some(&binding.device_id),
            true,
            format!("reason={}", truncate_preview(reason, 160)),
        );
        Ok(())
    }

    /// Request cancellation. Cancellation authority belongs to the executor:
    /// - queued tasks may be cancelled immediately by the initiator or executor;
    /// - running/blocked tasks become `CancelRequested` when requested by the initiator side,
    ///   and only the executor can confirm `Cancelled`.
    pub fn cancel_task(
        &self,
        task_id: &str,
        actor_session: &str,
    ) -> Result<CancelOutcome, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(actor_session)?;
        let (is_executor, is_participant, current) = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            (
                binding_is_executor(task, &binding),
                binding_is_participant(task, actor_session),
                task.state,
            )
        };
        if !is_executor && !is_participant {
            state.push_audit(
                now,
                "task.cancel_rejected",
                Some(task_id),
                None,
                Some(actor_session),
                Some(&binding.device_id),
                false,
                "session is neither executor nor participant",
            );
            return Err(TaskHubError::PermissionDenied {
                reason: format!("session {actor_session} cannot cancel task {task_id}"),
            });
        }
        let (next, reason, audit_action) = match current {
            HubTaskState::Queued => {
                if is_executor {
                    (
                        HubTaskState::Cancelled,
                        "cancelled by executor before start",
                        "task.cancelled",
                    )
                } else {
                    (
                        HubTaskState::Cancelled,
                        "cancelled before start",
                        "task.cancelled",
                    )
                }
            }
            HubTaskState::Running | HubTaskState::Blocked => {
                if is_executor {
                    (
                        HubTaskState::Cancelled,
                        "cancelled by executor",
                        "task.cancelled",
                    )
                } else {
                    (
                        HubTaskState::CancelRequested,
                        "cancel requested by initiator side; awaiting executor confirmation",
                        "task.cancel_requested",
                    )
                }
            }
            HubTaskState::CancelRequested => {
                if is_executor {
                    (
                        HubTaskState::Cancelled,
                        "cancel confirmed by executor",
                        "task.cancelled",
                    )
                } else {
                    return Ok(CancelOutcome {
                        task_id: task_id.to_string(),
                        state: HubTaskState::CancelRequested,
                        cancel_requested: true,
                        confirmed: false,
                    });
                }
            }
            HubTaskState::Cancelled => {
                return Ok(CancelOutcome {
                    task_id: task_id.to_string(),
                    state: HubTaskState::Cancelled,
                    cancel_requested: true,
                    confirmed: true,
                });
            }
            HubTaskState::Succeeded | HubTaskState::Failed => {
                return Err(TaskHubError::InvalidTransition {
                    task_id: task_id.to_string(),
                    from: current,
                    to: HubTaskState::Cancelled,
                });
            }
        };
        {
            let task = state
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            task.state = next;
            task.cancel_requested = true;
            task.updated_at_ms = now;
            task.record_transition(
                Some(current),
                next,
                now,
                &binding.session_id,
                &binding.device_id,
                reason,
            );
        }
        state.push_audit(
            now,
            audit_action,
            Some(task_id),
            None,
            Some(actor_session),
            Some(&binding.device_id),
            true,
            reason,
        );
        Ok(CancelOutcome {
            task_id: task_id.to_string(),
            state: next,
            cancel_requested: true,
            confirmed: next == HubTaskState::Cancelled,
        })
    }

    /// Confirm cancellation of a `CancelRequested` task; executor only.
    pub fn confirm_cancel(
        &self,
        task_id: &str,
        executor_session: &str,
    ) -> Result<CancelOutcome, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let task = state
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        if !binding_is_executor(task, &binding) {
            return Err(TaskHubError::NotExecutor {
                task_id: task_id.to_string(),
                session_id: executor_session.to_string(),
            });
        }
        if task.state == HubTaskState::Cancelled {
            return Ok(CancelOutcome {
                task_id: task_id.to_string(),
                state: HubTaskState::Cancelled,
                cancel_requested: true,
                confirmed: true,
            });
        }
        if task.state != HubTaskState::CancelRequested {
            return Err(TaskHubError::InvalidTransition {
                task_id: task_id.to_string(),
                from: task.state,
                to: HubTaskState::Cancelled,
            });
        }
        let from = task.state;
        task.state = HubTaskState::Cancelled;
        task.cancel_requested = true;
        task.updated_at_ms = now;
        task.record_transition(
            Some(from),
            HubTaskState::Cancelled,
            now,
            &binding.session_id,
            &binding.device_id,
            "cancel confirmed by executor",
        );
        state.push_audit(
            now,
            "task.cancelled",
            Some(task_id),
            None,
            Some(executor_session),
            Some(&binding.device_id),
            true,
            "cancel confirmed by executor",
        );
        Ok(CancelOutcome {
            task_id: task_id.to_string(),
            state: HubTaskState::Cancelled,
            cancel_requested: true,
            confirmed: true,
        })
    }

    /// Publish an artifact from the executor; late artifacts after cancellation are rejected
    /// and recorded.
    pub fn publish_artifact(
        &self,
        task_id: &str,
        executor_session: &str,
        mime_type: &str,
        content: Vec<u8>,
        metadata: Value,
    ) -> Result<TaskArtifact, TaskHubError> {
        if mime_type.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "mime_type must not be empty".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(executor_session)?;
        let current = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            if !binding_is_executor(task, &binding) {
                return Err(TaskHubError::NotExecutor {
                    task_id: task_id.to_string(),
                    session_id: executor_session.to_string(),
                });
            }
            task.state
        };
        if matches!(
            current,
            HubTaskState::CancelRequested | HubTaskState::Cancelled
        ) {
            Self::reject_late_receipt_locked(
                &mut state,
                task_id,
                executor_session,
                &binding.device_id,
                RejectedLateReceipt {
                    at_ms: now,
                    actor_session: executor_session.to_string(),
                    kind: LateReceiptKind::Artifact,
                    attempted_state: Some(HubTaskState::Succeeded),
                    detail: format!(
                        "late artifact publish rejected in state {}",
                        current.as_str()
                    ),
                },
            );
            return Err(TaskHubError::LateReceiptAfterCancel {
                task_id: task_id.to_string(),
                attempted: HubTaskState::Succeeded,
            });
        }
        if !matches!(
            current,
            HubTaskState::Running | HubTaskState::Blocked | HubTaskState::Succeeded
        ) {
            return Err(TaskHubError::InvalidRequest {
                reason: format!("cannot publish artifact in state {}", current.as_str()),
            });
        }
        state.artifact_seq += 1;
        let artifact_id = format!("artifact-{:04}", state.artifact_seq);
        let sha256 = sha256_hex(&content);
        let artifact = TaskArtifact {
            artifact_id,
            sha256,
            size_bytes: content.len(),
            mime_type: mime_type.to_string(),
            content,
            metadata,
            published_at_ms: now,
        };
        {
            let task = state
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            task.artifacts.push(artifact.clone());
            task.updated_at_ms = now;
        }
        Ok(artifact)
    }

    /// Fetch artifacts for a task; only participants (source/attached/executor) may read.
    pub fn fetch_artifacts(
        &self,
        task_id: &str,
        viewer_session: &str,
    ) -> Result<Vec<TaskArtifact>, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(viewer_session)?;
        let allowed = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            binding_is_participant(task, viewer_session) || binding_is_executor(task, &binding)
        };
        if !allowed {
            let reason = participant_denied_reason(task_id, viewer_session);
            state.push_audit(
                now,
                "task.artifacts_read_rejected",
                Some(task_id),
                None,
                Some(viewer_session),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        Ok(task.artifacts.clone())
    }

    /// Explicitly invite/grant another registered session access to a task context. Only an
    /// existing participant (source/attached) or the bound executor may grant access.
    pub fn grant_task_participant(
        &self,
        task_id: &str,
        granter_session: &str,
        grantee_session: &str,
    ) -> Result<(), TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let granter = state.session(granter_session)?;
        let grantee = state.session(grantee_session)?;
        let (allowed, already_participant) = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            let allowed = binding_is_participant(task, granter_session)
                || binding_is_executor(task, &granter);
            let already = binding_is_participant(task, grantee_session)
                || binding_is_executor(task, &grantee);
            (allowed, already)
        };
        if !allowed {
            let reason = format!(
                "session {granter_session} is not authorized to grant participants for task {task_id}"
            );
            state.push_audit(
                now,
                "task.participant_grant_rejected",
                Some(task_id),
                None,
                Some(granter_session),
                Some(&granter.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        if !already_participant {
            if let Some(task) = state.tasks.get_mut(task_id) {
                task.invited_sessions.insert(grantee_session.to_string());
            }
        }
        state.push_audit(
            now,
            "task.participant_granted",
            Some(task_id),
            None,
            Some(granter_session),
            Some(&granter.device_id),
            true,
            format!("granted participant session {grantee_session}"),
        );
        Ok(())
    }

    /// Attach a registered session (another device) to an existing task context (TASK-02).
    /// Only sessions on the source/target device, the bound executor, or explicitly invited
    /// sessions may attach; unrelated devices are rejected with `PermissionDenied`.
    pub fn attach_task(
        &self,
        task_id: &str,
        session_id: &str,
    ) -> Result<TaskAttachment, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(session_id)?;
        let allowed = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            binding.device_id == task.source_device
                || binding.device_id == task.target_device
                || binding_is_executor(task, &binding)
                || task.source_session == session_id
                || task.attachments.contains_key(session_id)
                || task.invited_sessions.contains(session_id)
        };
        if !allowed {
            let reason =
                format!("session {session_id} is not authorized to attach to task {task_id}");
            state.push_audit(
                now,
                "task.attach_rejected",
                Some(task_id),
                None,
                Some(session_id),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        let device_online = matches!(state.devices.get(&binding.device_id), Some(d) if d.online);
        if !device_online {
            return Err(TaskHubError::DeviceOffline {
                device_id: binding.device_id,
            });
        }
        let attachment = {
            let task = state
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            if task.source_session == session_id {
                return Ok(TaskAttachment {
                    task_id: task_id.to_string(),
                    session_id: session_id.to_string(),
                    device_id: binding.device_id,
                    instance_id: binding.instance_id,
                    attached_at_ms: task.created_at_ms,
                    already_attached: true,
                });
            }
            if let Some(existing) = task.attachments.get(session_id) {
                let mut copy = existing.clone();
                copy.already_attached = true;
                return Ok(copy);
            }
            let attachment = TaskAttachment {
                task_id: task_id.to_string(),
                session_id: session_id.to_string(),
                device_id: binding.device_id.clone(),
                instance_id: binding.instance_id.clone(),
                attached_at_ms: now,
                already_attached: false,
            };
            task.invited_sessions.remove(session_id);
            task.attachments
                .insert(session_id.to_string(), attachment.clone());
            task.updated_at_ms = now;
            attachment
        };
        state.push_audit(
            now,
            "task.attached",
            Some(task_id),
            None,
            Some(session_id),
            Some(&binding.device_id),
            true,
            format!(
                "session attached to task context on device {}",
                binding.device_id
            ),
        );
        Ok(attachment)
    }

    /// Post a message into the task's shared conversation history. History is stored once on
    /// the task; attaching sessions do not copy it, and unrelated sessions are rejected.
    pub fn post_task_message(
        &self,
        task_id: &str,
        session_id: &str,
        text: &str,
    ) -> Result<TaskMessage, TaskHubError> {
        if text.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "message text must not be empty".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(session_id)?;
        let allowed = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            binding_is_participant(task, session_id) || binding_is_executor(task, &binding)
        };
        if !allowed {
            let reason = participant_denied_reason(task_id, session_id);
            state.push_audit(
                now,
                "task.message_rejected",
                Some(task_id),
                None,
                Some(session_id),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        state.message_seq += 1;
        let message_id = format!("msg-{:04}", state.message_seq);
        let message = TaskMessage {
            message_id,
            task_id: task_id.to_string(),
            session_id: session_id.to_string(),
            device_id: binding.device_id.clone(),
            text: text.to_string(),
            at_ms: now,
        };
        if let Some(task) = state.tasks.get_mut(task_id) {
            task.messages.push(message.clone());
            task.updated_at_ms = now;
        }
        Ok(message)
    }

    /// Read the shared conversation history of a task; participants/executor only.
    pub fn task_messages(
        &self,
        task_id: &str,
        viewer_session: &str,
    ) -> Result<Vec<TaskMessage>, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(viewer_session)?;
        let allowed = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            binding_is_participant(task, viewer_session) || binding_is_executor(task, &binding)
        };
        if !allowed {
            let reason = participant_denied_reason(task_id, viewer_session);
            state.push_audit(
                now,
                "task.messages_read_rejected",
                Some(task_id),
                None,
                Some(viewer_session),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        Ok(task.messages.clone())
    }

    fn require_task_participant(
        state: &mut HubState,
        now: u64,
        task_id: &str,
        viewer_session: &str,
        binding: &SessionBinding,
    ) -> Result<(), TaskHubError> {
        let allowed = {
            let task = state
                .tasks
                .get(task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.to_string(),
                })?;
            binding_is_participant(task, viewer_session) || binding_is_executor(task, binding)
        };
        if allowed {
            return Ok(());
        }
        let reason = participant_denied_reason(task_id, viewer_session);
        state.push_audit(
            now,
            "task.metadata_read_rejected",
            Some(task_id),
            None,
            Some(viewer_session),
            Some(&binding.device_id),
            false,
            &reason,
        );
        Err(TaskHubError::PermissionDenied { reason })
    }

    /// Read recorded state transitions of a task; participants/executor only.
    pub fn task_transitions(
        &self,
        task_id: &str,
        viewer_session: &str,
    ) -> Result<Vec<StateTransition>, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(viewer_session)?;
        Self::require_task_participant(&mut state, now, task_id, viewer_session, &binding)?;
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        Ok(task.transitions.clone())
    }

    /// Read late receipts rejected after cancellation for a task; participants/executor only.
    pub fn rejected_late_receipts(
        &self,
        task_id: &str,
        viewer_session: &str,
    ) -> Result<Vec<RejectedLateReceipt>, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(viewer_session)?;
        Self::require_task_participant(&mut state, now, task_id, viewer_session, &binding)?;
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        Ok(task.late_receipts.clone())
    }

    /// Import an external/legacy task record as JSON. Invalid JSON or missing task id records
    /// become explicit corrupt entries; partial/orphan records are projected with `Unknown`
    /// fields instead of being dropped from the overview.
    pub fn import_external_task(&self, raw_json: &str) -> Result<String, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let corrupt =
            |state: &mut HubState, hint: Option<String>, reason: String, preview: &str| {
                state.corrupt_seq += 1;
                let record_id = format!("corrupt-{:04}", state.corrupt_seq);
                state.corrupt_records.push(CorruptRecord {
                    record_id: record_id.clone(),
                    task_id_hint: hint,
                    reason,
                    preview: truncate_preview(preview, 120),
                });
                format!("corrupt:{record_id}")
            };
        let parsed: Value = match serde_json::from_str(raw_json) {
            Ok(value) => value,
            Err(err) => {
                let id = corrupt(&mut state, None, format!("invalid JSON: {err}"), raw_json);
                return Ok(id);
            }
        };
        let Some(obj) = parsed.as_object() else {
            let id = corrupt(
                &mut state,
                None,
                "record is not a JSON object".to_string(),
                raw_json,
            );
            return Ok(id);
        };
        let task_id_opt = obj
            .get("task_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let Some(task_id) = task_id_opt else {
            let id = corrupt(
                &mut state,
                None,
                "missing or empty task_id".to_string(),
                raw_json,
            );
            return Ok(id);
        };
        if task_id.starts_with("corrupt:") {
            state.push_audit(
                now,
                "task.external_import_rejected",
                Some(&task_id),
                None,
                None,
                None,
                false,
                "task_id uses reserved corrupt: prefix",
            );
            return Err(TaskHubError::InvalidRequest {
                reason: "task_id must not start with reserved prefix 'corrupt:'".to_string(),
            });
        }
        if state.tasks.contains_key(&task_id) || state.external_tasks.contains_key(&task_id) {
            let id = corrupt(
                &mut state,
                Some(task_id.clone()),
                format!("duplicate task_id: {task_id}"),
                raw_json,
            );
            return Ok(id);
        }

        let mut field_reasons: BTreeMap<String, String> = BTreeMap::new();
        let source_device = read_optional_string(obj, "source_device", &mut field_reasons);
        let source_instance = read_optional_string(obj, "source_instance", &mut field_reasons);
        let target_device = read_optional_string(obj, "target_device", &mut field_reasons);
        let target_instance = read_optional_string(obj, "target_instance", &mut field_reasons);
        let instruction_summary =
            read_optional_string(obj, "instruction_summary", &mut field_reasons);

        let state_field = match obj.get("state") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => match parse_hub_state(raw) {
                Some(state) => Some(state),
                None => {
                    field_reasons
                        .insert("state".to_string(), format!("invalid state value: {raw}"));
                    None
                }
            },
            Some(_) => {
                field_reasons.insert(
                    "state".to_string(),
                    "invalid field: state must be a string".to_string(),
                );
                None
            }
        };
        let cancel_requested = match obj.get("cancel_requested") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(value)) => Some(*value),
            Some(_) => {
                field_reasons.insert(
                    "cancel_requested".to_string(),
                    "invalid field: cancel_requested must be a boolean".to_string(),
                );
                None
            }
        };
        let updated_at_ms = match obj.get("updated_at_ms") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_u64() {
                Some(ts) => Some(ts),
                None => {
                    field_reasons.insert(
                        "updated_at_ms".to_string(),
                        "invalid field: updated_at_ms must be unsigned integer".to_string(),
                    );
                    None
                }
            },
        };
        let (steps, steps_missing_fields) = match obj.get("steps") {
            None | Some(Value::Null) => (None, Vec::new()),
            Some(value) => match parse_external_steps(value) {
                Ok((steps, missing)) => (Some(steps), missing),
                Err(err) => {
                    field_reasons.insert("steps".to_string(), format!("invalid steps: {err}"));
                    (None, Vec::new())
                }
            },
        };
        let blocker = match obj.get("blocker") {
            None | Some(Value::Null) => None,
            Some(value) => match parse_external_blocker(value) {
                Ok(blocker) => Some(blocker),
                Err(err) => {
                    field_reasons.insert("blocker".to_string(), format!("invalid blocker: {err}"));
                    None
                }
            },
        };
        let (result, result_missing_fields) = match obj.get("result") {
            None | Some(Value::Null) => (None, Vec::new()),
            Some(value) => match parse_external_result(value) {
                Ok((result, missing)) => (Some(result), missing),
                Err(err) => {
                    field_reasons.insert("result".to_string(), format!("invalid result: {err}"));
                    (None, Vec::new())
                }
            },
        };

        let record = ExternalTaskRecord {
            task_id: task_id.clone(),
            state: state_field,
            cancel_requested,
            source_device,
            source_instance,
            target_device,
            target_instance,
            instruction_summary,
            steps,
            steps_missing_fields,
            blocker,
            result,
            result_missing_fields,
            updated_at_ms,
            field_reasons,
        };
        state.external_tasks.insert(task_id.clone(), record);
        Ok(task_id)
    }

    /// Project a single task (valid, imported external, or corrupt record).
    pub fn project_task(&self, task_id: &str) -> Result<TaskProjection, TaskHubError> {
        let state = self.lock_state()?;
        if let Some(task) = state.tasks.get(task_id) {
            return Ok(state.project_valid_task(task));
        }
        if let Some(record) = state.external_tasks.get(task_id) {
            return Ok(state.project_external_task(record));
        }
        if let Some(corrupt) = state
            .corrupt_records
            .iter()
            .find(|record| format!("corrupt:{}", record.record_id) == task_id)
        {
            return Ok(state.project_corrupt_record(corrupt));
        }
        Err(TaskHubError::TaskNotFound {
            task_id: task_id.to_string(),
        })
    }

    /// Network-wide task overview (TASK-01). Every registered task/record appears unless a
    /// device filter excludes it; ordering is deterministic (updated_at desc, task_id asc).
    pub fn list_overview(&self, query: &TaskOverviewQuery) -> Result<TaskOverview, TaskHubError> {
        let now = self.now_ms();
        let state = self.lock_state()?;
        if let Some(viewer) = &query.viewer_session {
            let _ = state.session(viewer)?;
        }
        let mut entries: Vec<TaskProjection> = Vec::new();
        for task in state.tasks.values() {
            entries.push(state.project_valid_task(task));
        }
        for record in state.external_tasks.values() {
            entries.push(state.project_external_task(record));
        }
        for record in &state.corrupt_records {
            entries.push(state.project_corrupt_record(record));
        }
        let total_registered = entries.len();
        if let Some(device_id) = &query.device_id {
            entries.retain(|entry| {
                let source_match = entry
                    .source_device
                    .known()
                    .map(|d| d == device_id)
                    .unwrap_or(false);
                let target_match = entry
                    .target_device
                    .known()
                    .map(|d| d == device_id)
                    .unwrap_or(false);
                source_match || target_match
            });
        }
        entries.sort_by(|a, b| {
            b.updated_at_sort_key()
                .cmp(&a.updated_at_sort_key())
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        Ok(TaskOverview {
            generated_at_ms: now,
            total_registered,
            entries,
        })
    }

    /// Request a "jump to scene" descriptor from a blocked task (TASK-05). Does not open any
    /// real window; returns an explicit open request/capability descriptor after authorization.
    pub fn request_scene_jump(
        &self,
        task_id: &str,
        requester_session: &str,
        scope: SceneScope,
    ) -> Result<SceneJumpGrant, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(requester_session)?;
        let task = state
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        let permitted = binding.device_id == task.source_device
            || binding.device_id == task.target_device
            || binding_is_executor(&task, &binding)
            || state
                .scene_grants
                .contains(&(binding.device_id.clone(), task.target_device.clone()));
        if !permitted {
            let reason = format!(
                "device {} has no scene access to device {}",
                binding.device_id, task.target_device
            );
            state.push_audit(
                now,
                "scene.jump_rejected",
                Some(task_id),
                None,
                Some(requester_session),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        let blocker = match (task.state, task.blocker.clone()) {
            (HubTaskState::Blocked, Some(blocker)) => blocker,
            _ => {
                state.push_audit(
                    now,
                    "scene.jump_rejected",
                    Some(task_id),
                    None,
                    Some(requester_session),
                    Some(&binding.device_id),
                    false,
                    format!("task has no active blocker (state={})", task.state.as_str()),
                );
                return Err(TaskHubError::NoBlocker {
                    task_id: task_id.to_string(),
                });
            }
        };
        if let SceneScope::Files { path_prefix } = &scope {
            let trimmed = path_prefix.trim();
            if trimmed.is_empty() || path_prefix.split(['/', '\\']).any(|part| part == "..") {
                state.push_audit(
                    now,
                    "scene.jump_rejected",
                    Some(task_id),
                    None,
                    Some(requester_session),
                    Some(&binding.device_id),
                    false,
                    "invalid files scope path_prefix",
                );
                return Err(TaskHubError::InvalidRequest {
                    reason: "files scope requires a non-empty path_prefix without '..'".to_string(),
                });
            }
        }
        let target_instance = match state.instances.get(&task.target_instance).cloned() {
            Some(instance) => instance,
            None => {
                state.push_audit(
                    now,
                    "scene.jump_rejected",
                    Some(task_id),
                    None,
                    Some(requester_session),
                    Some(&binding.device_id),
                    false,
                    format!("target instance not registered: {}", task.target_instance),
                );
                return Err(TaskHubError::InstanceNotFound {
                    instance_id: task.target_instance.clone(),
                });
            }
        };
        let target_device = match state.devices.get(&task.target_device).cloned() {
            Some(device) => device,
            None => {
                state.push_audit(
                    now,
                    "scene.jump_rejected",
                    Some(task_id),
                    None,
                    Some(requester_session),
                    Some(&binding.device_id),
                    false,
                    format!("target device not registered: {}", task.target_device),
                );
                return Err(TaskHubError::DeviceNotFound {
                    device_id: task.target_device.clone(),
                });
            }
        };
        if !target_device.online {
            state.push_audit(
                now,
                "scene.jump_rejected",
                Some(task_id),
                None,
                Some(requester_session),
                Some(&binding.device_id),
                false,
                format!("target device offline: {}", target_device.device_id),
            );
            return Err(TaskHubError::DeviceOffline {
                device_id: target_device.device_id,
            });
        }
        if !target_instance.online {
            state.push_audit(
                now,
                "scene.jump_rejected",
                Some(task_id),
                None,
                Some(requester_session),
                Some(&binding.device_id),
                false,
                format!("target instance offline: {}", target_instance.instance_id),
            );
            return Err(TaskHubError::InstanceOffline {
                instance_id: target_instance.instance_id,
            });
        }
        let target_session = state
            .sessions
            .values()
            .find(|session| session.instance_id == target_instance.instance_id)
            .map(|session| session.session_id.clone());
        let Some(target_session) = target_session else {
            state.push_audit(
                now,
                "scene.jump_rejected",
                Some(task_id),
                None,
                Some(requester_session),
                Some(&binding.device_id),
                false,
                format!(
                    "target instance has no bound session: {}",
                    target_instance.instance_id
                ),
            );
            return Err(TaskHubError::NoTargetSession {
                instance_id: target_instance.instance_id,
            });
        };
        state.jump_seq += 1;
        let seq = state.jump_seq;
        let jump_id = format!("jump-{:04}", seq);
        let open_request_id = format!("open-{:04}", seq);
        let capability = scene_capability(&scope);
        let open_request = SceneOpenRequest {
            open_request_id,
            task_id: task_id.to_string(),
            blocker: blocker.clone(),
            route: SceneRoute {
                target_device: task.target_device.clone(),
                target_instance: task.target_instance.clone(),
                target_session,
                capability,
            },
            issued_at_ms: now,
            expires_at_ms: now + DEFAULT_SCENE_JUMP_TTL_MS,
            note: "descriptor only; runtime layer performs the actual scene open".to_string(),
        };
        state.jumps.insert(
            jump_id.clone(),
            SceneJumpRecord {
                jump_id: jump_id.clone(),
                open_request: open_request.clone(),
                requester_session: requester_session.to_string(),
                return_record: None,
            },
        );
        state.push_audit(
            now,
            "scene.jump_opened",
            Some(task_id),
            None,
            Some(requester_session),
            Some(&binding.device_id),
            true,
            format!(
                "jump={jump_id} target_device={} target_instance={}",
                task.target_device, task.target_instance
            ),
        );
        Ok(SceneJumpGrant {
            jump_id,
            open_request,
        })
    }

    /// Apply a synthetic scene action and return to the original task, recording before/after
    /// context snapshots. Requires an authorized actor session, a non-expired grant, and a task
    /// that is still `Blocked`; cancelled/terminal tasks reject late returns without mutation.
    pub fn return_from_scene(
        &self,
        jump_id: &str,
        actor_session: &str,
        action: SceneAction,
    ) -> Result<SceneReturnRecord, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(actor_session)?;
        let jump =
            state
                .jumps
                .get(jump_id)
                .cloned()
                .ok_or_else(|| TaskHubError::SceneJumpNotFound {
                    jump_id: jump_id.to_string(),
                })?;
        let task_id = jump.open_request.task_id.clone();
        let (allowed, task_state) = {
            let task = state
                .tasks
                .get(&task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.clone(),
                })?;
            let allowed = actor_session == jump.requester_session
                || actor_session == jump.open_request.route.target_session
                || binding_is_participant(task, actor_session)
                || binding_is_executor(task, &binding);
            (allowed, task.state)
        };
        if !allowed {
            let reason =
                format!("session {actor_session} is not authorized to return jump {jump_id}");
            state.push_audit(
                now,
                "scene.return_rejected",
                Some(&task_id),
                None,
                Some(actor_session),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        if jump.return_record.is_some() {
            return Err(TaskHubError::SceneJumpAlreadyReturned {
                jump_id: jump_id.to_string(),
            });
        }
        if now >= jump.open_request.expires_at_ms {
            state.push_audit(
                now,
                "scene.return_rejected",
                Some(&task_id),
                None,
                Some(actor_session),
                Some(&binding.device_id),
                false,
                format!(
                    "jump={jump_id} expired at {} (now={now})",
                    jump.open_request.expires_at_ms
                ),
            );
            return Err(TaskHubError::SceneJumpExpired {
                jump_id: jump_id.to_string(),
            });
        }
        if task_state != HubTaskState::Blocked {
            let late_kind = matches!(
                task_state,
                HubTaskState::CancelRequested | HubTaskState::Cancelled
            );
            Self::reject_late_receipt_locked(
                &mut state,
                &task_id,
                actor_session,
                &binding.device_id,
                RejectedLateReceipt {
                    at_ms: now,
                    actor_session: actor_session.to_string(),
                    kind: LateReceiptKind::StepUpdate,
                    attempted_state: Some(HubTaskState::Blocked),
                    detail: format!(
                        "late scene return rejected in state {}",
                        task_state.as_str()
                    ),
                },
            );
            if late_kind {
                return Err(TaskHubError::LateReceiptAfterCancel {
                    task_id: task_id.clone(),
                    attempted: HubTaskState::Blocked,
                });
            }
            return Err(TaskHubError::InvalidTransition {
                task_id: task_id.clone(),
                from: task_state,
                to: HubTaskState::Blocked,
            });
        }
        let before = {
            let task = state
                .tasks
                .get(&task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.clone(),
                })?;
            // Validate all step patches before mutating anything.
            for patch in &action.step_updates {
                if !task.steps.iter().any(|step| step.step_id == patch.step_id) {
                    return Err(TaskHubError::StepNotFound {
                        task_id: task_id.clone(),
                        step_id: patch.step_id.clone(),
                    });
                }
            }
            snapshot_task_record(task, now)
        };
        let after = {
            let task = state
                .tasks
                .get_mut(&task_id)
                .ok_or_else(|| TaskHubError::TaskNotFound {
                    task_id: task_id.clone(),
                })?;
            for patch in &action.step_updates {
                if let Some(step) = task
                    .steps
                    .iter_mut()
                    .find(|step| step.step_id == patch.step_id)
                {
                    step.state = patch.state;
                    step.note = patch.note.clone();
                    step.updated_at_ms = TaskField::Known(now);
                }
            }
            task.updated_at_ms = now;
            snapshot_task_record(task, now)
        };
        let blocker_preserved = blocker_reason(
            state
                .tasks
                .get(&task_id)
                .and_then(|task| task.blocker.as_ref()),
            after.state,
        );
        let record = SceneReturnRecord {
            jump_id: jump_id.to_string(),
            task_id: task_id.clone(),
            actor_session: actor_session.to_string(),
            before,
            after: after.clone(),
            action: action.clone(),
            returned_at_ms: now,
            blocker_preserved,
            context_points_to_task: after.task_id == task_id,
        };
        if let Some(task) = state.tasks.get_mut(&task_id) {
            task.scene_returns.push(record.clone());
        }
        if let Some(jump_record) = state.jumps.get_mut(jump_id) {
            jump_record.return_record = Some(record.clone());
        }
        state.push_audit(
            now,
            "scene.returned",
            Some(&task_id),
            None,
            Some(actor_session),
            Some(&binding.device_id),
            true,
            format!(
                "jump={jump_id} blocker_addressed={} action={}",
                action.blocker_addressed,
                truncate_preview(&action.description, 120)
            ),
        );
        Ok(record)
    }

    /// Query a scene jump's open request and optional return record; only authorized sessions
    /// (requester, target session, or task participants/executor) may query.
    pub fn scene_jump(
        &self,
        jump_id: &str,
        viewer_session: &str,
    ) -> Result<SceneJumpView, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(viewer_session)?;
        let jump =
            state
                .jumps
                .get(jump_id)
                .cloned()
                .ok_or_else(|| TaskHubError::SceneJumpNotFound {
                    jump_id: jump_id.to_string(),
                })?;
        let task_id = jump.open_request.task_id.clone();
        let allowed = viewer_session == jump.requester_session
            || viewer_session == jump.open_request.route.target_session
            || state
                .tasks
                .get(&task_id)
                .map(|task| {
                    binding_is_participant(task, viewer_session)
                        || binding_is_executor(task, &binding)
                })
                .unwrap_or(false);
        if !allowed {
            let reason =
                format!("session {viewer_session} is not authorized to query jump {jump_id}");
            state.push_audit(
                now,
                "scene.jump_query_rejected",
                Some(&task_id),
                None,
                Some(viewer_session),
                Some(&binding.device_id),
                false,
                &reason,
            );
            return Err(TaskHubError::PermissionDenied { reason });
        }
        Ok(SceneJumpView {
            jump_id: jump.jump_id.clone(),
            open_request: jump.open_request.clone(),
            returned: jump.return_record.is_some(),
            return_record: jump.return_record.clone(),
        })
    }

    /// Query scene return records attached to a task; participants/executor only.
    pub fn task_scene_returns(
        &self,
        task_id: &str,
        viewer_session: &str,
    ) -> Result<Vec<SceneReturnRecord>, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let binding = state.session(viewer_session)?;
        Self::require_task_participant(&mut state, now, task_id, viewer_session, &binding)?;
        let task = state
            .tasks
            .get(task_id)
            .ok_or_else(|| TaskHubError::TaskNotFound {
                task_id: task_id.to_string(),
            })?;
        Ok(task.scene_returns.clone())
    }

    /// In-memory audit events recorded by this hub (deterministic order by seq).
    pub fn audit_events(&self) -> Vec<HubAuditEvent> {
        match self.state.lock() {
            Ok(state) => state.audit.clone(),
            Err(_) => Vec::new(),
        }
    }
}

fn scene_capability(scope: &SceneScope) -> SceneCapability {
    match scope {
        SceneScope::Desktop => SceneCapability {
            capability_id: "aether.scene.desktop".to_string(),
            scope: scope.clone(),
            readonly: false,
            description: "Open the target device desktop scene (descriptor only)".to_string(),
        },
        SceneScope::Terminal => SceneCapability {
            capability_id: "aether.scene.terminal".to_string(),
            scope: scope.clone(),
            readonly: false,
            description: "Open a terminal scene on the target device (descriptor only)".to_string(),
        },
        SceneScope::Files { path_prefix } => SceneCapability {
            capability_id: "aether.scene.files".to_string(),
            scope: scope.clone(),
            readonly: false,
            description: format!(
                "Open file scope '{}' on the target device (descriptor only)",
                truncate_preview(path_prefix, 80)
            ),
        },
    }
}

fn parse_external_steps(value: &Value) -> Result<(Vec<TaskStep>, Vec<String>), String> {
    let arr = value
        .as_array()
        .ok_or_else(|| "steps must be an array".to_string())?;
    let mut steps = Vec::with_capacity(arr.len());
    let mut missing_fields = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("step[{idx}] must be an object"))?;
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("step[{idx}] missing title"))?;
        let step_state = match obj.get("state").and_then(Value::as_str) {
            Some(raw) => {
                parse_step_state(raw).ok_or_else(|| format!("step[{idx}] invalid state '{raw}'"))?
            }
            None => StepState::Pending,
        };
        let timestamp_path = format!("steps[{idx}].updated_at_ms");
        let updated_at_ms = match obj.get("updated_at_ms") {
            None | Some(Value::Null) => {
                missing_fields.push(timestamp_path.clone());
                TaskField::Unknown {
                    reason: format!("missing field: {timestamp_path}"),
                }
            }
            Some(value) => match value.as_u64() {
                Some(ts) => TaskField::Known(ts),
                None => {
                    missing_fields.push(timestamp_path.clone());
                    TaskField::Unknown {
                        reason: format!("invalid field: {timestamp_path} must be unsigned integer"),
                    }
                }
            },
        };
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let step_id = obj
            .get("step_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("step-{}", idx + 1));
        steps.push(TaskStep {
            step_id,
            title: title.to_string(),
            state: step_state,
            updated_at_ms,
            note,
        });
    }
    Ok((steps, missing_fields))
}

fn parse_external_blocker(value: &Value) -> Result<TaskBlocker, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "blocker must be an object".to_string())?;
    let kind_raw = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "blocker missing kind".to_string())?;
    let kind = parse_blocker_kind(kind_raw)
        .ok_or_else(|| format!("blocker has invalid kind '{kind_raw}'"))?;
    let reason = obj
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "blocker missing reason".to_string())?;
    let reference = obj
        .get("reference")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Ok(TaskBlocker {
        kind,
        reason: reason.to_string(),
        reference,
    })
}

fn parse_external_result(value: &Value) -> Result<(TaskResult, Vec<String>), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "result must be an object".to_string())?;
    let summary = obj
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "result missing summary".to_string())?;
    let detail = obj
        .get("detail")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let mut missing_fields = Vec::new();
    let timestamp_path = "result.completed_at_ms".to_string();
    let completed_at_ms = match obj.get("completed_at_ms") {
        None | Some(Value::Null) => {
            missing_fields.push(timestamp_path.clone());
            TaskField::Unknown {
                reason: format!("missing field: {timestamp_path}"),
            }
        }
        Some(value) => match value.as_u64() {
            Some(ts) => TaskField::Known(ts),
            None => {
                missing_fields.push(timestamp_path.clone());
                TaskField::Unknown {
                    reason: format!("invalid field: {timestamp_path} must be unsigned integer"),
                }
            }
        },
    };
    Ok((
        TaskResult {
            summary: summary.to_string(),
            detail,
            completed_at_ms,
        },
        missing_fields,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TicketStatus {
    Active,
    Used,
    Expired,
    Invalidated,
}

#[derive(Clone)]
struct TicketRecord {
    ticket: BoundActionTicket,
    status: TicketStatus,
}

#[derive(Clone)]
struct ApprovalRequestRecord {
    request_id: String,
    device_id: String,
    instance_id: String,
    session_id: String,
    action: ActionDescriptor,
    impact: String,
    target_fingerprint: String,
    action_fingerprint: String,
    state: ApprovalState,
    created_at_ms: u64,
    expires_at_ms: u64,
    grant_ttl_ms: u64,
    decided_by: Option<String>,
    decided_at_ms: Option<u64>,
    decision_mode: Option<ApprovalMode>,
    ticket_id: Option<String>,
}

impl ApprovalRequestRecord {
    fn view(&self, tickets: &BTreeMap<String, TicketRecord>) -> ApprovalRequestView {
        let ticket_available = self
            .ticket_id
            .as_ref()
            .and_then(|id| tickets.get(id))
            .map(|record| record.status == TicketStatus::Active)
            .unwrap_or(false);
        ApprovalRequestView {
            request_id: self.request_id.clone(),
            device_id: self.device_id.clone(),
            instance_id: self.instance_id.clone(),
            session_id: self.session_id.clone(),
            action_type: self.action.action_type.clone(),
            action_target: self.action.target.clone(),
            action_params_summary: self.action.summary.clone(),
            target_fingerprint: self.target_fingerprint.clone(),
            action_fingerprint: self.action_fingerprint.clone(),
            impact: self.impact.clone(),
            state: self.state,
            created_at_ms: self.created_at_ms,
            expires_at_ms: self.expires_at_ms,
            decided_by: self.decided_by.clone(),
            decided_at_ms: self.decided_at_ms,
            decision_mode: self.decision_mode,
            ticket_available,
        }
    }
}

struct BrokerState {
    requests: BTreeMap<String, ApprovalRequestRecord>,
    tickets: BTreeMap<String, TicketRecord>,
    executions: BTreeMap<String, ActionExecutionReceipt>,
    execution_by_request: BTreeMap<String, String>,
    request_seq: u64,
    ticket_seq: u64,
    audit_seq: u64,
    audit: Vec<HubAuditEvent>,
}

impl BrokerState {
    // reason: audit events carry the full context (request/session/device) at every site.
    #[allow(clippy::too_many_arguments)]
    fn push_audit(
        &mut self,
        at_ms: u64,
        action: &str,
        request_id: Option<&str>,
        session_id: Option<&str>,
        device_id: Option<&str>,
        allowed: bool,
        detail: impl Into<String>,
    ) {
        self.audit_seq += 1;
        let detail = sanitize_audit_text(&detail.into(), AUDIT_DETAIL_MAX_CHARS);
        self.audit.push(HubAuditEvent {
            seq: self.audit_seq,
            at_ms,
            action: action.to_string(),
            task_id: None,
            request_id: request_id.map(ToString::to_string),
            session_id: session_id.map(ToString::to_string),
            device_id: device_id.map(ToString::to_string),
            allowed,
            detail,
        });
    }

    fn expire_due(&mut self, now: u64) {
        let mut expired: Vec<(String, bool)> = Vec::new();
        for request in self.requests.values_mut() {
            if matches!(
                request.state,
                ApprovalState::Pending | ApprovalState::Approved
            ) && now >= request.expires_at_ms
            {
                let was_approved = request.state == ApprovalState::Approved;
                request.state = ApprovalState::Expired;
                request.decided_at_ms = Some(now);
                request.decision_mode = Some(ApprovalMode::Expire);
                if let Some(ticket_id) = &request.ticket_id {
                    if let Some(ticket) = self.tickets.get_mut(ticket_id) {
                        if ticket.status == TicketStatus::Active {
                            ticket.status = TicketStatus::Expired;
                        }
                    }
                }
                expired.push((request.request_id.clone(), was_approved));
            }
        }
        for ticket in self.tickets.values_mut() {
            if ticket.status == TicketStatus::Active && now >= ticket.ticket.expires_at_ms {
                ticket.status = TicketStatus::Expired;
            }
        }
        for (request_id, was_approved) in expired {
            self.push_audit(
                now,
                "approval.expired",
                Some(&request_id),
                None,
                None,
                false,
                format!(
                    "approval request expired (was_approved={was_approved}); no execution triggered"
                ),
            );
        }
    }
}

/// In-memory approval broker implementing TASK-03 and TASK-04: action-bound one-time tickets,
/// concurrent unique terminal state, timeout expiry without execution, duplicate-submit
/// exactly-once execution, and lost-receipt lookup by operation/request id.
pub struct ApprovalBroker {
    hmac_key: [u8; 32],
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    state: Mutex<BrokerState>,
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalBroker {
    pub fn new() -> Self {
        Self::try_new().expect("CSPRNG failure while initializing approval broker key")
    }

    pub fn try_new() -> Result<Self, TaskHubError> {
        Self::try_with_clock(Arc::new(system_now_ms))
    }

    pub fn with_clock(clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self::try_with_clock(clock).expect("CSPRNG failure while initializing approval broker key")
    }

    fn try_with_clock(clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Result<Self, TaskHubError> {
        let mut hmac_key = [0u8; 32];
        SystemRandom::new()
            .fill(&mut hmac_key)
            .map_err(|_| TaskHubError::Internal {
                reason: "CSPRNG failure while initializing approval broker key".to_string(),
            })?;
        Ok(Self {
            hmac_key,
            clock,
            state: Mutex::new(BrokerState {
                requests: BTreeMap::new(),
                tickets: BTreeMap::new(),
                executions: BTreeMap::new(),
                execution_by_request: BTreeMap::new(),
                request_seq: 0,
                ticket_seq: 0,
                audit_seq: 0,
                audit: Vec::new(),
            }),
        })
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, BrokerState>, TaskHubError> {
        self.state.lock().map_err(|_| TaskHubError::Internal {
            reason: "approval broker lock poisoned".to_string(),
        })
    }

    /// Create a pending approval request carrying device/instance/session/action/impact.
    pub fn request_approval(
        &self,
        input: ApprovalRequestInput,
    ) -> Result<ApprovalRequestView, TaskHubError> {
        let request_id = input.request_id.trim().to_string();
        let device_id = input.device_id.trim().to_string();
        let instance_id = input.instance_id.trim().to_string();
        let session_id = input.session_id.trim().to_string();
        let action = normalize_action_descriptor(&input.action);
        let impact = input.impact.trim().to_string();
        if request_id.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "request_id must not be empty".to_string(),
            });
        }
        if device_id.is_empty() || instance_id.is_empty() || session_id.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "device_id, instance_id and session_id must not be empty".to_string(),
            });
        }
        if action.action_type.is_empty() || action.target.is_empty() || action.summary.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "action_type, target and summary must not be empty".to_string(),
            });
        }
        if impact.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "impact must not be empty".to_string(),
            });
        }
        if input.ttl_ms == 0 {
            return Err(TaskHubError::InvalidRequest {
                reason: "ttl_ms must be greater than zero".to_string(),
            });
        }
        let grant_ttl_ms = input.grant_ttl_ms.unwrap_or(APPROVAL_GRANT_TTL_MS);
        if grant_ttl_ms == 0 {
            return Err(TaskHubError::InvalidRequest {
                reason: "grant_ttl_ms must be greater than zero".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        state.expire_due(now);
        if state.requests.contains_key(&request_id) {
            return Err(TaskHubError::InvalidRequest {
                reason: format!("duplicate approval request id: {request_id}"),
            });
        }
        let target_fp = target_fingerprint(&device_id, &instance_id, &session_id, &action.target);
        let action_fp = action_fingerprint(&device_id, &instance_id, &session_id, &action);
        state.request_seq += 1;
        let record = ApprovalRequestRecord {
            request_id: request_id.clone(),
            device_id,
            instance_id,
            session_id,
            action,
            impact,
            target_fingerprint: target_fp,
            action_fingerprint: action_fp,
            state: ApprovalState::Pending,
            created_at_ms: now,
            expires_at_ms: now.saturating_add(input.ttl_ms),
            grant_ttl_ms,
            decided_by: None,
            decided_at_ms: None,
            decision_mode: None,
            ticket_id: None,
        };
        let view = record.view(&state.tickets);
        state.requests.insert(request_id.clone(), record);
        state.push_audit(
            now,
            "approval.requested",
            Some(&request_id),
            Some(&view.session_id),
            Some(&view.device_id),
            true,
            format!(
                "action_type={} target={} impact={}",
                view.action_type,
                truncate_preview(&view.action_target, 80),
                truncate_preview(&view.impact, 120)
            ),
        );
        Ok(view)
    }

    /// Query a single approval request view (expires due requests first).
    pub fn query_approval(&self, request_id: &str) -> Result<ApprovalRequestView, TaskHubError> {
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        state.expire_due(now);
        let request =
            state
                .requests
                .get(request_id)
                .ok_or_else(|| TaskHubError::UnknownApprovalRequest {
                    request_id: request_id.to_string(),
                })?;
        Ok(request.view(&state.tickets))
    }

    /// List all approval request views in deterministic request_id order.
    pub fn list_approvals(&self) -> Vec<ApprovalRequestView> {
        let now = self.now_ms();
        let Ok(mut state) = self.lock_state() else {
            return Vec::new();
        };
        state.expire_due(now);
        let tickets = &state.tickets;
        state
            .requests
            .values()
            .map(|request| request.view(tickets))
            .collect()
    }

    /// Submit an approval decision (approve once / deny / cancel / timeout / expire).
    /// Exactly one racing caller observes `newly_decided = true`.
    pub fn decide(
        &self,
        request_id: &str,
        approver_id: &str,
        mode: ApprovalMode,
        channel: ConfirmationChannel,
    ) -> Result<DecisionOutcome, TaskHubError> {
        if approver_id.trim().is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "approver_id must not be empty".to_string(),
            });
        }
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        state.expire_due(now);
        let current_state = match state.requests.get(request_id) {
            Some(request) => request.state,
            None => {
                state.push_audit(
                    now,
                    "approval.decision_rejected",
                    Some(request_id),
                    Some(approver_id),
                    None,
                    false,
                    "unknown approval request",
                );
                return Err(TaskHubError::UnknownApprovalRequest {
                    request_id: request_id.to_string(),
                });
            }
        };
        if current_state == ApprovalState::Expired {
            return Err(TaskHubError::ApprovalExpired {
                request_id: request_id.to_string(),
            });
        }
        if current_state != ApprovalState::Pending {
            return Ok(DecisionOutcome {
                request_id: request_id.to_string(),
                state: current_state,
                newly_decided: false,
                ticket: None,
            });
        }
        if mode == ApprovalMode::ApproveOnce && channel == ConfirmationChannel::VoiceHintOnly {
            state.push_audit(
                now,
                "approval.voice_rejected",
                Some(request_id),
                Some(approver_id),
                None,
                false,
                "voice hint channel cannot approve an action",
            );
            return Err(TaskHubError::ApprovalBypassRejected {
                reason: "voice hint channel cannot approve an action".to_string(),
            });
        }
        let target_state = match mode {
            ApprovalMode::ApproveOnce => ApprovalState::Approved,
            ApprovalMode::Deny => ApprovalState::Denied,
            ApprovalMode::Cancel => ApprovalState::Canceled,
            ApprovalMode::Timeout | ApprovalMode::Expire => ApprovalState::Expired,
        };
        if !current_state.can_transition_to(target_state) {
            return Err(TaskHubError::ApprovalAlreadyDecided {
                request_id: request_id.to_string(),
                state: current_state,
            });
        }
        let request_snapshot = match state.requests.get(request_id).cloned() {
            Some(request) => request,
            None => {
                return Err(TaskHubError::UnknownApprovalRequest {
                    request_id: request_id.to_string(),
                });
            }
        };
        let mut issued_ticket: Option<BoundActionTicket> = None;
        if mode == ApprovalMode::ApproveOnce {
            state.ticket_seq += 1;
            let ticket_id = format!("ticket-{:04}", state.ticket_seq);
            let nonce = random_hex(16)?;
            let mut ticket = BoundActionTicket {
                ticket_id: ticket_id.clone(),
                request_id: request_id.to_string(),
                device_id: request_snapshot.device_id.clone(),
                instance_id: request_snapshot.instance_id.clone(),
                session_id: request_snapshot.session_id.clone(),
                action_type: request_snapshot.action.action_type.clone(),
                action_target: request_snapshot.action.target.clone(),
                target_fingerprint: request_snapshot.target_fingerprint.clone(),
                action_fingerprint: request_snapshot.action_fingerprint.clone(),
                issued_at_ms: now,
                expires_at_ms: now
                    .saturating_add(request_snapshot.grant_ttl_ms)
                    .min(request_snapshot.expires_at_ms),
                nonce,
                signature_hex: String::new(),
            };
            ticket.signature_hex = sign_ticket(&self.hmac_key, &ticket);
            state.tickets.insert(
                ticket_id.clone(),
                TicketRecord {
                    ticket: ticket.clone(),
                    status: TicketStatus::Active,
                },
            );
            issued_ticket = Some(ticket);
        }
        let mut audit_detail = format!("mode={mode:?} channel={channel:?}");
        if let Some(ticket) = &issued_ticket {
            audit_detail.push_str(&format!(
                " ticket={} expires_at={}",
                ticket.ticket_id, ticket.expires_at_ms
            ));
        }
        if let Some(request) = state.requests.get_mut(request_id) {
            request.state = target_state;
            request.decided_by = Some(approver_id.to_string());
            request.decided_at_ms = Some(now);
            request.decision_mode = Some(mode);
            if let Some(ticket) = &issued_ticket {
                request.ticket_id = Some(ticket.ticket_id.clone());
            }
        }
        if target_state == ApprovalState::Expired {
            state.push_audit(
                now,
                "approval.expired",
                Some(request_id),
                Some(approver_id),
                None,
                false,
                format!("decision mode={mode:?} produced expired terminal state; no execution"),
            );
        } else {
            state.push_audit(
                now,
                "approval.decided",
                Some(request_id),
                Some(approver_id),
                None,
                target_state == ApprovalState::Approved,
                audit_detail,
            );
        }
        Ok(DecisionOutcome {
            request_id: request_id.to_string(),
            state: target_state,
            newly_decided: true,
            ticket: issued_ticket,
        })
    }

    /// Execute an approved action exactly once using a ticket bound to the current live
    /// context. Duplicate submissions with the same `operation_id` return the stored receipt.
    pub fn execute_approved_action<F>(
        &self,
        operation_id: &str,
        ticket: &BoundActionTicket,
        live: &ActionLiveContext,
        executor: F,
    ) -> Result<ActionExecutionReceipt, TaskHubError>
    where
        F: FnOnce(&ActionDescriptor) -> String,
    {
        let operation_id = operation_id.trim();
        if operation_id.is_empty() {
            return Err(TaskHubError::InvalidRequest {
                reason: "operation_id must not be empty".to_string(),
            });
        }
        let live_device_id = live.device_id.trim().to_string();
        let live_instance_id = live.instance_id.trim().to_string();
        let live_session_id = live.session_id.trim().to_string();
        let live_action = normalize_action_descriptor(&live.action);
        let now = self.now_ms();
        let mut state = self.lock_state()?;
        let stored = match state.tickets.get(&ticket.ticket_id).cloned() {
            Some(record) => record,
            None => {
                state.push_audit(
                    now,
                    "approval.ticket_rejected",
                    Some(&ticket.request_id),
                    None,
                    None,
                    false,
                    format!("unknown ticket {}", ticket.ticket_id),
                );
                return Err(TaskHubError::UnknownTicket {
                    ticket_id: ticket.ticket_id.clone(),
                });
            }
        };
        let expected_sig = sign_ticket(&self.hmac_key, ticket);
        if !constant_time_eq_hex(&expected_sig, &ticket.signature_hex) || stored.ticket != *ticket {
            state.push_audit(
                now,
                "approval.ticket_rejected",
                Some(&ticket.request_id),
                None,
                None,
                false,
                format!("forged ticket {}", ticket.ticket_id),
            );
            return Err(TaskHubError::ForgedTicket {
                ticket_id: ticket.ticket_id.clone(),
            });
        }
        if let Some(existing) = state.executions.get(operation_id).cloned() {
            if existing.ticket_id == ticket.ticket_id
                && existing.request_id == stored.ticket.request_id
            {
                return Ok(existing);
            }
            state.push_audit(
                now,
                "approval.operation_conflict",
                Some(&stored.ticket.request_id),
                None,
                None,
                false,
                format!(
                    "operation_id {operation_id} already bound to ticket {} request {}",
                    existing.ticket_id, existing.request_id
                ),
            );
            return Err(TaskHubError::OperationIdConflict {
                operation_id: operation_id.to_string(),
            });
        }
        state.expire_due(now);
        let request_state = match state.requests.get(&stored.ticket.request_id) {
            Some(request) => request.state,
            None => ApprovalState::Expired,
        };
        if now >= stored.ticket.expires_at_ms || request_state == ApprovalState::Expired {
            if let Some(record) = state.tickets.get_mut(&ticket.ticket_id) {
                if record.status == TicketStatus::Active {
                    record.status = TicketStatus::Expired;
                }
            }
            if let Some(request) = state.requests.get_mut(&stored.ticket.request_id) {
                if matches!(
                    request.state,
                    ApprovalState::Pending | ApprovalState::Approved
                ) {
                    request.state = ApprovalState::Expired;
                    request.decided_at_ms = Some(now);
                    request.decision_mode = Some(ApprovalMode::Expire);
                }
            }
            state.push_audit(
                now,
                "approval.ticket_expired",
                Some(&stored.ticket.request_id),
                None,
                None,
                false,
                format!("ticket {} expired; no execution", ticket.ticket_id),
            );
            return Err(TaskHubError::ApprovalExpired {
                request_id: stored.ticket.request_id,
            });
        }
        match stored.status {
            TicketStatus::Active => {}
            TicketStatus::Used => {
                state.push_audit(
                    now,
                    "approval.ticket_rejected",
                    Some(&stored.ticket.request_id),
                    None,
                    None,
                    false,
                    format!("ticket {} already used (replay rejected)", ticket.ticket_id),
                );
                return Err(TaskHubError::TicketAlreadyUsed {
                    ticket_id: ticket.ticket_id.clone(),
                });
            }
            TicketStatus::Expired => {
                return Err(TaskHubError::ApprovalExpired {
                    request_id: stored.ticket.request_id,
                });
            }
            TicketStatus::Invalidated => {
                return Err(TaskHubError::ApprovalNotApproved {
                    request_id: stored.ticket.request_id,
                    state: request_state,
                });
            }
        }
        match request_state {
            ApprovalState::Approved => {}
            ApprovalState::Denied => {
                return Err(TaskHubError::ApprovalDenied {
                    request_id: stored.ticket.request_id,
                });
            }
            ApprovalState::Expired => {
                return Err(TaskHubError::ApprovalExpired {
                    request_id: stored.ticket.request_id,
                });
            }
            other => {
                return Err(TaskHubError::ApprovalNotApproved {
                    request_id: stored.ticket.request_id,
                    state: other,
                });
            }
        }

        let live_target_fp = target_fingerprint(
            &live_device_id,
            &live_instance_id,
            &live_session_id,
            &live_action.target,
        );
        if live_target_fp != stored.ticket.target_fingerprint {
            if let Some(record) = state.tickets.get_mut(&ticket.ticket_id) {
                record.status = TicketStatus::Invalidated;
            }
            if let Some(request) = state.requests.get_mut(&stored.ticket.request_id) {
                request.state = ApprovalState::Canceled;
                request.decided_at_ms = Some(now);
            }
            state.push_audit(
                now,
                "approval.target_mismatch",
                Some(&stored.ticket.request_id),
                Some(&live_session_id),
                Some(&live_device_id),
                false,
                format!(
                    "ticket {} bound to target {} not live target {}; approval invalidated",
                    ticket.ticket_id,
                    truncate_preview(&stored.ticket.action_target, 80),
                    truncate_preview(&live_action.target, 80)
                ),
            );
            return Err(TaskHubError::TargetMismatch {
                request_id: stored.ticket.request_id,
            });
        }
        let live_action_fp = action_fingerprint(
            &live_device_id,
            &live_instance_id,
            &live_session_id,
            &live_action,
        );
        if live_action_fp != stored.ticket.action_fingerprint {
            if let Some(record) = state.tickets.get_mut(&ticket.ticket_id) {
                record.status = TicketStatus::Invalidated;
            }
            if let Some(request) = state.requests.get_mut(&stored.ticket.request_id) {
                request.state = ApprovalState::Canceled;
                request.decided_at_ms = Some(now);
            }
            state.push_audit(
                now,
                "approval.action_mismatch",
                Some(&stored.ticket.request_id),
                Some(&live_session_id),
                Some(&live_device_id),
                false,
                format!(
                    "ticket {} action fingerprint mismatch; approval invalidated",
                    ticket.ticket_id
                ),
            );
            return Err(TaskHubError::ActionMismatch {
                request_id: stored.ticket.request_id,
            });
        }

        if let Some(record) = state.tickets.get_mut(&ticket.ticket_id) {
            record.status = TicketStatus::Used;
        }
        if let Some(request) = state.requests.get_mut(&stored.ticket.request_id) {
            request.state = ApprovalState::Consumed;
            request.decided_at_ms = Some(now);
        }
        let result = executor(&live_action);
        let receipt = ActionExecutionReceipt {
            operation_id: operation_id.to_string(),
            request_id: stored.ticket.request_id.clone(),
            ticket_id: ticket.ticket_id.clone(),
            state: ApprovalState::Consumed,
            result,
            executed_at_ms: now,
        };
        state
            .executions
            .insert(operation_id.to_string(), receipt.clone());
        state
            .execution_by_request
            .insert(stored.ticket.request_id.clone(), operation_id.to_string());
        state.push_audit(
            now,
            "approval.action_executed",
            Some(&stored.ticket.request_id),
            Some(&live_session_id),
            Some(&live_device_id),
            true,
            format!(
                "operation={operation_id} ticket={} action_type={} result={}",
                ticket.ticket_id,
                live_action.action_type,
                truncate_preview(&receipt.result, 120)
            ),
        );
        Ok(receipt)
    }

    /// Rebuild the terminal execution receipt by `operation_id` (lost-receipt recovery).
    /// Does not execute anything; unknown ids return `OperationNotFound`.
    pub fn query_execution(
        &self,
        operation_id: &str,
    ) -> Result<ActionExecutionReceipt, TaskHubError> {
        let state = self.lock_state()?;
        state
            .executions
            .get(operation_id)
            .cloned()
            .ok_or_else(|| TaskHubError::OperationNotFound {
                operation_id: operation_id.to_string(),
            })
    }

    /// Rebuild the terminal execution receipt by `request_id` (lost-receipt recovery).
    pub fn query_execution_by_request(
        &self,
        request_id: &str,
    ) -> Result<ActionExecutionReceipt, TaskHubError> {
        let state = self.lock_state()?;
        if !state.requests.contains_key(request_id) {
            return Err(TaskHubError::UnknownApprovalRequest {
                request_id: request_id.to_string(),
            });
        }
        let operation_id = state.execution_by_request.get(request_id).ok_or_else(|| {
            TaskHubError::RequestHasNoExecution {
                request_id: request_id.to_string(),
            }
        })?;
        state
            .executions
            .get(operation_id)
            .cloned()
            .ok_or_else(|| TaskHubError::OperationNotFound {
                operation_id: operation_id.clone(),
            })
    }

    /// In-memory audit events recorded by this broker (deterministic order by seq).
    pub fn audit_events(&self) -> Vec<HubAuditEvent> {
        match self.state.lock() {
            Ok(state) => state.audit.clone(),
            Err(_) => Vec::new(),
        }
    }
}
