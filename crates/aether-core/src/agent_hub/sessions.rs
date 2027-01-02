//! **FROZEN / NON-MAINLINE** — KR1.9 SESSION-01..05 orchestration semantics. Not wired into
//! `aether-host`, `aether-viewer`, GUI, CLI, FFI, or tunnel handlers, and must not be exposed on
//! runtime entry points. Session lifecycle and multi-session orchestration belong to the Orca
//! orchestration layer; kept only as an offline reference library for existing tests and may be
//! deleted in a follow-up.
//!
//! KR1.9 SESSION-01..05: resident primary entry (default instance/session) and parallel
//! multi-session state machine for the Agent Hub (offline protocol/core layer).
//!
//! This module is additive and does not introduce any new tunnel/protocol tags. It models:
//! - SESSION-01: every paired/onboarded endpoint gets one stable default instance and one
//!   default session; messages without a session/instance selector land in that shared context.
//! - SESSION-02: the default instance and default session can never be stopped/removed
//!   (`PrimaryInstanceProtected` / `PrimarySessionProtected`); revocation/unpairing fails closed.
//! - SESSION-03: derived child instances with unique IDs, parent ownership, lifecycle state and
//!   isolated sessions/tasks.
//! - SESSION-04: new / attach / resume semantics, idempotent attach to a running session
//!   (single execution), and preserved default-session identity.
//! - SESSION-05: crash-style snapshot/restore, reconciliation of completed/pending/unknown
//!   actions (unknown actions require an explicit idempotency-key resolution), and recovery audit.
//!
//! Persistence is an explicit caller-driven snapshot (`save_snapshot` / `load_snapshot`); the
//! registry is not wired into the runtime main loop, GUI, CLI, FFI or tunnel handlers.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::app_config::now_unix_secs;
use crate::audit::{constant_time_eq_hex, sha256_hex, AuditLogger};

/// Schema version of the persisted `HubSessionState` snapshot.
pub const SESSION_STATE_SCHEMA_VERSION: u16 = 1;
/// File name used by [`HubSessionRegistry::save_snapshot`] / [`HubSessionRegistry::load_snapshot`].
pub const SESSION_SNAPSHOT_FILE: &str = "hub-sessions.snapshot.json";

/// Stable default instance ID derived from a paired endpoint identity.
pub fn default_instance_id(endpoint_id: &str) -> String {
    format!("{}::default", endpoint_id.trim().to_ascii_lowercase())
}

/// Stable default session ID derived from a paired endpoint identity.
pub fn default_session_id(endpoint_id: &str) -> String {
    format!(
        "{}::default::session",
        endpoint_id.trim().to_ascii_lowercase()
    )
}

fn normalize_endpoint_id(raw: &str) -> Result<String, SessionError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SessionError::new(
            SessionErrorCode::InvalidRequest,
            "endpoint id must not be empty",
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn is_local_actor(actor: &str) -> bool {
    actor.trim().eq_ignore_ascii_case("local")
}

fn is_recovery_actor(actor: &str) -> bool {
    let a = actor.trim();
    a.eq_ignore_ascii_case("local") || a.eq_ignore_ascii_case("system")
}

/// Explicit core-layer error codes for SESSION-01..05.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionErrorCode {
    /// Attempt to stop/remove the default instance of an endpoint.
    PrimaryInstanceProtected,
    /// Attempt to remove the default session of an instance.
    PrimarySessionProtected,
    /// Caller is not allowed to act for the target endpoint.
    Unauthorized,
    /// Endpoint is unknown or not paired.
    EndpointNotPaired,
    /// Endpoint was explicitly revoked.
    EndpointRevoked,
    /// Endpoint record exists but its default instance/session is missing (fail closed).
    DefaultContextMissing,
    InstanceNotFound,
    InstanceStopped,
    InstanceRemoved,
    SessionNotFound,
    SessionNotRunning,
    SessionRemoved,
    TaskNotFound,
    ActionNotFound,
    ActionNotRetryable,
    UnknownActionRequiresResolution,
    IdempotencyKeyMismatch,
    ExecutorFailed,
    InvalidRequest,
    SnapshotIo,
    SnapshotCorrupt,
    SnapshotInvariantViolation,
}

impl SessionErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrimaryInstanceProtected => "PRIMARY_INSTANCE_PROTECTED",
            Self::PrimarySessionProtected => "PRIMARY_SESSION_PROTECTED",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::EndpointNotPaired => "ENDPOINT_NOT_PAIRED",
            Self::EndpointRevoked => "ENDPOINT_REVOKED",
            Self::DefaultContextMissing => "DEFAULT_CONTEXT_MISSING",
            Self::InstanceNotFound => "INSTANCE_NOT_FOUND",
            Self::InstanceStopped => "INSTANCE_STOPPED",
            Self::InstanceRemoved => "INSTANCE_REMOVED",
            Self::SessionNotFound => "SESSION_NOT_FOUND",
            Self::SessionNotRunning => "SESSION_NOT_RUNNING",
            Self::SessionRemoved => "SESSION_REMOVED",
            Self::TaskNotFound => "TASK_NOT_FOUND",
            Self::ActionNotFound => "ACTION_NOT_FOUND",
            Self::ActionNotRetryable => "ACTION_NOT_RETRYABLE",
            Self::UnknownActionRequiresResolution => "UNKNOWN_ACTION_REQUIRES_RESOLUTION",
            Self::IdempotencyKeyMismatch => "IDEMPOTENCY_KEY_MISMATCH",
            Self::ExecutorFailed => "EXECUTOR_FAILED",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::SnapshotIo => "SNAPSHOT_IO",
            Self::SnapshotCorrupt => "SNAPSHOT_CORRUPT",
            Self::SnapshotInvariantViolation => "SNAPSHOT_INVARIANT_VIOLATION",
        }
    }
}

impl fmt::Display for SessionErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Typed error returned by session/instance operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionError {
    pub code: SessionErrorCode,
    pub message: String,
}

impl SessionError {
    pub fn new(code: SessionErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for SessionError {}

/// Lifecycle state of an instance. Default instances never leave `Active`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    Active,
    Stopped,
    Removed,
}

/// Lifecycle state of a session.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Active,
    Removed,
}

/// Lifecycle state of a session run (execution instance).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Interrupted,
    Completed,
}

/// Lifecycle state of a task.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Active,
    Interrupted,
    Completed,
}

/// Status of a single task action/step.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    Pending,
    Running,
    Completed,
    Unknown,
    Failed,
}

/// Paired endpoint (Harness/device instance) record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EndpointRecord {
    pub endpoint_id: String,
    pub label: String,
    pub paired: bool,
    pub revoked: bool,
    pub connected: bool,
    pub default_instance_id: String,
    pub default_session_id: String,
    pub paired_at_unix: u64,
    pub updated_at_unix: u64,
}

/// A resident default instance or a derived child instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubInstance {
    pub id: String,
    pub endpoint_id: String,
    pub parent_id: Option<String>,
    pub is_default: bool,
    pub state: InstanceState,
    pub label: String,
    pub default_session_id: String,
    pub session_ids: Vec<String>,
    pub task_ids: Vec<String>,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

/// A single message inside a session context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionMessage {
    pub id: String,
    pub session_id: String,
    pub from_peer: String,
    pub connection_id: Option<String>,
    pub body: String,
    pub created_at_unix: u64,
}

/// A running/historical execution reference for a session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRun {
    pub run_id: String,
    pub state: RunState,
    pub started_at_unix: u64,
    pub updated_at_unix: u64,
}

/// Session context with preserved message history and task/run references.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubSession {
    pub id: String,
    pub endpoint_id: String,
    pub instance_id: String,
    pub is_endpoint_default: bool,
    pub state: SessionState,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
    pub messages: Vec<SessionMessage>,
    pub task_ids: Vec<String>,
    pub run: Option<SessionRun>,
    pub execution_count: u32,
    pub next_message_seq: u64,
}

/// One recoverable action/step of a task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskAction {
    pub id: String,
    pub step: u32,
    pub description: String,
    pub status: ActionStatus,
    pub executions: u32,
    pub idempotency_key: String,
    pub updated_at_unix: u64,
}

/// Task bound to one session/instance with ordered recoverable actions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubTask {
    pub id: String,
    pub endpoint_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub title: String,
    pub state: TaskState,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
    pub actions: Vec<TaskAction>,
}

/// Input descriptor for creating a task action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewTaskAction {
    pub description: String,
    pub idempotency_key: Option<String>,
}

impl NewTaskAction {
    pub fn new(description: impl Into<String>) -> Self {
        Self {
            description: description.into(),
            idempotency_key: None,
        }
    }

    pub fn with_idempotency_key(
        description: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Self {
        Self {
            description: description.into(),
            idempotency_key: Some(idempotency_key.into()),
        }
    }
}

/// Audit entry recorded for every mutating (and rejected) session/instance operation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionAuditEntry {
    pub seq: u64,
    pub timestamp_unix: u64,
    pub actor: String,
    pub endpoint_id: Option<String>,
    pub action: String,
    pub target: Option<String>,
    pub allowed: bool,
    pub detail: String,
}

/// Full serializable state of the session/instance registry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HubSessionState {
    pub schema_version: u16,
    pub endpoints: BTreeMap<String, EndpointRecord>,
    pub instances: BTreeMap<String, HubInstance>,
    pub sessions: BTreeMap<String, HubSession>,
    pub tasks: BTreeMap<String, HubTask>,
    pub next_instance_seq: u64,
    pub next_session_seq: u64,
    pub next_task_seq: u64,
    pub next_audit_seq: u64,
    pub audit: Vec<SessionAuditEntry>,
}

impl Default for HubSessionState {
    fn default() -> Self {
        Self {
            schema_version: SESSION_STATE_SCHEMA_VERSION,
            endpoints: BTreeMap::new(),
            instances: BTreeMap::new(),
            sessions: BTreeMap::new(),
            tasks: BTreeMap::new(),
            next_instance_seq: 0,
            next_session_seq: 0,
            next_task_seq: 0,
            next_audit_seq: 0,
            audit: Vec::new(),
        }
    }
}

/// Checksummed JSON snapshot envelope persisted by [`HubSessionRegistry::save_snapshot`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionSnapshotEnvelope {
    pub schema_version: u16,
    pub checksum_sha256: String,
    pub state: HubSessionState,
}

/// Returned reference to a session including its preserved history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRef {
    pub session_id: String,
    pub instance_id: String,
    pub endpoint_id: String,
    pub is_endpoint_default: bool,
    pub state: SessionState,
    pub run_id: Option<String>,
    pub run_state: Option<RunState>,
    pub execution_count: u32,
    pub history: Vec<SessionMessage>,
}

/// Result of routing a message into a session context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageReceipt {
    pub message: SessionMessage,
    pub session_id: String,
    pub instance_id: String,
    pub endpoint_id: String,
    pub routed_to_default: bool,
    pub history_len: usize,
}

/// Selector used when sending a message or addressing a session context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionSelector {
    /// Unspecified/default context (same as passing `None`).
    Default,
    /// Route to an instance's default session.
    Instance { id: String },
    /// Route to a specific session.
    Session { id: String },
}

/// Explicit resolution for an action left `Unknown` by a crash.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnknownActionResolution {
    /// Caller verified the action completed before the crash; no re-execution.
    ConfirmedCompleted,
    /// Caller explicitly retries the action; the idempotency key must match.
    Retry { idempotency_key: String },
}

/// Status of an endpoint's default instance/session after recovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefaultInstanceReport {
    pub endpoint_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub history_len: usize,
}

/// Action view included in the recovery report.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionReport {
    pub task_id: String,
    pub action_id: String,
    pub step: u32,
    pub status: ActionStatus,
    pub executions: u32,
    pub idempotency_key: String,
}

/// Result of reconciling state after an interruption/crash.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecoveryReport {
    pub recovered_at_unix: u64,
    pub default_instances: Vec<DefaultInstanceReport>,
    pub interrupted_runs: Vec<String>,
    pub completed_actions: Vec<ActionReport>,
    pub retryable_actions: Vec<ActionReport>,
    pub unknown_actions: Vec<ActionReport>,
    pub unknown_actions_require_explicit_resolution: bool,
}

/// Hook invoked once when a new session run is dispatched. Attach/resume-on-running paths
/// never call it again.
pub trait SessionExecutor: Send + Sync {
    fn start_run(&self, endpoint_id: &str, session_id: &str, run_id: &str) -> Result<(), String>;
}

/// Offline core-layer registry implementing SESSION-01..05.
pub struct HubSessionRegistry {
    state: HubSessionState,
    executor: Option<Arc<dyn SessionExecutor>>,
    audit_logger: Option<AuditLogger>,
}

impl Default for HubSessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl HubSessionRegistry {
    pub fn new() -> Self {
        Self {
            state: HubSessionState::default(),
            executor: None,
            audit_logger: None,
        }
    }

    pub fn set_executor(&mut self, executor: Option<Arc<dyn SessionExecutor>>) {
        self.executor = executor;
    }

    pub fn set_audit_logger(&mut self, audit_logger: AuditLogger) {
        self.audit_logger = Some(audit_logger);
    }

    pub fn audit_entries(&self) -> &[SessionAuditEntry] {
        &self.state.audit
    }

    pub fn state_snapshot(&self) -> HubSessionState {
        self.state.clone()
    }

    pub fn get_endpoint(&self, endpoint_id: &str) -> Option<&EndpointRecord> {
        let key = endpoint_id.trim().to_ascii_lowercase();
        self.state.endpoints.get(&key)
    }

    pub fn get_instance(&self, instance_id: &str) -> Option<&HubInstance> {
        self.state.instances.get(instance_id.trim())
    }

    pub fn get_session(&self, session_id: &str) -> Option<&HubSession> {
        self.state.sessions.get(session_id.trim())
    }

    pub fn get_task(&self, task_id: &str) -> Option<&HubTask> {
        self.state.tasks.get(task_id.trim())
    }

    fn record_audit(
        &mut self,
        actor: &str,
        endpoint_id: Option<&str>,
        action: &str,
        target: Option<&str>,
        allowed: bool,
        detail: impl Into<String>,
    ) {
        let detail = detail.into();
        self.state.next_audit_seq += 1;
        let seq = self.state.next_audit_seq;
        let entry = SessionAuditEntry {
            seq,
            timestamp_unix: now_unix_secs(),
            actor: actor.trim().to_string(),
            endpoint_id: endpoint_id.map(ToString::to_string),
            action: action.to_string(),
            target: target.map(ToString::to_string),
            allowed,
            detail: detail.clone(),
        };
        if let Some(logger) = &self.audit_logger {
            let preview = format!("target={} detail={}", target.unwrap_or("-"), detail);
            logger.record(&entry.actor, action, preview, allowed);
        }
        self.state.audit.push(entry);
    }

    fn deny<T>(
        &mut self,
        actor: &str,
        endpoint_id: Option<&str>,
        action: &str,
        target: Option<&str>,
        err: SessionError,
    ) -> Result<T, SessionError> {
        self.record_audit(
            actor,
            endpoint_id,
            action,
            target,
            false,
            format!("{}: {}", err.code.as_str(), err.message),
        );
        Err(err)
    }

    fn endpoint_authorized(&self, endpoint: &str) -> Result<EndpointRecord, SessionError> {
        let Some(rec) = self.state.endpoints.get(endpoint) else {
            return Err(SessionError::new(
                SessionErrorCode::EndpointNotPaired,
                format!("endpoint {endpoint} is not paired"),
            ));
        };
        if rec.revoked {
            return Err(SessionError::new(
                SessionErrorCode::EndpointRevoked,
                format!("endpoint {endpoint} is revoked"),
            ));
        }
        if !rec.paired {
            return Err(SessionError::new(
                SessionErrorCode::EndpointNotPaired,
                format!("endpoint {endpoint} is not paired"),
            ));
        }
        Ok(rec.clone())
    }

    fn authorize_owner_or_local(&self, actor: &str, endpoint: &str) -> Result<(), SessionError> {
        let a = actor.trim();
        if is_local_actor(a) || a.eq_ignore_ascii_case(endpoint) {
            return Ok(());
        }
        Err(SessionError::new(
            SessionErrorCode::Unauthorized,
            format!("actor {a} is not the owner or local host of endpoint {endpoint}"),
        ))
    }

    fn authorize_participant(&self, actor: &str, endpoint: &str) -> Result<(), SessionError> {
        let a = actor.trim();
        if is_local_actor(a) || a.eq_ignore_ascii_case(endpoint) {
            return Ok(());
        }
        let normalized = a.to_ascii_lowercase();
        match self.state.endpoints.get(&normalized) {
            Some(rec) if rec.revoked => Err(SessionError::new(
                SessionErrorCode::EndpointRevoked,
                format!("actor {a} is revoked"),
            )),
            Some(rec) if rec.paired => Ok(()),
            _ => Err(SessionError::new(
                SessionErrorCode::Unauthorized,
                format!("actor {a} is not authorized for endpoint {endpoint}"),
            )),
        }
    }

    fn allocate_instance_id(&mut self, endpoint: &str) -> String {
        loop {
            self.state.next_instance_seq += 1;
            let candidate = format!("{}::child-{:04}", endpoint, self.state.next_instance_seq);
            if !self.state.instances.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    fn allocate_session_id(&mut self, endpoint: &str) -> String {
        loop {
            self.state.next_session_seq += 1;
            let candidate = format!("{}::session-{:04}", endpoint, self.state.next_session_seq);
            if !self.state.sessions.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    fn allocate_task_id(&mut self, endpoint: &str) -> String {
        loop {
            self.state.next_task_seq += 1;
            let candidate = format!("{}::task-{:04}", endpoint, self.state.next_task_seq);
            if !self.state.tasks.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    fn session_ref(session: &HubSession) -> SessionRef {
        SessionRef {
            session_id: session.id.clone(),
            instance_id: session.instance_id.clone(),
            endpoint_id: session.endpoint_id.clone(),
            is_endpoint_default: session.is_endpoint_default,
            state: session.state,
            run_id: session.run.as_ref().map(|r| r.run_id.clone()),
            run_state: session.run.as_ref().map(|r| r.state),
            execution_count: session.execution_count,
            history: session.messages.clone(),
        }
    }

    // -------------------------------------------------------------------------
    // Endpoint lifecycle / pairing / revocation (SESSION-01, SESSION-02)
    // -------------------------------------------------------------------------

    /// Pair (or re-authorize) an endpoint. Idempotent: the existing default instance and
    /// default session (including their history) are reused, never replaced.
    pub fn pair_endpoint(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        label: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, "endpoint.pair", Some(endpoint_id), err);
            }
        };
        let actor_norm = actor.trim().to_ascii_lowercase();
        if !is_local_actor(actor) && actor_norm != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.pair",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::Unauthorized,
                    format!("actor {actor} cannot pair endpoint {endpoint}"),
                ),
            );
        }
        if let Some(existing) = self.state.endpoints.get(&endpoint).cloned() {
            if !is_local_actor(actor) {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    "endpoint.pair",
                    Some(&endpoint),
                    SessionError::new(
                        SessionErrorCode::Unauthorized,
                        format!(
                            "actor {actor} cannot re-pair existing endpoint {endpoint}; only local host may restore or re-pair it"
                        ),
                    ),
                );
            }
            if !self
                .state
                .instances
                .contains_key(&existing.default_instance_id)
                || !self
                    .state
                    .sessions
                    .contains_key(&existing.default_session_id)
            {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    "endpoint.pair",
                    Some(&endpoint),
                    SessionError::new(
                        SessionErrorCode::DefaultContextMissing,
                        "existing endpoint is missing its default instance/session; refusing to create a replacement",
                    ),
                );
            }
            let now = now_unix_secs();
            let (rec, was_revoked, was_paired) = {
                let rec = self
                    .state
                    .endpoints
                    .get_mut(&endpoint)
                    .expect("checked above");
                let was_revoked = rec.revoked;
                let was_paired = rec.paired;
                rec.paired = true;
                rec.revoked = false;
                if !label.trim().is_empty() {
                    rec.label = label.trim().to_string();
                }
                rec.updated_at_unix = now;
                (rec.clone(), was_revoked, was_paired)
            };
            let action = if was_revoked || !was_paired {
                "endpoint.reauthorized"
            } else {
                "endpoint.pair_idempotent"
            };
            self.record_audit(
                actor,
                Some(&endpoint),
                action,
                Some(&endpoint),
                true,
                format!(
                    "default_instance={} default_session={}",
                    rec.default_instance_id, rec.default_session_id
                ),
            );
            return Ok(rec);
        }

        let now = now_unix_secs();
        let default_inst_id = default_instance_id(&endpoint);
        let default_sess_id = default_session_id(&endpoint);
        let endpoint_label = if label.trim().is_empty() {
            endpoint.clone()
        } else {
            label.trim().to_string()
        };
        let endpoint_record = EndpointRecord {
            endpoint_id: endpoint.clone(),
            label: endpoint_label,
            paired: true,
            revoked: false,
            connected: false,
            default_instance_id: default_inst_id.clone(),
            default_session_id: default_sess_id.clone(),
            paired_at_unix: now,
            updated_at_unix: now,
        };
        let default_instance = HubInstance {
            id: default_inst_id.clone(),
            endpoint_id: endpoint.clone(),
            parent_id: None,
            is_default: true,
            state: InstanceState::Active,
            label: "default".to_string(),
            default_session_id: default_sess_id.clone(),
            session_ids: vec![default_sess_id.clone()],
            task_ids: Vec::new(),
            created_at_unix: now,
            updated_at_unix: now,
        };
        let default_session = HubSession {
            id: default_sess_id.clone(),
            endpoint_id: endpoint.clone(),
            instance_id: default_inst_id.clone(),
            is_endpoint_default: true,
            state: SessionState::Active,
            created_at_unix: now,
            updated_at_unix: now,
            messages: Vec::new(),
            task_ids: Vec::new(),
            run: None,
            execution_count: 0,
            next_message_seq: 0,
        };
        self.state
            .endpoints
            .insert(endpoint.clone(), endpoint_record.clone());
        self.state
            .instances
            .insert(default_inst_id.clone(), default_instance);
        self.state
            .sessions
            .insert(default_sess_id.clone(), default_session);
        self.record_audit(
            actor,
            Some(&endpoint),
            "endpoint.paired",
            Some(&endpoint),
            true,
            format!(
                "default_instance={} default_session={}",
                default_inst_id, default_sess_id
            ),
        );
        Ok(endpoint_record)
    }

    /// Re-authorize an existing revoked/unpaired endpoint without creating a new endpoint.
    pub fn authorize_endpoint(
        &mut self,
        actor: &str,
        endpoint_id: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, "endpoint.authorize", Some(endpoint_id), err);
            }
        };
        let Some(existing) = self.state.endpoints.get(&endpoint).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.authorize",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::EndpointNotPaired,
                    format!("endpoint {endpoint} is not paired"),
                ),
            );
        };
        if (existing.revoked || !existing.paired) && !is_local_actor(actor) {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.authorize",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::Unauthorized,
                    format!(
                        "actor {actor} cannot restore revoked/unpaired endpoint {endpoint}; only local host may re-authorize it"
                    ),
                ),
            );
        }
        if let Err(err) = self.authorize_owner_or_local(actor, &endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.authorize",
                Some(&endpoint),
                err,
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.paired = true;
            rec.revoked = false;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            actor,
            Some(&endpoint),
            "endpoint.reauthorized",
            Some(&endpoint),
            true,
            format!(
                "default_instance={} default_session={} preserved",
                rec.default_instance_id, rec.default_session_id
            ),
        );
        Ok(rec)
    }

    /// Explicitly revoke an endpoint. Inbound and outbound traffic is rejected until
    /// re-authorized; the default instance/session and history are preserved.
    pub fn revoke_endpoint(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        reason: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, "endpoint.revoke", Some(endpoint_id), err);
            }
        };
        if !self.state.endpoints.contains_key(&endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.revoke",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::EndpointNotPaired,
                    format!("endpoint {endpoint} is not paired"),
                ),
            );
        }
        if let Err(err) = self.authorize_owner_or_local(actor, &endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.revoke",
                Some(&endpoint),
                err,
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.revoked = true;
            rec.connected = false;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            actor,
            Some(&endpoint),
            "endpoint.revoke",
            Some(&endpoint),
            true,
            format!("reason={} default_context_preserved=true", reason.trim()),
        );
        Ok(rec)
    }

    /// Explicitly unpair an endpoint. Inbound and outbound traffic is rejected until paired
    /// again; the default instance/session and history are preserved for re-pairing.
    pub fn unpair_endpoint(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        reason: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, "endpoint.unpair", Some(endpoint_id), err);
            }
        };
        if !self.state.endpoints.contains_key(&endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.unpair",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::EndpointNotPaired,
                    format!("endpoint {endpoint} is not paired"),
                ),
            );
        }
        if let Err(err) = self.authorize_owner_or_local(actor, &endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "endpoint.unpair",
                Some(&endpoint),
                err,
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.paired = false;
            rec.revoked = false;
            rec.connected = false;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            actor,
            Some(&endpoint),
            "endpoint.unpair",
            Some(&endpoint),
            true,
            format!("reason={} default_context_preserved=true", reason.trim()),
        );
        Ok(rec)
    }

    /// Mark the endpoint connection as disconnected. Never deletes the default instance/session.
    pub fn disconnect_endpoint(
        &mut self,
        endpoint_id: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(
                    "lifecycle",
                    None,
                    "endpoint.disconnect",
                    Some(endpoint_id),
                    err,
                );
            }
        };
        if !self.state.endpoints.contains_key(&endpoint) {
            return self.deny(
                "lifecycle",
                Some(&endpoint),
                "endpoint.disconnect",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::EndpointNotPaired,
                    format!("endpoint {endpoint} is not paired"),
                ),
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.connected = false;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            "lifecycle",
            Some(&endpoint),
            "endpoint.disconnect",
            Some(&endpoint),
            true,
            format!("default_instance_retained={}", rec.default_instance_id),
        );
        Ok(rec)
    }

    /// Reconnect an authorized endpoint. Default instance/session/history remain unchanged.
    pub fn reconnect_endpoint(
        &mut self,
        endpoint_id: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(
                    "lifecycle",
                    None,
                    "endpoint.reconnect",
                    Some(endpoint_id),
                    err,
                );
            }
        };
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(
                "lifecycle",
                Some(&endpoint),
                "endpoint.reconnect",
                Some(&endpoint),
                err,
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.connected = true;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            "lifecycle",
            Some(&endpoint),
            "endpoint.reconnect",
            Some(&endpoint),
            true,
            format!("default_instance_retained={}", rec.default_instance_id),
        );
        Ok(rec)
    }

    /// Idle timeout lifecycle hook: explicitly retains the default instance/session.
    pub fn handle_idle_timeout(
        &mut self,
        endpoint_id: &str,
    ) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(
                    "lifecycle",
                    None,
                    "lifecycle.idle_timeout",
                    Some(endpoint_id),
                    err,
                );
            }
        };
        if !self.state.endpoints.contains_key(&endpoint) {
            return self.deny(
                "lifecycle",
                Some(&endpoint),
                "lifecycle.idle_timeout",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::EndpointNotPaired,
                    format!("endpoint {endpoint} is not paired"),
                ),
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            "lifecycle",
            Some(&endpoint),
            "lifecycle.idle_timeout",
            Some(&endpoint),
            true,
            format!(
                "default_instance_retained={} default_session_retained={}",
                rec.default_instance_id, rec.default_session_id
            ),
        );
        Ok(rec)
    }

    /// GUI-closed lifecycle hook: explicitly retains the default instance/session.
    pub fn handle_ui_closed(&mut self, endpoint_id: &str) -> Result<EndpointRecord, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(
                    "lifecycle",
                    None,
                    "lifecycle.ui_closed",
                    Some(endpoint_id),
                    err,
                );
            }
        };
        if !self.state.endpoints.contains_key(&endpoint) {
            return self.deny(
                "lifecycle",
                Some(&endpoint),
                "lifecycle.ui_closed",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::EndpointNotPaired,
                    format!("endpoint {endpoint} is not paired"),
                ),
            );
        }
        let now = now_unix_secs();
        let rec = {
            let rec = self
                .state
                .endpoints
                .get_mut(&endpoint)
                .expect("checked above");
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            "lifecycle",
            Some(&endpoint),
            "lifecycle.ui_closed",
            Some(&endpoint),
            true,
            format!(
                "default_instance_retained={} default_session_retained={}",
                rec.default_instance_id, rec.default_session_id
            ),
        );
        Ok(rec)
    }

    // -------------------------------------------------------------------------
    // Instance management (SESSION-02, SESSION-03)
    // -------------------------------------------------------------------------

    /// Create a derived child instance under the endpoint's default instance. The child gets
    /// a unique ID and its own primary session.
    pub fn create_child_instance(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        label: &str,
    ) -> Result<HubInstance, SessionError> {
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, "instance.create_child", Some(endpoint_id), err);
            }
        };
        if let Err(err) = self.authorize_owner_or_local(actor, &endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "instance.create_child",
                Some(&endpoint),
                err,
            );
        }
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(
                actor,
                Some(&endpoint),
                "instance.create_child",
                Some(&endpoint),
                err,
            );
        }
        let default_inst_id = default_instance_id(&endpoint);
        let Some(default_inst) = self.state.instances.get(&default_inst_id).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                "instance.create_child",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::DefaultContextMissing,
                    "default instance is missing",
                ),
            );
        };
        if !default_inst.is_default || default_inst.state != InstanceState::Active {
            return self.deny(
                actor,
                Some(&endpoint),
                "instance.create_child",
                Some(&endpoint),
                SessionError::new(
                    SessionErrorCode::DefaultContextMissing,
                    "default instance is not active",
                ),
            );
        }
        let child_id = self.allocate_instance_id(&endpoint);
        let session_id = self.allocate_session_id(&endpoint);
        let now = now_unix_secs();
        let child_label = if label.trim().is_empty() {
            child_id.clone()
        } else {
            label.trim().to_string()
        };
        let child = HubInstance {
            id: child_id.clone(),
            endpoint_id: endpoint.clone(),
            parent_id: Some(default_inst.id.clone()),
            is_default: false,
            state: InstanceState::Active,
            label: child_label.clone(),
            default_session_id: session_id.clone(),
            session_ids: vec![session_id.clone()],
            task_ids: Vec::new(),
            created_at_unix: now,
            updated_at_unix: now,
        };
        let session = HubSession {
            id: session_id.clone(),
            endpoint_id: endpoint.clone(),
            instance_id: child_id.clone(),
            is_endpoint_default: false,
            state: SessionState::Active,
            created_at_unix: now,
            updated_at_unix: now,
            messages: Vec::new(),
            task_ids: Vec::new(),
            run: None,
            execution_count: 0,
            next_message_seq: 0,
        };
        self.state.sessions.insert(session_id.clone(), session);
        self.state.instances.insert(child_id.clone(), child.clone());
        if let Some(parent) = self.state.instances.get_mut(&default_inst.id) {
            parent.updated_at_unix = now;
        }
        self.record_audit(
            actor,
            Some(&endpoint),
            "instance.create_child",
            Some(&child_id),
            true,
            format!(
                "parent={} session={} label={}",
                default_inst.id, session_id, child_label
            ),
        );
        Ok(child)
    }

    /// List instances for an endpoint (default first, then children by ID).
    pub fn list_instances(&self, endpoint_id: &str) -> Result<Vec<HubInstance>, SessionError> {
        let endpoint = normalize_endpoint_id(endpoint_id)?;
        if !self.state.endpoints.contains_key(&endpoint) {
            return Err(SessionError::new(
                SessionErrorCode::EndpointNotPaired,
                format!("endpoint {endpoint} is not paired"),
            ));
        }
        let mut instances: Vec<HubInstance> = self
            .state
            .instances
            .values()
            .filter(|inst| inst.endpoint_id == endpoint)
            .cloned()
            .collect();
        instances.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(instances)
    }

    /// List all instances across endpoints ordered by ID.
    pub fn list_all_instances(&self) -> Vec<HubInstance> {
        self.state.instances.values().cloned().collect()
    }

    /// List sessions for an endpoint ordered by ID.
    pub fn list_sessions(&self, endpoint_id: &str) -> Result<Vec<HubSession>, SessionError> {
        let endpoint = normalize_endpoint_id(endpoint_id)?;
        if !self.state.endpoints.contains_key(&endpoint) {
            return Err(SessionError::new(
                SessionErrorCode::EndpointNotPaired,
                format!("endpoint {endpoint} is not paired"),
            ));
        }
        Ok(self
            .state
            .sessions
            .values()
            .filter(|sess| sess.endpoint_id == endpoint)
            .cloned()
            .collect())
    }

    /// List tasks bound to a session ordered by ID.
    pub fn list_tasks(&self, session_id: &str) -> Result<Vec<HubTask>, SessionError> {
        let sid = session_id.trim();
        if !self.state.sessions.contains_key(sid) {
            return Err(SessionError::new(
                SessionErrorCode::SessionNotFound,
                format!("session {sid} not found"),
            ));
        }
        Ok(self
            .state
            .tasks
            .values()
            .filter(|task| task.session_id == sid)
            .cloned()
            .collect())
    }

    /// Stop a child instance. Stopping/removing a default instance is always rejected with
    /// `PrimaryInstanceProtected`, regardless of caller identity.
    pub fn stop_instance(
        &mut self,
        actor: &str,
        instance_id: &str,
    ) -> Result<HubInstance, SessionError> {
        let id = instance_id.trim();
        let Some(inst) = self.state.instances.get(id).cloned() else {
            return self.deny(
                actor,
                None,
                "instance.stop",
                Some(id),
                SessionError::new(
                    SessionErrorCode::InstanceNotFound,
                    format!("instance {id} not found"),
                ),
            );
        };
        if inst.is_default {
            return self.deny(
                actor,
                Some(&inst.endpoint_id),
                "instance.stop",
                Some(id),
                SessionError::new(
                    SessionErrorCode::PrimaryInstanceProtected,
                    "default instance cannot be stopped; only explicit endpoint revocation stops external service",
                ),
            );
        }
        if let Err(err) = self.authorize_owner_or_local(actor, &inst.endpoint_id) {
            return self.deny(
                actor,
                Some(&inst.endpoint_id),
                "instance.stop",
                Some(id),
                err,
            );
        }
        if !is_local_actor(actor) {
            if let Err(err) = self.endpoint_authorized(&inst.endpoint_id) {
                return self.deny(
                    actor,
                    Some(&inst.endpoint_id),
                    "instance.stop",
                    Some(id),
                    err,
                );
            }
        }
        if inst.state == InstanceState::Removed {
            return self.deny(
                actor,
                Some(&inst.endpoint_id),
                "instance.stop",
                Some(id),
                SessionError::new(
                    SessionErrorCode::InstanceRemoved,
                    format!("instance {id} was removed"),
                ),
            );
        }
        if inst.state == InstanceState::Stopped {
            self.record_audit(
                actor,
                Some(&inst.endpoint_id),
                "instance.stop.noop",
                Some(id),
                true,
                "instance already stopped",
            );
            return Ok(inst);
        }
        let now = now_unix_secs();
        let updated = {
            let rec = self.state.instances.get_mut(id).expect("checked above");
            rec.state = InstanceState::Stopped;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            actor,
            Some(&inst.endpoint_id),
            "instance.stop",
            Some(id),
            true,
            format!(
                "parent={} sessions={} default_instance_untouched={}",
                inst.parent_id.as_deref().unwrap_or("-"),
                updated.session_ids.len(),
                default_instance_id(&inst.endpoint_id)
            ),
        );
        Ok(updated)
    }

    /// Remove a child instance (and mark its sessions removed). Removing a default instance is
    /// always rejected with `PrimaryInstanceProtected`.
    pub fn remove_instance(
        &mut self,
        actor: &str,
        instance_id: &str,
    ) -> Result<HubInstance, SessionError> {
        let id = instance_id.trim();
        let Some(inst) = self.state.instances.get(id).cloned() else {
            return self.deny(
                actor,
                None,
                "instance.remove",
                Some(id),
                SessionError::new(
                    SessionErrorCode::InstanceNotFound,
                    format!("instance {id} not found"),
                ),
            );
        };
        if inst.is_default {
            return self.deny(
                actor,
                Some(&inst.endpoint_id),
                "instance.remove",
                Some(id),
                SessionError::new(
                    SessionErrorCode::PrimaryInstanceProtected,
                    "default instance cannot be removed; it is the resident primary entry",
                ),
            );
        }
        if let Err(err) = self.authorize_owner_or_local(actor, &inst.endpoint_id) {
            return self.deny(
                actor,
                Some(&inst.endpoint_id),
                "instance.remove",
                Some(id),
                err,
            );
        }
        if !is_local_actor(actor) {
            if let Err(err) = self.endpoint_authorized(&inst.endpoint_id) {
                return self.deny(
                    actor,
                    Some(&inst.endpoint_id),
                    "instance.remove",
                    Some(id),
                    err,
                );
            }
        }
        if inst.state == InstanceState::Removed {
            return self.deny(
                actor,
                Some(&inst.endpoint_id),
                "instance.remove",
                Some(id),
                SessionError::new(
                    SessionErrorCode::InstanceRemoved,
                    format!("instance {id} was already removed"),
                ),
            );
        }
        let now = now_unix_secs();
        for sid in &inst.session_ids {
            if let Some(session) = self.state.sessions.get_mut(sid) {
                session.state = SessionState::Removed;
                session.updated_at_unix = now;
                if let Some(run) = session.run.as_mut() {
                    if run.state == RunState::Running {
                        run.state = RunState::Interrupted;
                        run.updated_at_unix = now;
                    }
                }
            }
        }
        let updated = {
            let rec = self.state.instances.get_mut(id).expect("checked above");
            rec.state = InstanceState::Removed;
            rec.updated_at_unix = now;
            rec.clone()
        };
        self.record_audit(
            actor,
            Some(&inst.endpoint_id),
            "instance.remove",
            Some(id),
            true,
            format!(
                "parent={} sessions_marked_removed={} default_instance_untouched={}",
                inst.parent_id.as_deref().unwrap_or("-"),
                updated.session_ids.len(),
                default_instance_id(&inst.endpoint_id)
            ),
        );
        Ok(updated)
    }

    // -------------------------------------------------------------------------
    // Message routing (SESSION-01, SESSION-02)
    // -------------------------------------------------------------------------

    /// Send a message without an explicit connection identifier.
    pub fn send_message(
        &mut self,
        from_peer: &str,
        to_endpoint: &str,
        selector: Option<&SessionSelector>,
        body: &str,
    ) -> Result<MessageReceipt, SessionError> {
        self.send_message_from_connection(from_peer, None, to_endpoint, selector, body)
    }

    /// Send a message from a specific source/connection. `selector == None` or
    /// `SessionSelector::Default` routes into the recipient endpoint's single default session.
    pub fn send_message_from_connection(
        &mut self,
        from_peer: &str,
        connection_id: Option<&str>,
        to_endpoint: &str,
        selector: Option<&SessionSelector>,
        body: &str,
    ) -> Result<MessageReceipt, SessionError> {
        let action = "message.send";
        let endpoint = match normalize_endpoint_id(to_endpoint) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(from_peer, None, action, Some(to_endpoint), err);
            }
        };
        let rec = match self.endpoint_authorized(&endpoint) {
            Ok(rec) => rec,
            Err(err) => {
                return self.deny(from_peer, Some(&endpoint), action, Some(&endpoint), err);
            }
        };
        let from = from_peer.trim();
        if from.is_empty() {
            return self.deny(
                from_peer,
                Some(&endpoint),
                action,
                Some(&endpoint),
                SessionError::new(SessionErrorCode::InvalidRequest, "sender identity is empty"),
            );
        }
        if !is_local_actor(from) {
            let from_norm = from.to_ascii_lowercase();
            match self.state.endpoints.get(&from_norm) {
                Some(sender) if sender.revoked => {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(&endpoint),
                        SessionError::new(
                            SessionErrorCode::EndpointRevoked,
                            format!("sender {from} is revoked"),
                        ),
                    );
                }
                Some(sender) if sender.paired => {}
                _ => {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(&endpoint),
                        SessionError::new(
                            SessionErrorCode::Unauthorized,
                            format!("sender {from} is not a paired endpoint"),
                        ),
                    );
                }
            }
        }

        let (session_id, routed_to_default) = match selector {
            None | Some(SessionSelector::Default) => {
                match self.state.instances.get(&rec.default_instance_id) {
                    Some(inst) if inst.is_default && inst.state == InstanceState::Active => {
                        if self.state.sessions.contains_key(&rec.default_session_id) {
                            (rec.default_session_id.clone(), true)
                        } else {
                            return self.deny(
                                from_peer,
                                Some(&endpoint),
                                action,
                                Some(&rec.default_session_id),
                                SessionError::new(
                                    SessionErrorCode::DefaultContextMissing,
                                    "default session is missing",
                                ),
                            );
                        }
                    }
                    _ => {
                        return self.deny(
                            from_peer,
                            Some(&endpoint),
                            action,
                            Some(&rec.default_instance_id),
                            SessionError::new(
                                SessionErrorCode::DefaultContextMissing,
                                "default instance is missing or not active",
                            ),
                        );
                    }
                }
            }
            Some(SessionSelector::Instance { id }) => {
                let iid = id.trim();
                let Some(inst) = self.state.instances.get(iid) else {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(iid),
                        SessionError::new(
                            SessionErrorCode::InstanceNotFound,
                            format!("instance {iid} not found"),
                        ),
                    );
                };
                if inst.endpoint_id != endpoint {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(iid),
                        SessionError::new(
                            SessionErrorCode::InstanceNotFound,
                            format!("instance {iid} does not belong to endpoint {endpoint}"),
                        ),
                    );
                }
                match inst.state {
                    InstanceState::Active => (inst.default_session_id.clone(), false),
                    InstanceState::Stopped => {
                        return self.deny(
                            from_peer,
                            Some(&endpoint),
                            action,
                            Some(iid),
                            SessionError::new(
                                SessionErrorCode::InstanceStopped,
                                format!("instance {iid} is stopped"),
                            ),
                        );
                    }
                    InstanceState::Removed => {
                        return self.deny(
                            from_peer,
                            Some(&endpoint),
                            action,
                            Some(iid),
                            SessionError::new(
                                SessionErrorCode::InstanceRemoved,
                                format!("instance {iid} was removed"),
                            ),
                        );
                    }
                }
            }
            Some(SessionSelector::Session { id }) => {
                let sid = id.trim();
                let Some(sess) = self.state.sessions.get(sid) else {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(sid),
                        SessionError::new(
                            SessionErrorCode::SessionNotFound,
                            format!("session {sid} not found"),
                        ),
                    );
                };
                if sess.endpoint_id != endpoint {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(sid),
                        SessionError::new(
                            SessionErrorCode::SessionNotFound,
                            format!("session {sid} does not belong to endpoint {endpoint}"),
                        ),
                    );
                }
                if sess.state == SessionState::Removed {
                    return self.deny(
                        from_peer,
                        Some(&endpoint),
                        action,
                        Some(sid),
                        SessionError::new(
                            SessionErrorCode::SessionRemoved,
                            format!("session {sid} was removed"),
                        ),
                    );
                }
                match self.state.instances.get(&sess.instance_id) {
                    Some(inst) if inst.state == InstanceState::Active => (sid.to_string(), false),
                    Some(inst) if inst.state == InstanceState::Stopped => {
                        return self.deny(
                            from_peer,
                            Some(&endpoint),
                            action,
                            Some(sid),
                            SessionError::new(
                                SessionErrorCode::InstanceStopped,
                                format!("instance {} is stopped", inst.id),
                            ),
                        );
                    }
                    Some(_) => {
                        return self.deny(
                            from_peer,
                            Some(&endpoint),
                            action,
                            Some(sid),
                            SessionError::new(
                                SessionErrorCode::InstanceRemoved,
                                format!("instance for session {sid} was removed"),
                            ),
                        );
                    }
                    None => {
                        return self.deny(
                            from_peer,
                            Some(&endpoint),
                            action,
                            Some(sid),
                            SessionError::new(
                                SessionErrorCode::DefaultContextMissing,
                                format!("instance for session {sid} is missing"),
                            ),
                        );
                    }
                }
            }
        };

        let now = now_unix_secs();
        let (message, instance_id, history_len) = {
            let sess = self
                .state
                .sessions
                .get_mut(&session_id)
                .expect("resolved session exists");
            let message = append_message(sess, from, connection_id, body, now);
            (message, sess.instance_id.clone(), sess.messages.len())
        };
        if let Some(inst) = self.state.instances.get_mut(&instance_id) {
            inst.updated_at_unix = now;
        }
        self.record_audit(
            from,
            Some(&endpoint),
            action,
            Some(&session_id),
            true,
            format!(
                "routed_to_default={} instance={} history_len={}",
                routed_to_default, instance_id, history_len
            ),
        );
        Ok(MessageReceipt {
            message,
            session_id,
            instance_id,
            endpoint_id: endpoint,
            routed_to_default,
            history_len,
        })
    }

    // -------------------------------------------------------------------------
    // Session operations (SESSION-04)
    // -------------------------------------------------------------------------

    /// Create a new derived session (optionally under a specific instance) and dispatch its
    /// first run through the configured executor exactly once. The endpoint's default session
    /// reference and history are never changed.
    pub fn new_session(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        instance_id: Option<&str>,
        initial_prompt: Option<&str>,
    ) -> Result<SessionRef, SessionError> {
        let action = "session.new";
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, action, Some(endpoint_id), err);
            }
        };
        if let Err(err) = self.authorize_participant(actor, &endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(&endpoint), err);
        }
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(&endpoint), err);
        }
        let target_instance_id = match instance_id {
            Some(raw) => raw.trim().to_string(),
            None => default_instance_id(&endpoint),
        };
        let Some(inst) = self.state.instances.get(&target_instance_id).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(&target_instance_id),
                SessionError::new(
                    SessionErrorCode::InstanceNotFound,
                    format!("instance {target_instance_id} not found"),
                ),
            );
        };
        if inst.endpoint_id != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(&target_instance_id),
                SessionError::new(
                    SessionErrorCode::InstanceNotFound,
                    format!("instance {target_instance_id} does not belong to endpoint {endpoint}"),
                ),
            );
        }
        match inst.state {
            InstanceState::Active => {}
            InstanceState::Stopped => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(&target_instance_id),
                    SessionError::new(
                        SessionErrorCode::InstanceStopped,
                        format!("instance {target_instance_id} is stopped"),
                    ),
                );
            }
            InstanceState::Removed => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(&target_instance_id),
                    SessionError::new(
                        SessionErrorCode::InstanceRemoved,
                        format!("instance {target_instance_id} was removed"),
                    ),
                );
            }
        }
        let previous_session_seq = self.state.next_session_seq;
        let session_id = self.allocate_session_id(&endpoint);
        let run_id = format!("{session_id}::run-1");
        if let Some(executor) = &self.executor {
            if let Err(message) = executor.start_run(&endpoint, &session_id, &run_id) {
                self.state.next_session_seq = previous_session_seq;
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(&session_id),
                    SessionError::new(
                        SessionErrorCode::ExecutorFailed,
                        format!("executor failed to start run: {message}"),
                    ),
                );
            }
        }
        let now = now_unix_secs();
        let mut messages = Vec::new();
        let mut next_message_seq = 0u64;
        if let Some(prompt) = initial_prompt {
            next_message_seq += 1;
            messages.push(SessionMessage {
                id: format!("{session_id}::msg-{next_message_seq:04}"),
                session_id: session_id.clone(),
                from_peer: actor.trim().to_string(),
                connection_id: None,
                body: prompt.to_string(),
                created_at_unix: now,
            });
        }
        let session = HubSession {
            id: session_id.clone(),
            endpoint_id: endpoint.clone(),
            instance_id: inst.id.clone(),
            is_endpoint_default: false,
            state: SessionState::Active,
            created_at_unix: now,
            updated_at_unix: now,
            messages,
            task_ids: Vec::new(),
            run: Some(SessionRun {
                run_id: run_id.clone(),
                state: RunState::Running,
                started_at_unix: now,
                updated_at_unix: now,
            }),
            execution_count: 1,
            next_message_seq,
        };
        let session_ref = Self::session_ref(&session);
        self.state.sessions.insert(session_id.clone(), session);
        if let Some(inst_mut) = self.state.instances.get_mut(&inst.id) {
            inst_mut.session_ids.push(session_id.clone());
            inst_mut.updated_at_unix = now;
        }
        self.record_audit(
            actor,
            Some(&endpoint),
            action,
            Some(&session_id),
            true,
            format!(
                "instance={} run={} execution_count=1 default_session_unchanged={}",
                inst.id,
                run_id,
                default_session_id(&endpoint)
            ),
        );
        Ok(session_ref)
    }

    /// Attach to an already-running session. Reuses the existing run/context and never
    /// dispatches a second execution; repeated attach is idempotent.
    pub fn attach_session(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        session_id: &str,
    ) -> Result<SessionRef, SessionError> {
        let action = "session.attach";
        let sid = session_id.trim();
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, action, Some(sid), err);
            }
        };
        if let Err(err) = self.authorize_participant(actor, &endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} not found"),
                ),
            );
        };
        if session.endpoint_id != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} does not belong to endpoint {endpoint}"),
                ),
            );
        }
        if session.state == SessionState::Removed {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionRemoved,
                    format!("session {sid} was removed"),
                ),
            );
        }
        match self.state.instances.get(&session.instance_id) {
            Some(inst) if inst.state == InstanceState::Active => {}
            Some(inst) if inst.state == InstanceState::Stopped => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceStopped,
                        format!("instance {} is stopped", inst.id),
                    ),
                );
            }
            Some(_) => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceRemoved,
                        format!("instance for session {sid} was removed"),
                    ),
                );
            }
            None => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::DefaultContextMissing,
                        format!("instance for session {sid} is missing"),
                    ),
                );
            }
        }
        let Some(run) = session.run.as_ref() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotRunning,
                    format!("session {sid} has no running execution"),
                ),
            );
        };
        if run.state != RunState::Running {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotRunning,
                    format!("session {sid} is not running (state={:?})", run.state),
                ),
            );
        }
        self.record_audit(
            actor,
            Some(&endpoint),
            action,
            Some(sid),
            true,
            format!(
                "instance={} run={} execution_count={} reused_running=true",
                session.instance_id, run.run_id, session.execution_count
            ),
        );
        Ok(Self::session_ref(&session))
    }

    /// Resume a historical session: preserves its context/history, and starts a new run once
    /// when no execution is currently running. If the session is already running this behaves
    /// like `attach_session` and does not dispatch another execution.
    pub fn resume_session(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        session_id: &str,
        new_prompt: Option<&str>,
    ) -> Result<SessionRef, SessionError> {
        let action = "session.resume";
        let sid = session_id.trim();
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, action, Some(sid), err);
            }
        };
        if let Err(err) = self.authorize_participant(actor, &endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} not found"),
                ),
            );
        };
        if session.endpoint_id != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} does not belong to endpoint {endpoint}"),
                ),
            );
        }
        if session.state == SessionState::Removed {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionRemoved,
                    format!("session {sid} was removed"),
                ),
            );
        }
        match self.state.instances.get(&session.instance_id) {
            Some(inst) if inst.state == InstanceState::Active => {}
            Some(inst) if inst.state == InstanceState::Stopped => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceStopped,
                        format!("instance {} is stopped", inst.id),
                    ),
                );
            }
            Some(_) => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceRemoved,
                        format!("instance for session {sid} was removed"),
                    ),
                );
            }
            None => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::DefaultContextMissing,
                        format!("instance for session {sid} is missing"),
                    ),
                );
            }
        }
        let running = session
            .run
            .as_ref()
            .map(|r| r.state == RunState::Running)
            .unwrap_or(false);
        let now = now_unix_secs();
        if running {
            let updated = {
                let sess = self.state.sessions.get_mut(sid).expect("checked above");
                if let Some(prompt) = new_prompt {
                    append_message(sess, actor, None, prompt, now);
                }
                sess.updated_at_unix = now;
                sess.clone()
            };
            if let Some(inst) = self.state.instances.get_mut(&updated.instance_id) {
                inst.updated_at_unix = now;
            }
            self.record_audit(
                actor,
                Some(&endpoint),
                "session.resume.attach_running",
                Some(sid),
                true,
                format!(
                    "run={} execution_count={} reused_running=true history_len={}",
                    updated
                        .run
                        .as_ref()
                        .map(|r| r.run_id.as_str())
                        .unwrap_or("-"),
                    updated.execution_count,
                    updated.messages.len()
                ),
            );
            return Ok(Self::session_ref(&updated));
        }
        let next_exec = session.execution_count + 1;
        let run_id = format!("{sid}::run-{next_exec}");
        if let Some(executor) = &self.executor {
            if let Err(message) = executor.start_run(&endpoint, sid, &run_id) {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::ExecutorFailed,
                        format!("executor failed to start run: {message}"),
                    ),
                );
            }
        }
        let updated = {
            let sess = self.state.sessions.get_mut(sid).expect("checked above");
            sess.execution_count = next_exec;
            sess.run = Some(SessionRun {
                run_id: run_id.clone(),
                state: RunState::Running,
                started_at_unix: now,
                updated_at_unix: now,
            });
            sess.updated_at_unix = now;
            if let Some(prompt) = new_prompt {
                append_message(sess, actor, None, prompt, now);
            }
            sess.clone()
        };
        if let Some(inst) = self.state.instances.get_mut(&updated.instance_id) {
            inst.updated_at_unix = now;
        }
        self.record_audit(
            actor,
            Some(&endpoint),
            action,
            Some(sid),
            true,
            format!(
                "run={} execution_count={} history_len={}",
                run_id,
                next_exec,
                updated.messages.len()
            ),
        );
        Ok(Self::session_ref(&updated))
    }

    /// Mark the running execution of a session as completed (normal termination).
    pub fn complete_session_run(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        session_id: &str,
    ) -> Result<SessionRef, SessionError> {
        let action = "session.run.complete";
        let sid = session_id.trim();
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, action, Some(sid), err);
            }
        };
        if let Err(err) = self.authorize_participant(actor, &endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} not found"),
                ),
            );
        };
        if session.endpoint_id != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} does not belong to endpoint {endpoint}"),
                ),
            );
        }
        let Some(instance) = self.state.instances.get(&session.instance_id) else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::DefaultContextMissing,
                    format!("instance for session {sid} is missing"),
                ),
            );
        };
        match instance.state {
            InstanceState::Active => {}
            InstanceState::Stopped => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceStopped,
                        format!("instance {} is stopped", instance.id),
                    ),
                );
            }
            InstanceState::Removed => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceRemoved,
                        format!("instance {} was removed", instance.id),
                    ),
                );
            }
        }
        if session.state == SessionState::Removed {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionRemoved,
                    format!("session {sid} was removed"),
                ),
            );
        }
        let Some(run) = session.run.as_ref() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotRunning,
                    format!("session {sid} has no run"),
                ),
            );
        };
        if run.state == RunState::Completed {
            self.record_audit(
                actor,
                Some(&endpoint),
                "session.run.complete.noop",
                Some(sid),
                true,
                format!("run={} already completed", run.run_id),
            );
            return Ok(Self::session_ref(&session));
        }
        if run.state != RunState::Running {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotRunning,
                    format!("session {sid} run is {:?}", run.state),
                ),
            );
        }
        let now = now_unix_secs();
        let updated = {
            let sess = self.state.sessions.get_mut(sid).expect("checked above");
            if let Some(run) = sess.run.as_mut() {
                run.state = RunState::Completed;
                run.updated_at_unix = now;
            }
            sess.updated_at_unix = now;
            sess.clone()
        };
        self.record_audit(
            actor,
            Some(&endpoint),
            action,
            Some(sid),
            true,
            format!(
                "run={} execution_count={}",
                updated
                    .run
                    .as_ref()
                    .map(|r| r.run_id.as_str())
                    .unwrap_or("-"),
                updated.execution_count
            ),
        );
        Ok(Self::session_ref(&updated))
    }

    /// Remove a non-default session. The default session (or an instance's primary default
    /// session) is always rejected with `PrimarySessionProtected`.
    pub fn remove_session(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        session_id: &str,
    ) -> Result<(), SessionError> {
        let action = "session.remove";
        let sid = session_id.trim();
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return self.deny(
                actor,
                None,
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} not found"),
                ),
            );
        };
        let is_primary = session.is_endpoint_default
            || self
                .state
                .instances
                .get(&session.instance_id)
                .map(|inst| inst.default_session_id == sid)
                .unwrap_or(false);
        if is_primary {
            return self.deny(
                actor,
                Some(&session.endpoint_id),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::PrimarySessionProtected,
                    "default session cannot be removed; it is the resident primary context",
                ),
            );
        }
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, action, Some(sid), err);
            }
        };
        if session.endpoint_id != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} does not belong to endpoint {endpoint}"),
                ),
            );
        }
        if let Err(err) = self.authorize_owner_or_local(actor, &endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        if !is_local_actor(actor) {
            if let Err(err) = self.endpoint_authorized(&endpoint) {
                return self.deny(actor, Some(&endpoint), action, Some(sid), err);
            }
        }
        if session.state == SessionState::Removed {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionRemoved,
                    format!("session {sid} was already removed"),
                ),
            );
        }
        let now = now_unix_secs();
        if let Some(sess) = self.state.sessions.get_mut(sid) {
            sess.state = SessionState::Removed;
            sess.updated_at_unix = now;
            if let Some(run) = sess.run.as_mut() {
                if run.state == RunState::Running {
                    run.state = RunState::Interrupted;
                    run.updated_at_unix = now;
                }
            }
        }
        self.record_audit(
            actor,
            Some(&endpoint),
            action,
            Some(sid),
            true,
            format!(
                "instance={} default_session_untouched={}",
                session.instance_id,
                default_session_id(&endpoint)
            ),
        );
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Task/action operations (SESSION-03, SESSION-04, SESSION-05)
    // -------------------------------------------------------------------------

    /// Create a task bound to a session with ordered recoverable actions.
    pub fn create_task(
        &mut self,
        actor: &str,
        endpoint_id: &str,
        session_id: &str,
        title: &str,
        actions: Vec<NewTaskAction>,
    ) -> Result<HubTask, SessionError> {
        let action = "task.create";
        let sid = session_id.trim();
        let endpoint = match normalize_endpoint_id(endpoint_id) {
            Ok(e) => e,
            Err(err) => {
                return self.deny(actor, None, action, Some(sid), err);
            }
        };
        if let Err(err) = self.authorize_participant(actor, &endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        if let Err(err) = self.endpoint_authorized(&endpoint) {
            return self.deny(actor, Some(&endpoint), action, Some(sid), err);
        }
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} not found"),
                ),
            );
        };
        if session.endpoint_id != endpoint {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionNotFound,
                    format!("session {sid} does not belong to endpoint {endpoint}"),
                ),
            );
        }
        if session.state == SessionState::Removed {
            return self.deny(
                actor,
                Some(&endpoint),
                action,
                Some(sid),
                SessionError::new(
                    SessionErrorCode::SessionRemoved,
                    format!("session {sid} was removed"),
                ),
            );
        }
        match self.state.instances.get(&session.instance_id) {
            Some(inst) if inst.state == InstanceState::Active => {}
            Some(inst) if inst.state == InstanceState::Stopped => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceStopped,
                        format!("instance {} is stopped", inst.id),
                    ),
                );
            }
            Some(_) => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::InstanceRemoved,
                        format!("instance for session {sid} was removed"),
                    ),
                );
            }
            None => {
                return self.deny(
                    actor,
                    Some(&endpoint),
                    action,
                    Some(sid),
                    SessionError::new(
                        SessionErrorCode::DefaultContextMissing,
                        format!("instance for session {sid} is missing"),
                    ),
                );
            }
        }
        let task_id = self.allocate_task_id(&endpoint);
        let now = now_unix_secs();
        let mut built_actions = Vec::with_capacity(actions.len());
        for (index, new_action) in actions.into_iter().enumerate() {
            let step = index as u32 + 1;
            let id = format!("{task_id}::step-{step:02}");
            let description = {
                let trimmed = new_action.description.trim();
                if trimmed.is_empty() {
                    format!("step {step}")
                } else {
                    trimmed.to_string()
                }
            };
            let idempotency_key = new_action
                .idempotency_key
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
                .unwrap_or_else(|| format!("{task_id}:step-{step:02}:idem"));
            built_actions.push(TaskAction {
                id,
                step,
                description,
                status: ActionStatus::Pending,
                executions: 0,
                idempotency_key,
                updated_at_unix: now,
            });
        }
        let task_title = if title.trim().is_empty() {
            "task".to_string()
        } else {
            title.trim().to_string()
        };
        let task = HubTask {
            id: task_id.clone(),
            endpoint_id: endpoint.clone(),
            instance_id: session.instance_id.clone(),
            session_id: sid.to_string(),
            title: task_title,
            state: TaskState::Active,
            created_at_unix: now,
            updated_at_unix: now,
            actions: built_actions,
        };
        self.state.tasks.insert(task_id.clone(), task.clone());
        if let Some(sess) = self.state.sessions.get_mut(sid) {
            sess.task_ids.push(task_id.clone());
            sess.updated_at_unix = now;
        }
        if let Some(inst) = self.state.instances.get_mut(&task.instance_id) {
            inst.task_ids.push(task_id.clone());
            inst.updated_at_unix = now;
        }
        self.record_audit(
            actor,
            Some(&endpoint),
            action,
            Some(&task_id),
            true,
            format!(
                "session={} instance={} actions={}",
                sid,
                task.instance_id,
                task.actions.len()
            ),
        );
        Ok(task)
    }

    fn validate_task_context(
        &mut self,
        actor: &str,
        task: &HubTask,
        action: &str,
        action_id: &str,
    ) -> Result<(), SessionError> {
        if let Err(err) = self.authorize_participant(actor, &task.endpoint_id) {
            return Err(self.deny_audited(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(&task.id),
                Some(action_id),
                err,
            ));
        }
        if let Err(err) = self.endpoint_authorized(&task.endpoint_id) {
            return Err(self.deny_audited(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(&task.id),
                Some(action_id),
                err,
            ));
        }
        if let Some(sess) = self.state.sessions.get(&task.session_id) {
            if sess.state == SessionState::Removed {
                let err = SessionError::new(
                    SessionErrorCode::SessionRemoved,
                    format!("session {} was removed", task.session_id),
                );
                return Err(self.deny_audited(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(&task.id),
                    Some(action_id),
                    err,
                ));
            }
        } else {
            let err = SessionError::new(
                SessionErrorCode::SessionNotFound,
                format!("session {} not found", task.session_id),
            );
            return Err(self.deny_audited(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(&task.id),
                Some(action_id),
                err,
            ));
        }
        match self.state.instances.get(&task.instance_id) {
            Some(inst) if inst.state == InstanceState::Active => Ok(()),
            Some(inst) if inst.state == InstanceState::Stopped => {
                let err = SessionError::new(
                    SessionErrorCode::InstanceStopped,
                    format!("instance {} is stopped", inst.id),
                );
                Err(self.deny_audited(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(&task.id),
                    Some(action_id),
                    err,
                ))
            }
            Some(_) => {
                let err = SessionError::new(
                    SessionErrorCode::InstanceRemoved,
                    format!("instance {} was removed", task.instance_id),
                );
                Err(self.deny_audited(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(&task.id),
                    Some(action_id),
                    err,
                ))
            }
            None => {
                let err = SessionError::new(
                    SessionErrorCode::DefaultContextMissing,
                    format!("instance {} is missing", task.instance_id),
                );
                Err(self.deny_audited(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(&task.id),
                    Some(action_id),
                    err,
                ))
            }
        }
    }

    fn deny_audited(
        &mut self,
        actor: &str,
        endpoint_id: Option<&str>,
        action: &str,
        task_id: Option<&str>,
        action_id: Option<&str>,
        err: SessionError,
    ) -> SessionError {
        let target = match (task_id, action_id) {
            (Some(t), Some(a)) => Some(format!("{t}/{a}")),
            (Some(t), None) => Some(t.to_string()),
            _ => None,
        };
        self.record_audit(
            actor,
            endpoint_id,
            action,
            target.as_deref(),
            false,
            format!("{}: {}", err.code.as_str(), err.message),
        );
        err
    }

    /// Execute a pending action once. Re-executing a `Completed` action is an idempotent no-op
    /// that does not increment `executions`. `Running`/`Unknown` actions require explicit
    /// completion/recovery resolution.
    pub fn execute_action(
        &mut self,
        actor: &str,
        task_id: &str,
        action_id: &str,
    ) -> Result<TaskAction, SessionError> {
        let action = "action.execute";
        let tid = task_id.trim();
        let aid = action_id.trim();
        let Some(task) = self.state.tasks.get(tid).cloned() else {
            return self.deny(
                actor,
                None,
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::TaskNotFound,
                    format!("task {tid} not found"),
                ),
            );
        };
        self.validate_task_context(actor, &task, action, aid)?;
        let Some(index) = task.actions.iter().position(|a| a.id == aid) else {
            return self.deny(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::ActionNotFound,
                    format!("action {aid} not found in task {tid}"),
                ),
            );
        };
        let current = task.actions[index].clone();
        match current.status {
            ActionStatus::Completed => {
                self.record_audit(
                    actor,
                    Some(&task.endpoint_id),
                    "action.execute.idempotent_noop",
                    Some(tid),
                    true,
                    format!(
                        "action={} already completed; executions={} unchanged",
                        aid, current.executions
                    ),
                );
                return Ok(current);
            }
            ActionStatus::Pending => {}
            ActionStatus::Running => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::ActionNotRetryable,
                        format!("action {aid} is currently running"),
                    ),
                );
            }
            ActionStatus::Unknown => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::UnknownActionRequiresResolution,
                        format!(
                            "action {aid} has unknown status; resolve explicitly with idempotency key {}",
                            current.idempotency_key
                        ),
                    ),
                );
            }
            ActionStatus::Failed => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::ActionNotRetryable,
                        format!("action {aid} previously failed"),
                    ),
                );
            }
        }
        let now = now_unix_secs();
        let updated = {
            let task_mut = self.state.tasks.get_mut(tid).expect("checked above");
            let act = &mut task_mut.actions[index];
            act.status = ActionStatus::Completed;
            act.executions += 1;
            act.updated_at_unix = now;
            task_mut.updated_at_unix = now;
            let clone = act.clone();
            refresh_task_state(task_mut);
            clone
        };
        self.record_audit(
            actor,
            Some(&task.endpoint_id),
            action,
            Some(tid),
            true,
            format!(
                "action={} step={} executions={} status=completed",
                updated.id, updated.step, updated.executions
            ),
        );
        Ok(updated)
    }

    /// Begin a pending action (marks it `Running` and increments its execution count once).
    pub fn begin_action(
        &mut self,
        actor: &str,
        task_id: &str,
        action_id: &str,
    ) -> Result<TaskAction, SessionError> {
        let action = "action.begin";
        let tid = task_id.trim();
        let aid = action_id.trim();
        let Some(task) = self.state.tasks.get(tid).cloned() else {
            return self.deny(
                actor,
                None,
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::TaskNotFound,
                    format!("task {tid} not found"),
                ),
            );
        };
        self.validate_task_context(actor, &task, action, aid)?;
        let Some(index) = task.actions.iter().position(|a| a.id == aid) else {
            return self.deny(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::ActionNotFound,
                    format!("action {aid} not found in task {tid}"),
                ),
            );
        };
        let current = task.actions[index].clone();
        match current.status {
            ActionStatus::Pending => {}
            ActionStatus::Unknown => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::UnknownActionRequiresResolution,
                        format!("action {aid} is unknown; resolve explicitly"),
                    ),
                );
            }
            _ => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::ActionNotRetryable,
                        format!("action {aid} is {:?} and cannot begin", current.status),
                    ),
                );
            }
        }
        let now = now_unix_secs();
        let updated = {
            let task_mut = self.state.tasks.get_mut(tid).expect("checked above");
            let act = &mut task_mut.actions[index];
            act.status = ActionStatus::Running;
            act.executions += 1;
            act.updated_at_unix = now;
            task_mut.updated_at_unix = now;
            let clone = act.clone();
            refresh_task_state(task_mut);
            clone
        };
        self.record_audit(
            actor,
            Some(&task.endpoint_id),
            action,
            Some(tid),
            true,
            format!(
                "action={} step={} executions={} status=running",
                updated.id, updated.step, updated.executions
            ),
        );
        Ok(updated)
    }

    /// Complete a running action.
    pub fn complete_action(
        &mut self,
        actor: &str,
        task_id: &str,
        action_id: &str,
    ) -> Result<TaskAction, SessionError> {
        let action = "action.complete";
        let tid = task_id.trim();
        let aid = action_id.trim();
        let Some(task) = self.state.tasks.get(tid).cloned() else {
            return self.deny(
                actor,
                None,
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::TaskNotFound,
                    format!("task {tid} not found"),
                ),
            );
        };
        self.validate_task_context(actor, &task, action, aid)?;
        let Some(index) = task.actions.iter().position(|a| a.id == aid) else {
            return self.deny(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::ActionNotFound,
                    format!("action {aid} not found in task {tid}"),
                ),
            );
        };
        let current = task.actions[index].clone();
        match current.status {
            ActionStatus::Running => {}
            ActionStatus::Completed => {
                self.record_audit(
                    actor,
                    Some(&task.endpoint_id),
                    "action.complete.idempotent_noop",
                    Some(tid),
                    true,
                    format!("action={} already completed", aid),
                );
                return Ok(current);
            }
            ActionStatus::Unknown => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::UnknownActionRequiresResolution,
                        format!("action {aid} is unknown; resolve explicitly"),
                    ),
                );
            }
            _ => {
                return self.deny(
                    actor,
                    Some(&task.endpoint_id),
                    action,
                    Some(tid),
                    SessionError::new(
                        SessionErrorCode::ActionNotRetryable,
                        format!("action {aid} is {:?} and cannot complete", current.status),
                    ),
                );
            }
        }
        let now = now_unix_secs();
        let updated = {
            let task_mut = self.state.tasks.get_mut(tid).expect("checked above");
            let act = &mut task_mut.actions[index];
            act.status = ActionStatus::Completed;
            act.updated_at_unix = now;
            task_mut.updated_at_unix = now;
            let clone = act.clone();
            refresh_task_state(task_mut);
            clone
        };
        self.record_audit(
            actor,
            Some(&task.endpoint_id),
            action,
            Some(tid),
            true,
            format!(
                "action={} step={} executions={} status=completed",
                updated.id, updated.step, updated.executions
            ),
        );
        Ok(updated)
    }

    /// Continue all `Pending` actions of a task once. `Completed` actions are not re-executed
    /// and `Unknown` actions are left untouched for explicit resolution.
    pub fn continue_pending_actions(
        &mut self,
        actor: &str,
        task_id: &str,
    ) -> Result<Vec<TaskAction>, SessionError> {
        let action = "task.continue_pending";
        let tid = task_id.trim();
        let Some(task) = self.state.tasks.get(tid).cloned() else {
            return self.deny(
                actor,
                None,
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::TaskNotFound,
                    format!("task {tid} not found"),
                ),
            );
        };
        self.validate_task_context(actor, &task, action, "")?;
        let now = now_unix_secs();
        let executed = {
            let task_mut = self.state.tasks.get_mut(tid).expect("checked above");
            let mut executed = Vec::new();
            for act in &mut task_mut.actions {
                if act.status == ActionStatus::Pending {
                    act.status = ActionStatus::Completed;
                    act.executions += 1;
                    act.updated_at_unix = now;
                    executed.push(act.clone());
                }
            }
            task_mut.updated_at_unix = now;
            refresh_task_state(task_mut);
            executed
        };
        let unknown_remaining = self
            .state
            .tasks
            .get(tid)
            .map(|t| {
                t.actions
                    .iter()
                    .filter(|a| a.status == ActionStatus::Unknown)
                    .count()
            })
            .unwrap_or(0);
        self.record_audit(
            actor,
            Some(&task.endpoint_id),
            action,
            Some(tid),
            true,
            format!(
                "executed_pending={} unknown_left_for_explicit_resolution={}",
                executed.len(),
                unknown_remaining
            ),
        );
        Ok(executed)
    }

    /// Explicitly resolve an `Unknown` action. A retry must present the exact idempotency key
    /// recorded for the action; mismatches are rejected without mutating state.
    pub fn resolve_unknown_action(
        &mut self,
        actor: &str,
        task_id: &str,
        action_id: &str,
        resolution: UnknownActionResolution,
    ) -> Result<TaskAction, SessionError> {
        let action = "action.resolve_unknown";
        let tid = task_id.trim();
        let aid = action_id.trim();
        let Some(task) = self.state.tasks.get(tid).cloned() else {
            return self.deny(
                actor,
                None,
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::TaskNotFound,
                    format!("task {tid} not found"),
                ),
            );
        };
        self.validate_task_context(actor, &task, action, aid)?;
        let Some(index) = task.actions.iter().position(|a| a.id == aid) else {
            return self.deny(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::ActionNotFound,
                    format!("action {aid} not found in task {tid}"),
                ),
            );
        };
        let current = task.actions[index].clone();
        if current.status != ActionStatus::Unknown {
            return self.deny(
                actor,
                Some(&task.endpoint_id),
                action,
                Some(tid),
                SessionError::new(
                    SessionErrorCode::ActionNotRetryable,
                    format!(
                        "action {aid} is {:?}; only unknown actions can be resolved explicitly",
                        current.status
                    ),
                ),
            );
        }
        let now = now_unix_secs();
        let (updated, audit_action, detail) = match resolution {
            UnknownActionResolution::ConfirmedCompleted => {
                let updated = {
                    let task_mut = self.state.tasks.get_mut(tid).expect("checked above");
                    let act = &mut task_mut.actions[index];
                    act.status = ActionStatus::Completed;
                    act.updated_at_unix = now;
                    task_mut.updated_at_unix = now;
                    let clone = act.clone();
                    refresh_task_state(task_mut);
                    clone
                };
                (
                    updated,
                    "action.resolve_unknown.confirmed_completed",
                    format!(
                        "action={} confirmed completed; executions={} unchanged",
                        aid, current.executions
                    ),
                )
            }
            UnknownActionResolution::Retry { idempotency_key } => {
                if idempotency_key.trim() != current.idempotency_key {
                    return self.deny(
                        actor,
                        Some(&task.endpoint_id),
                        action,
                        Some(tid),
                        SessionError::new(
                            SessionErrorCode::IdempotencyKeyMismatch,
                            format!(
                                "idempotency key mismatch for action {aid}; refusing to re-execute unknown action"
                            ),
                        ),
                    );
                }
                let updated = {
                    let task_mut = self.state.tasks.get_mut(tid).expect("checked above");
                    let act = &mut task_mut.actions[index];
                    act.status = ActionStatus::Completed;
                    act.executions += 1;
                    act.updated_at_unix = now;
                    task_mut.updated_at_unix = now;
                    let clone = act.clone();
                    refresh_task_state(task_mut);
                    clone
                };
                let new_executions = updated.executions;
                (
                    updated,
                    "action.resolve_unknown.retry",
                    format!(
                        "action={} retried with matching idempotency key; executions={}",
                        aid, new_executions
                    ),
                )
            }
        };
        self.record_audit(
            actor,
            Some(&task.endpoint_id),
            audit_action,
            Some(tid),
            true,
            detail,
        );
        Ok(updated)
    }

    // -------------------------------------------------------------------------
    // Crash recovery (SESSION-05)
    // -------------------------------------------------------------------------

    /// Reconcile state after an interruption/crash:
    /// - `Running` runs become `Interrupted`;
    /// - `Running` actions become `Unknown` (never auto-retried);
    /// - `Pending` actions stay retryable via `continue_pending_actions`;
    /// - `Completed` actions keep their execution counts unchanged.
    ///
    /// Default instance/session identity and history are never recreated or replaced.
    pub fn recover_after_crash(&mut self, actor: &str) -> Result<RecoveryReport, SessionError> {
        let action = "recovery.reconcile";
        if !is_recovery_actor(actor) {
            return self.deny(
                actor,
                None,
                action,
                None,
                SessionError::new(
                    SessionErrorCode::Unauthorized,
                    "only local/system recovery may reconcile hub session state",
                ),
            );
        }
        if let Err(err) = validate_state(&self.state) {
            return self.deny(actor, None, action, None, err);
        }
        let now = now_unix_secs();
        let mut interrupted_runs = Vec::new();
        for session in self.state.sessions.values_mut() {
            if let Some(run) = session.run.as_mut() {
                if run.state == RunState::Running {
                    run.state = RunState::Interrupted;
                    run.updated_at_unix = now;
                    interrupted_runs.push(run.run_id.clone());
                }
            }
        }
        for task in self.state.tasks.values_mut() {
            let mut changed = false;
            for act in &mut task.actions {
                if act.status == ActionStatus::Running {
                    act.status = ActionStatus::Unknown;
                    act.updated_at_unix = now;
                    changed = true;
                }
            }
            if changed {
                task.updated_at_unix = now;
            }
            refresh_task_state(task);
        }

        let mut default_instances = Vec::new();
        for (endpoint_id, record) in &self.state.endpoints {
            let history_len = self
                .state
                .sessions
                .get(&record.default_session_id)
                .map(|s| s.messages.len())
                .unwrap_or(0);
            default_instances.push(DefaultInstanceReport {
                endpoint_id: endpoint_id.clone(),
                instance_id: record.default_instance_id.clone(),
                session_id: record.default_session_id.clone(),
                history_len,
            });
        }
        let mut completed_actions = Vec::new();
        let mut retryable_actions = Vec::new();
        let mut unknown_actions = Vec::new();
        for task in self.state.tasks.values() {
            for act in &task.actions {
                let report = ActionReport {
                    task_id: task.id.clone(),
                    action_id: act.id.clone(),
                    step: act.step,
                    status: act.status,
                    executions: act.executions,
                    idempotency_key: act.idempotency_key.clone(),
                };
                match act.status {
                    ActionStatus::Completed => completed_actions.push(report),
                    ActionStatus::Pending => retryable_actions.push(report),
                    ActionStatus::Unknown => unknown_actions.push(report),
                    ActionStatus::Running | ActionStatus::Failed => {}
                }
            }
        }
        self.record_audit(
            actor,
            None,
            action,
            None,
            true,
            format!(
                "interrupted_runs={} completed_actions={} retryable_actions={} unknown_actions={} default_instances={}",
                interrupted_runs.len(),
                completed_actions.len(),
                retryable_actions.len(),
                unknown_actions.len(),
                default_instances.len()
            ),
        );
        Ok(RecoveryReport {
            recovered_at_unix: now,
            default_instances,
            interrupted_runs,
            completed_actions,
            retryable_actions,
            unknown_actions,
            unknown_actions_require_explicit_resolution: true,
        })
    }

    // -------------------------------------------------------------------------
    // Snapshot persistence (SESSION-05)
    // -------------------------------------------------------------------------

    /// Build a checksummed snapshot envelope of the current state.
    pub fn snapshot_envelope(&self) -> Result<SessionSnapshotEnvelope, SessionError> {
        validate_state(&self.state)?;
        let state_bytes = serde_json::to_vec(&self.state).map_err(|e| {
            SessionError::new(
                SessionErrorCode::SnapshotIo,
                format!("serialize session state: {e}"),
            )
        })?;
        Ok(SessionSnapshotEnvelope {
            schema_version: SESSION_STATE_SCHEMA_VERSION,
            checksum_sha256: sha256_hex(&state_bytes),
            state: self.state.clone(),
        })
    }

    /// Atomically persist the current state to `dir/hub-sessions.snapshot.json`.
    pub fn save_snapshot(&self, dir: &Path) -> Result<PathBuf, SessionError> {
        let envelope = self.snapshot_envelope()?;
        let body = serde_json::to_vec(&envelope).map_err(|e| {
            SessionError::new(
                SessionErrorCode::SnapshotIo,
                format!("serialize snapshot envelope: {e}"),
            )
        })?;
        std::fs::create_dir_all(dir).map_err(|e| {
            SessionError::new(
                SessionErrorCode::SnapshotIo,
                format!("create snapshot dir {}: {e}", dir.display()),
            )
        })?;
        let dest = dir.join(SESSION_SNAPSHOT_FILE);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = dir.join(format!(
            "{SESSION_SNAPSHOT_FILE}.tmp.{}.{nanos}",
            std::process::id()
        ));
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|e| {
                    SessionError::new(
                        SessionErrorCode::SnapshotIo,
                        format!("open snapshot temp {}: {e}", tmp.display()),
                    )
                })?;
            file.write_all(&body).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                SessionError::new(
                    SessionErrorCode::SnapshotIo,
                    format!("write snapshot temp: {e}"),
                )
            })?;
            file.sync_all().map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                SessionError::new(
                    SessionErrorCode::SnapshotIo,
                    format!("sync snapshot temp: {e}"),
                )
            })?;
        }
        if let Err(err) = atomic_replace(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(SessionError::new(
                SessionErrorCode::SnapshotIo,
                format!("atomic snapshot replace {}: {err}", dest.display()),
            ));
        }
        Ok(dest)
    }

    /// Load and validate a snapshot from `dir/hub-sessions.snapshot.json`.
    pub fn load_snapshot(dir: &Path) -> Result<Self, SessionError> {
        let path = dir.join(SESSION_SNAPSHOT_FILE);
        let raw = std::fs::read(&path).map_err(|e| {
            SessionError::new(
                SessionErrorCode::SnapshotIo,
                format!("read snapshot {}: {e}", path.display()),
            )
        })?;
        let envelope: SessionSnapshotEnvelope = serde_json::from_slice(&raw).map_err(|e| {
            SessionError::new(
                SessionErrorCode::SnapshotCorrupt,
                format!("parse snapshot {}: {e}", path.display()),
            )
        })?;
        Self::restore_from_envelope(envelope)
    }

    /// Validate a snapshot envelope (schema + checksum + structural invariants) and rebuild a
    /// fresh registry. Corrupt or invariant-violating snapshots fail closed.
    pub fn restore_from_envelope(envelope: SessionSnapshotEnvelope) -> Result<Self, SessionError> {
        if envelope.schema_version != SESSION_STATE_SCHEMA_VERSION {
            return Err(SessionError::new(
                SessionErrorCode::SnapshotCorrupt,
                format!(
                    "unsupported snapshot envelope schema version {}",
                    envelope.schema_version
                ),
            ));
        }
        if envelope.state.schema_version != SESSION_STATE_SCHEMA_VERSION {
            return Err(SessionError::new(
                SessionErrorCode::SnapshotCorrupt,
                format!(
                    "unsupported state schema version {}",
                    envelope.state.schema_version
                ),
            ));
        }
        let state_bytes = serde_json::to_vec(&envelope.state).map_err(|e| {
            SessionError::new(
                SessionErrorCode::SnapshotCorrupt,
                format!("re-serialize snapshot state: {e}"),
            )
        })?;
        let expected = sha256_hex(&state_bytes);
        if !constant_time_eq_hex(&expected, &envelope.checksum_sha256) {
            return Err(SessionError::new(
                SessionErrorCode::SnapshotCorrupt,
                "snapshot checksum mismatch",
            ));
        }
        validate_state(&envelope.state)?;
        Ok(Self {
            state: envelope.state,
            executor: None,
            audit_logger: None,
        })
    }
}

fn append_message(
    session: &mut HubSession,
    from_peer: &str,
    connection_id: Option<&str>,
    body: &str,
    now: u64,
) -> SessionMessage {
    session.next_message_seq += 1;
    let message = SessionMessage {
        id: format!("{}::msg-{:04}", session.id, session.next_message_seq),
        session_id: session.id.clone(),
        from_peer: from_peer.trim().to_string(),
        connection_id: connection_id
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty()),
        body: body.to_string(),
        created_at_unix: now,
    };
    session.messages.push(message.clone());
    session.updated_at_unix = now;
    message
}

fn refresh_task_state(task: &mut HubTask) {
    let all_completed = !task.actions.is_empty()
        && task
            .actions
            .iter()
            .all(|a| a.status == ActionStatus::Completed);
    let any_unknown = task
        .actions
        .iter()
        .any(|a| a.status == ActionStatus::Unknown);
    task.state = if all_completed {
        TaskState::Completed
    } else if any_unknown {
        TaskState::Interrupted
    } else {
        TaskState::Active
    };
}

fn atomic_replace(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    match std::fs::rename(tmp, dest) {
        Ok(()) => Ok(()),
        Err(err) => {
            #[cfg(windows)]
            {
                if dest.exists() {
                    let backup = dest.with_extension("json.bak");
                    let _ = std::fs::remove_file(&backup);
                    std::fs::rename(dest, &backup)?;
                    return match std::fs::rename(tmp, dest) {
                        Ok(()) => {
                            let _ = std::fs::remove_file(&backup);
                            Ok(())
                        }
                        Err(rename_err) => {
                            let _ = std::fs::rename(&backup, dest);
                            Err(rename_err)
                        }
                    };
                }
                Err(err)
            }
            #[cfg(not(windows))]
            {
                Err(err)
            }
        }
    }
}

fn validate_state(state: &HubSessionState) -> Result<(), SessionError> {
    let violation =
        |message: String| SessionError::new(SessionErrorCode::SnapshotInvariantViolation, message);
    let corrupt = |message: String| SessionError::new(SessionErrorCode::SnapshotCorrupt, message);
    if state.schema_version != SESSION_STATE_SCHEMA_VERSION {
        return Err(violation(format!(
            "unsupported state schema version {}",
            state.schema_version
        )));
    }
    let mut seen_endpoint_ids = HashSet::new();
    for (key, endpoint) in &state.endpoints {
        if *key != endpoint.endpoint_id {
            return Err(corrupt(format!(
                "endpoint map key {key} does not match record endpoint_id {}",
                endpoint.endpoint_id
            )));
        }
        if !seen_endpoint_ids.insert(endpoint.endpoint_id.as_str()) {
            return Err(corrupt(format!(
                "duplicate endpoint record id {}",
                endpoint.endpoint_id
            )));
        }
        let expected_instance = default_instance_id(&endpoint.endpoint_id);
        let expected_session = default_session_id(&endpoint.endpoint_id);
        if endpoint.default_instance_id != expected_instance {
            return Err(violation(format!(
                "endpoint {} default_instance_id {} != {expected_instance}",
                endpoint.endpoint_id, endpoint.default_instance_id
            )));
        }
        if endpoint.default_session_id != expected_session {
            return Err(violation(format!(
                "endpoint {} default_session_id {} != {expected_session}",
                endpoint.endpoint_id, endpoint.default_session_id
            )));
        }
        let Some(default_instance) = state.instances.get(&expected_instance) else {
            return Err(violation(format!(
                "endpoint {} is missing default instance {expected_instance}",
                endpoint.endpoint_id
            )));
        };
        if !default_instance.is_default
            || default_instance.parent_id.is_some()
            || default_instance.endpoint_id != endpoint.endpoint_id
            || default_instance.state != InstanceState::Active
            || default_instance.default_session_id != expected_session
        {
            return Err(violation(format!(
                "endpoint {} default instance {expected_instance} has invalid flags/state",
                endpoint.endpoint_id
            )));
        }
        let Some(default_session) = state.sessions.get(&expected_session) else {
            return Err(violation(format!(
                "endpoint {} is missing default session {expected_session}",
                endpoint.endpoint_id
            )));
        };
        if !default_session.is_endpoint_default
            || default_session.endpoint_id != endpoint.endpoint_id
            || default_session.instance_id != expected_instance
            || default_session.state != SessionState::Active
        {
            return Err(violation(format!(
                "endpoint {} default session {expected_session} has invalid flags/state",
                endpoint.endpoint_id
            )));
        }
        let default_instances = state
            .instances
            .values()
            .filter(|inst| inst.endpoint_id == endpoint.endpoint_id && inst.is_default)
            .count();
        if default_instances != 1 {
            return Err(violation(format!(
                "endpoint {} has {default_instances} default instances (expected exactly 1)",
                endpoint.endpoint_id
            )));
        }
        let default_sessions = state
            .sessions
            .values()
            .filter(|sess| sess.endpoint_id == endpoint.endpoint_id && sess.is_endpoint_default)
            .count();
        if default_sessions != 1 {
            return Err(violation(format!(
                "endpoint {} has {default_sessions} default sessions (expected exactly 1)",
                endpoint.endpoint_id
            )));
        }
    }
    let mut seen_instance_ids = HashSet::new();
    for (key, instance) in &state.instances {
        if *key != instance.id {
            return Err(corrupt(format!(
                "instance map key {key} does not match record id {}",
                instance.id
            )));
        }
        if !seen_instance_ids.insert(instance.id.as_str()) {
            return Err(corrupt(format!(
                "duplicate instance record id {}",
                instance.id
            )));
        }
        if !state.endpoints.contains_key(&instance.endpoint_id) {
            return Err(violation(format!(
                "instance {} references unknown endpoint {}",
                instance.id, instance.endpoint_id
            )));
        }
        let expected_default = default_instance_id(&instance.endpoint_id);
        if instance.is_default {
            if instance.id != expected_default {
                return Err(violation(format!(
                    "instance {} is marked default but expected {expected_default}",
                    instance.id
                )));
            }
        } else if instance.parent_id.as_deref() != Some(expected_default.as_str()) {
            return Err(violation(format!(
                "child instance {} has invalid parent {:?}",
                instance.id, instance.parent_id
            )));
        }
        let Some(primary_session) = state.sessions.get(&instance.default_session_id) else {
            return Err(violation(format!(
                "instance {} references missing default session {}",
                instance.id, instance.default_session_id
            )));
        };
        if primary_session.instance_id != instance.id
            || primary_session.endpoint_id != instance.endpoint_id
        {
            return Err(violation(format!(
                "instance {} default session {} is mismatched",
                instance.id, instance.default_session_id
            )));
        }
        if instance.state == InstanceState::Removed {
            if primary_session.state != SessionState::Removed {
                return Err(violation(format!(
                    "removed instance {} has active default session {}",
                    instance.id, instance.default_session_id
                )));
            }
        } else if primary_session.state != SessionState::Active {
            return Err(violation(format!(
                "active/stopped instance {} has removed default session {}",
                instance.id, instance.default_session_id
            )));
        }
        if !instance.session_ids.contains(&instance.default_session_id) {
            return Err(violation(format!(
                "instance {} session_ids omits its default session",
                instance.id
            )));
        }
        let mut seen_sessions = HashSet::new();
        for sid in &instance.session_ids {
            if !seen_sessions.insert(sid.as_str()) {
                return Err(violation(format!(
                    "instance {} has duplicate session id {sid}",
                    instance.id
                )));
            }
            let Some(session) = state.sessions.get(sid) else {
                return Err(violation(format!(
                    "instance {} references missing session {sid}",
                    instance.id
                )));
            };
            if session.instance_id != instance.id || session.endpoint_id != instance.endpoint_id {
                return Err(violation(format!(
                    "session {sid} does not belong to instance {}",
                    instance.id
                )));
            }
            if instance.state == InstanceState::Removed && session.state != SessionState::Removed {
                return Err(violation(format!(
                    "removed instance {} still has active session {sid}",
                    instance.id
                )));
            }
        }
        let mut seen_tasks = HashSet::new();
        for tid in &instance.task_ids {
            if !seen_tasks.insert(tid.as_str()) {
                return Err(violation(format!(
                    "instance {} has duplicate task id {tid}",
                    instance.id
                )));
            }
            let Some(task) = state.tasks.get(tid) else {
                return Err(violation(format!(
                    "instance {} references missing task {tid}",
                    instance.id
                )));
            };
            if task.instance_id != instance.id || task.endpoint_id != instance.endpoint_id {
                return Err(violation(format!(
                    "task {tid} does not belong to instance {}",
                    instance.id
                )));
            }
        }
    }
    let mut seen_session_ids = HashSet::new();
    for (key, session) in &state.sessions {
        if *key != session.id {
            return Err(corrupt(format!(
                "session map key {key} does not match record id {}",
                session.id
            )));
        }
        if !seen_session_ids.insert(session.id.as_str()) {
            return Err(corrupt(format!(
                "duplicate session record id {}",
                session.id
            )));
        }
        if !state.endpoints.contains_key(&session.endpoint_id) {
            return Err(violation(format!(
                "session {} references unknown endpoint {}",
                session.id, session.endpoint_id
            )));
        }
        let Some(instance) = state.instances.get(&session.instance_id) else {
            return Err(violation(format!(
                "session {} references missing instance {}",
                session.id, session.instance_id
            )));
        };
        if instance.endpoint_id != session.endpoint_id {
            return Err(violation(format!(
                "session {} endpoint does not match its instance",
                session.id
            )));
        }
        if !instance.session_ids.contains(&session.id) {
            return Err(violation(format!(
                "session {} is not listed in instance {} session_ids",
                session.id, instance.id
            )));
        }
        if session.is_endpoint_default
            && (session.id != default_session_id(&session.endpoint_id) || !instance.is_default)
        {
            return Err(violation(format!(
                "session {} is marked endpoint default but is not the canonical default",
                session.id
            )));
        }
        let mut seen_tasks = HashSet::new();
        for tid in &session.task_ids {
            if !seen_tasks.insert(tid.as_str()) {
                return Err(violation(format!(
                    "session {} has duplicate task id {tid}",
                    session.id
                )));
            }
            let Some(task) = state.tasks.get(tid) else {
                return Err(violation(format!(
                    "session {} references missing task {tid}",
                    session.id
                )));
            };
            if task.session_id != session.id {
                return Err(violation(format!(
                    "task {tid} does not belong to session {}",
                    session.id
                )));
            }
        }
    }
    let mut seen_task_ids = HashSet::new();
    for (key, task) in &state.tasks {
        if *key != task.id {
            return Err(corrupt(format!(
                "task map key {key} does not match record id {}",
                task.id
            )));
        }
        if !seen_task_ids.insert(task.id.as_str()) {
            return Err(corrupt(format!("duplicate task record id {}", task.id)));
        }
        let Some(session) = state.sessions.get(&task.session_id) else {
            return Err(violation(format!(
                "task {} references missing session {}",
                task.id, task.session_id
            )));
        };
        if session.instance_id != task.instance_id || session.endpoint_id != task.endpoint_id {
            return Err(violation(format!(
                "task {} context does not match its session",
                task.id
            )));
        }
        if !session.task_ids.contains(&task.id) {
            return Err(violation(format!(
                "task {} is not listed in session {} task_ids",
                task.id, session.id
            )));
        }
        let Some(instance) = state.instances.get(&task.instance_id) else {
            return Err(violation(format!(
                "task {} references missing instance {}",
                task.id, task.instance_id
            )));
        };
        if !instance.task_ids.contains(&task.id) {
            return Err(violation(format!(
                "task {} is not listed in instance {} task_ids",
                task.id, instance.id
            )));
        }
        let mut action_ids = HashSet::new();
        for act in &task.actions {
            if !action_ids.insert(act.id.as_str()) {
                return Err(violation(format!(
                    "task {} has duplicate action id {}",
                    task.id, act.id
                )));
            }
            if act.idempotency_key.trim().is_empty() {
                return Err(violation(format!(
                    "task {} action {} has empty idempotency key",
                    task.id, act.id
                )));
            }
        }
    }
    Ok(())
}
