//! KR1.7 POWER-01..04 offline state machines.
//!
//! This module owns the deterministic contracts for remote power actions, viewer lock/background
//! recovery, lock-screen authentication, and wake-path resolution. Production execution is
//! injected through [`PowerActionExecutor`] so tests never call the OS power/lock commands in
//! `aether_platform::privacy::execute_power_action`; [`SystemPowerExecutor`] is the only adapter
//! that reaches that gated platform path.

use std::collections::BTreeMap;

use aether_protocol::control::RemotePowerAction;
use aether_protocol::tunnel::{
    PowerActionDisposition, PowerActionImpact, PowerActionRequest, PowerActionResponse,
    PowerOutcome,
};

/// Whether an executor could observe the post-action state or only dispatched the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerObservation {
    /// The executor or an independent manager confirmed the host recovered.
    ConfirmedRecovered,
    /// The executor or an independent manager confirmed the action did not complete.
    ConfirmedInterrupted,
    /// The request was dispatched but recovery could not be confirmed.
    Unconfirmed,
}

/// Result returned by an injected power executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerExecutionReport {
    pub detail: String,
    pub observation: PowerObservation,
}

/// Injectable executor boundary. Tests provide a fake; production uses [`SystemPowerExecutor`].
pub trait PowerActionExecutor: Send + Sync {
    fn execute(&self, action: RemotePowerAction) -> Result<PowerExecutionReport, String>;
}

/// Production adapter that delegates to the existing permission-gated platform implementation.
///
/// The platform call only returns "command dispatched" on most platforms, so successful dispatch
/// is intentionally classified as [`PowerOutcome::NeedsVerification`] instead of optimistic
/// success. Callers must reconcile with a real response or reconnect state.
#[derive(Debug, Default)]
pub struct SystemPowerExecutor;

impl PowerActionExecutor for SystemPowerExecutor {
    fn execute(&self, action: RemotePowerAction) -> Result<PowerExecutionReport, String> {
        match aether_platform::privacy::execute_power_action(action) {
            Ok(detail) => Ok(PowerExecutionReport {
                detail,
                observation: PowerObservation::Unconfirmed,
            }),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Maps an executor result to the honest POWER-03 outcome classification.
pub fn classify_execution_result(result: &Result<PowerExecutionReport, String>) -> PowerOutcome {
    match result {
        Ok(report) => match report.observation {
            PowerObservation::ConfirmedRecovered => PowerOutcome::Recovered,
            PowerObservation::ConfirmedInterrupted => PowerOutcome::Interrupted,
            PowerObservation::Unconfirmed => PowerOutcome::NeedsVerification,
        },
        Err(_) => PowerOutcome::Interrupted,
    }
}

/// Structured audit record for one coordinator decision. It never contains credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerAuditEvent {
    pub operation_id: String,
    pub action: RemotePowerAction,
    pub allowed: bool,
    pub disposition: PowerActionDisposition,
    pub outcome: Option<PowerOutcome>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PowerOperationState {
    Pending {
        request: PowerActionRequest,
    },
    Canceled {
        action: RemotePowerAction,
        detail: String,
    },
    Rejected {
        action: RemotePowerAction,
        error: String,
    },
    Expired {
        action: RemotePowerAction,
    },
    Completed {
        action: RemotePowerAction,
        outcome: PowerOutcome,
        detail: String,
    },
}

/// POWER-03 request coordinator with stable `operation_id` idempotency, impact acknowledgement,
/// cancellation tombstones, expiry checks, and exactly-once executor invocation.
#[derive(Debug, Default)]
pub struct PowerActionCoordinator {
    operations: BTreeMap<String, PowerOperationState>,
    audit_events: Vec<PowerAuditEvent>,
}

impl PowerActionCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn audit_events(&self) -> &[PowerAuditEvent] {
        &self.audit_events
    }

    pub fn pending_count(&self) -> usize {
        self.operations
            .values()
            .filter(|state| matches!(state, PowerOperationState::Pending { .. }))
            .count()
    }

    fn record(
        &mut self,
        operation_id: &str,
        action: RemotePowerAction,
        allowed: bool,
        disposition: PowerActionDisposition,
        outcome: Option<PowerOutcome>,
        detail: impl Into<String>,
    ) {
        self.audit_events.push(PowerAuditEvent {
            operation_id: operation_id.to_string(),
            action,
            allowed,
            disposition,
            outcome,
            detail: detail.into(),
        });
    }

    /// Validates authorization, expiry, impact acknowledgement, and duplicate state before an
    /// action can become pending. Never invokes an executor.
    pub fn stage(
        &mut self,
        request: &PowerActionRequest,
        authorized: bool,
        now_unix_ms: u64,
    ) -> PowerActionResponse {
        if request.operation_id.trim().is_empty() {
            let error = "operationId 不能为空".to_string();
            self.record(
                "",
                request.action,
                false,
                PowerActionDisposition::Rejected,
                None,
                error.clone(),
            );
            return response(
                &request.operation_id,
                request.action,
                PowerActionDisposition::Rejected,
                None,
                false,
                false,
                None,
                Some(error),
            );
        }
        if !authorized {
            let error =
                "未授权：被控端未开启「允许远端电源操作」权限或 peer ACL 未授予 power_control"
                    .to_string();
            self.record(
                &request.operation_id,
                request.action,
                false,
                PowerActionDisposition::Rejected,
                None,
                error.clone(),
            );
            return response(
                &request.operation_id,
                request.action,
                PowerActionDisposition::Rejected,
                None,
                false,
                false,
                None,
                Some(error),
            );
        }
        if request.cancel {
            return self.cancel(request, authorized);
        }
        if request.expires_at_unix_ms != 0 && now_unix_ms >= request.expires_at_unix_ms {
            let error = "请求已过期，未执行任何动作".to_string();
            self.operations.insert(
                request.operation_id.clone(),
                PowerOperationState::Expired {
                    action: request.action,
                },
            );
            self.record(
                &request.operation_id,
                request.action,
                true,
                PowerActionDisposition::Expired,
                None,
                error.clone(),
            );
            return response(
                &request.operation_id,
                request.action,
                PowerActionDisposition::Expired,
                None,
                false,
                false,
                None,
                Some(error),
            );
        }
        if let Some(existing) = self.operations.get(&request.operation_id) {
            let resp = existing_response(existing, &request.operation_id, request.action);
            let allowed = matches!(
                resp.disposition,
                PowerActionDisposition::Pending
                    | PowerActionDisposition::Duplicate
                    | PowerActionDisposition::Canceled
            );
            let detail = resp
                .detail
                .clone()
                .or_else(|| resp.error.clone())
                .unwrap_or_default();
            self.record(
                &request.operation_id,
                request.action,
                allowed,
                resp.disposition,
                resp.outcome,
                detail,
            );
            return resp;
        }
        if !request.impact_acknowledged {
            let impact = PowerActionImpact::for_action(request.action);
            let error = format!("需要确认影响说明后才能执行：{}", impact.summary);
            self.operations.insert(
                request.operation_id.clone(),
                PowerOperationState::Rejected {
                    action: request.action,
                    error: error.clone(),
                },
            );
            self.record(
                &request.operation_id,
                request.action,
                false,
                PowerActionDisposition::Rejected,
                None,
                error.clone(),
            );
            return response(
                &request.operation_id,
                request.action,
                PowerActionDisposition::Rejected,
                None,
                false,
                false,
                None,
                Some(error),
            );
        }
        self.operations.insert(
            request.operation_id.clone(),
            PowerOperationState::Pending {
                request: request.clone(),
            },
        );
        response(
            &request.operation_id,
            request.action,
            PowerActionDisposition::Pending,
            None,
            false,
            false,
            Some("等待确认".to_string()),
            None,
        )
    }

    /// Executes a pending operation exactly once. Duplicate confirms return the stored result
    /// without invoking the executor again.
    pub fn confirm(
        &mut self,
        operation_id: &str,
        executor: &dyn PowerActionExecutor,
        now_unix_ms: u64,
    ) -> Option<PowerActionResponse> {
        let state = self.operations.get(operation_id)?.clone();
        match state {
            PowerOperationState::Pending { request } => {
                if request.expires_at_unix_ms != 0 && now_unix_ms >= request.expires_at_unix_ms {
                    let error = "请求已过期，未执行任何动作".to_string();
                    self.operations.insert(
                        operation_id.to_string(),
                        PowerOperationState::Expired {
                            action: request.action,
                        },
                    );
                    self.record(
                        operation_id,
                        request.action,
                        true,
                        PowerActionDisposition::Expired,
                        None,
                        error.clone(),
                    );
                    return Some(response(
                        operation_id,
                        request.action,
                        PowerActionDisposition::Expired,
                        None,
                        false,
                        false,
                        None,
                        Some(error),
                    ));
                }
                let result = executor.execute(request.action);
                let outcome = classify_execution_result(&result);
                let (detail, response_detail, response_error) = match &result {
                    Ok(report) => (report.detail.clone(), Some(report.detail.clone()), None),
                    Err(error) => {
                        let text = format!("执行器返回失败：{error}");
                        (text.clone(), None, Some(text))
                    }
                };
                self.operations.insert(
                    operation_id.to_string(),
                    PowerOperationState::Completed {
                        action: request.action,
                        outcome,
                        detail: detail.clone(),
                    },
                );
                self.record(
                    operation_id,
                    request.action,
                    true,
                    PowerActionDisposition::Executed,
                    Some(outcome),
                    detail,
                );
                Some(response(
                    operation_id,
                    request.action,
                    PowerActionDisposition::Executed,
                    Some(outcome),
                    true,
                    false,
                    response_detail,
                    response_error,
                ))
            }
            PowerOperationState::Completed {
                action,
                outcome,
                detail,
            } => {
                self.record(
                    operation_id,
                    action,
                    true,
                    PowerActionDisposition::Duplicate,
                    Some(outcome),
                    detail.clone(),
                );
                Some(response(
                    operation_id,
                    action,
                    PowerActionDisposition::Duplicate,
                    Some(outcome),
                    false,
                    true,
                    Some(detail),
                    None,
                ))
            }
            PowerOperationState::Canceled { action, detail } => {
                self.record(
                    operation_id,
                    action,
                    true,
                    PowerActionDisposition::Canceled,
                    None,
                    detail.clone(),
                );
                Some(response(
                    operation_id,
                    action,
                    PowerActionDisposition::Canceled,
                    None,
                    false,
                    true,
                    Some(detail),
                    None,
                ))
            }
            PowerOperationState::Rejected { action, error } => {
                self.record(
                    operation_id,
                    action,
                    false,
                    PowerActionDisposition::Rejected,
                    None,
                    error.clone(),
                );
                Some(response(
                    operation_id,
                    action,
                    PowerActionDisposition::Rejected,
                    None,
                    false,
                    true,
                    None,
                    Some(error),
                ))
            }
            PowerOperationState::Expired { action } => {
                let error = "请求已过期，未执行任何动作".to_string();
                self.record(
                    operation_id,
                    action,
                    true,
                    PowerActionDisposition::Expired,
                    None,
                    error.clone(),
                );
                Some(response(
                    operation_id,
                    action,
                    PowerActionDisposition::Expired,
                    None,
                    false,
                    true,
                    None,
                    Some(error),
                ))
            }
        }
    }

    /// Cancels a pending request or records a tombstone so a later confirm with the same
    /// `operation_id` cannot execute. Never invokes an executor.
    pub fn cancel(
        &mut self,
        request: &PowerActionRequest,
        authorized: bool,
    ) -> PowerActionResponse {
        if request.operation_id.trim().is_empty() {
            let error = "operationId 不能为空".to_string();
            self.record(
                "",
                request.action,
                false,
                PowerActionDisposition::Rejected,
                None,
                error.clone(),
            );
            return response(
                &request.operation_id,
                request.action,
                PowerActionDisposition::Rejected,
                None,
                false,
                false,
                None,
                Some(error),
            );
        }
        if !authorized {
            let error =
                "未授权：被控端未开启「允许远端电源操作」权限或 peer ACL 未授予 power_control"
                    .to_string();
            self.record(
                &request.operation_id,
                request.action,
                false,
                PowerActionDisposition::Rejected,
                None,
                error.clone(),
            );
            return response(
                &request.operation_id,
                request.action,
                PowerActionDisposition::Rejected,
                None,
                false,
                false,
                None,
                Some(error),
            );
        }
        if let Some(existing) = self.operations.get(&request.operation_id).cloned() {
            match existing {
                PowerOperationState::Pending {
                    request: pending, ..
                } => {
                    let detail = if pending.action == request.action {
                        "已取消，未执行任何动作".to_string()
                    } else {
                        "已取消该 operationId（原请求动作与取消动作不同，同样不执行）".to_string()
                    };
                    self.operations.insert(
                        request.operation_id.clone(),
                        PowerOperationState::Canceled {
                            action: pending.action,
                            detail: detail.clone(),
                        },
                    );
                    self.record(
                        &request.operation_id,
                        pending.action,
                        true,
                        PowerActionDisposition::Canceled,
                        None,
                        detail.clone(),
                    );
                    return response(
                        &request.operation_id,
                        pending.action,
                        PowerActionDisposition::Canceled,
                        None,
                        false,
                        false,
                        Some(detail),
                        None,
                    );
                }
                PowerOperationState::Completed {
                    action,
                    outcome,
                    detail,
                } => {
                    let error = format!("操作已执行，无法取消且不会回滚（outcome={outcome:?}）");
                    self.record(
                        &request.operation_id,
                        action,
                        true,
                        PowerActionDisposition::Conflict,
                        Some(outcome),
                        error.clone(),
                    );
                    return response(
                        &request.operation_id,
                        action,
                        PowerActionDisposition::Conflict,
                        Some(outcome),
                        false,
                        false,
                        Some(detail),
                        Some(error),
                    );
                }
                PowerOperationState::Canceled { action, detail } => {
                    self.record(
                        &request.operation_id,
                        action,
                        true,
                        PowerActionDisposition::Canceled,
                        None,
                        detail.clone(),
                    );
                    return response(
                        &request.operation_id,
                        action,
                        PowerActionDisposition::Canceled,
                        None,
                        false,
                        true,
                        Some(detail),
                        None,
                    );
                }
                PowerOperationState::Rejected { action, error } => {
                    self.record(
                        &request.operation_id,
                        action,
                        false,
                        PowerActionDisposition::Rejected,
                        None,
                        error.clone(),
                    );
                    return response(
                        &request.operation_id,
                        action,
                        PowerActionDisposition::Rejected,
                        None,
                        false,
                        true,
                        None,
                        Some(error),
                    );
                }
                PowerOperationState::Expired { action } => {
                    let error = "请求已过期，未执行任何动作".to_string();
                    self.record(
                        &request.operation_id,
                        action,
                        true,
                        PowerActionDisposition::Expired,
                        None,
                        error.clone(),
                    );
                    return response(
                        &request.operation_id,
                        action,
                        PowerActionDisposition::Expired,
                        None,
                        false,
                        true,
                        None,
                        Some(error),
                    );
                }
            }
        }
        let detail = "已取消，未执行任何动作（此前无待执行请求）".to_string();
        self.operations.insert(
            request.operation_id.clone(),
            PowerOperationState::Canceled {
                action: request.action,
                detail: detail.clone(),
            },
        );
        self.record(
            &request.operation_id,
            request.action,
            true,
            PowerActionDisposition::Canceled,
            None,
            detail.clone(),
        );
        response(
            &request.operation_id,
            request.action,
            PowerActionDisposition::Canceled,
            None,
            false,
            false,
            Some(detail),
            None,
        )
    }

    /// Full path: validate/cancel/expire/idempotency first, then execute a pending request once.
    pub fn submit(
        &mut self,
        request: &PowerActionRequest,
        authorized: bool,
        executor: &dyn PowerActionExecutor,
        now_unix_ms: u64,
    ) -> PowerActionResponse {
        if request.cancel {
            return self.cancel(request, authorized);
        }
        let staged = self.stage(request, authorized, now_unix_ms);
        if staged.disposition == PowerActionDisposition::Pending {
            if let Some(confirmed) = self.confirm(&request.operation_id, executor, now_unix_ms) {
                return confirmed;
            }
        }
        staged
    }
}

fn existing_response(
    state: &PowerOperationState,
    operation_id: &str,
    requested_action: RemotePowerAction,
) -> PowerActionResponse {
    match state {
        PowerOperationState::Pending { request, .. } if request.action == requested_action => {
            response(
                operation_id,
                requested_action,
                PowerActionDisposition::Pending,
                None,
                false,
                true,
                Some("operationId 正在等待确认".to_string()),
                None,
            )
        }
        PowerOperationState::Pending { .. } => conflict(
            operation_id,
            requested_action,
            "operationId 已存在且尚未确认，不能复用于不同动作",
        ),
        PowerOperationState::Completed {
            action,
            outcome,
            detail,
        } if *action == requested_action => response(
            operation_id,
            requested_action,
            PowerActionDisposition::Duplicate,
            Some(*outcome),
            false,
            true,
            Some(detail.clone()),
            None,
        ),
        PowerOperationState::Completed { .. } => {
            conflict(operation_id, requested_action, "operationId 已用于不同动作")
        }
        PowerOperationState::Canceled { action, detail } if *action == requested_action => {
            response(
                operation_id,
                requested_action,
                PowerActionDisposition::Canceled,
                None,
                false,
                true,
                Some(detail.clone()),
                None,
            )
        }
        PowerOperationState::Canceled { .. } => conflict(
            operation_id,
            requested_action,
            "operationId 已被取消并绑定到不同动作",
        ),
        PowerOperationState::Rejected { action, error } if *action == requested_action => response(
            operation_id,
            requested_action,
            PowerActionDisposition::Rejected,
            None,
            false,
            true,
            None,
            Some(error.clone()),
        ),
        PowerOperationState::Rejected { .. } => conflict(
            operation_id,
            requested_action,
            "operationId 已被拒绝并绑定到不同动作",
        ),
        PowerOperationState::Expired { action } if *action == requested_action => response(
            operation_id,
            requested_action,
            PowerActionDisposition::Expired,
            None,
            false,
            true,
            None,
            Some("请求已过期，未执行任何动作".to_string()),
        ),
        PowerOperationState::Expired { .. } => conflict(
            operation_id,
            requested_action,
            "operationId 已过期并绑定到不同动作",
        ),
    }
}

fn conflict(operation_id: &str, action: RemotePowerAction, error: &str) -> PowerActionResponse {
    response(
        operation_id,
        action,
        PowerActionDisposition::Conflict,
        None,
        false,
        false,
        None,
        Some(error.to_string()),
    )
}

// reason: response mirrors the wire fields one-to-one; grouping flags would obscure call sites.
#[allow(clippy::too_many_arguments)]
fn response(
    operation_id: &str,
    action: RemotePowerAction,
    disposition: PowerActionDisposition,
    outcome: Option<PowerOutcome>,
    executed: bool,
    duplicate: bool,
    detail: Option<String>,
    error: Option<String>,
) -> PowerActionResponse {
    let ok = error.is_none()
        && matches!(
            disposition,
            PowerActionDisposition::Pending
                | PowerActionDisposition::Executed
                | PowerActionDisposition::Duplicate
                | PowerActionDisposition::Canceled
        );
    PowerActionResponse {
        ok,
        operation_id: operation_id.to_string(),
        action,
        impact: PowerActionImpact::for_action(action),
        disposition,
        outcome,
        executed,
        duplicate,
        detail,
        error,
    }
}

// ---------------------------------------------------------------------------
// POWER-01: viewer lock/background/resume, remote work reconciliation, freshness
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerPresence {
    Active,
    Locked,
    Backgrounded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresenceTransition {
    pub presence: ViewerPresence,
    pub remote_work_continues: bool,
    pub local_input_suspended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    InFlightTask,
    UnhandledItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteWorkState {
    Unknown,
    InProgress,
    Completed,
    Failed,
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedRemoteWork {
    pub work_id: String,
    pub kind: WorkKind,
    pub submitted: bool,
    pub state: RemoteWorkState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitDecision {
    SubmitOnce {
        work_id: String,
    },
    DeferredUntilResume {
        work_id: String,
    },
    BlockedDuplicate {
        work_id: String,
        state: RemoteWorkState,
    },
    BlockedWaitForQuery {
        work_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePlan {
    pub epoch: u64,
    pub queries: Vec<String>,
    pub deferred: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryResolution {
    DoNotResubmit { state: RemoteWorkState },
    EligibleForResubmit { work_id: String },
    SubmitDeferred { work_id: String },
    WaitForQuery { work_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleReason {
    EpochMismatch,
    SequenceReplay,
    PreResumeCapture,
    TimestampExpired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameDecision {
    AcceptFresh,
    DropStale(StaleReason),
}

/// Viewer-side POWER-01 state machine.
///
/// Locking or backgrounding never stops remote work. On resume it bumps the epoch, returns the
/// list of in-flight/unhandled items to query first, and only allows resubmission after a query
/// reports `Failed`/`NotFound`. Old frames and state snapshots are rejected by epoch, sequence,
/// resume timestamp, or age.
#[derive(Debug)]
pub struct ViewerPowerStateMachine {
    presence: ViewerPresence,
    epoch: u64,
    resumed_at_unix_ms: u64,
    last_accepted_frame_sequence: u64,
    last_accepted_state_sequence: u64,
    max_frame_age_ms: u64,
    work: BTreeMap<String, TrackedRemoteWork>,
    deferred: Vec<String>,
    stale_frames_dropped: u64,
    stale_states_dropped: u64,
    duplicate_submissions_blocked: u64,
}

impl ViewerPowerStateMachine {
    pub fn new(max_frame_age_ms: u64) -> Self {
        Self {
            presence: ViewerPresence::Active,
            epoch: 1,
            resumed_at_unix_ms: 0,
            last_accepted_frame_sequence: 0,
            last_accepted_state_sequence: 0,
            max_frame_age_ms,
            work: BTreeMap::new(),
            deferred: Vec::new(),
            stale_frames_dropped: 0,
            stale_states_dropped: 0,
            duplicate_submissions_blocked: 0,
        }
    }

    pub fn presence(&self) -> ViewerPresence {
        self.presence
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn stale_frames_dropped(&self) -> u64 {
        self.stale_frames_dropped
    }

    pub fn stale_states_dropped(&self) -> u64 {
        self.stale_states_dropped
    }

    pub fn duplicate_submissions_blocked(&self) -> u64 {
        self.duplicate_submissions_blocked
    }

    pub fn tracked_work(&self) -> &BTreeMap<String, TrackedRemoteWork> {
        &self.work
    }

    fn suspend(&mut self, presence: ViewerPresence) -> PresenceTransition {
        self.presence = presence;
        PresenceTransition {
            presence,
            remote_work_continues: true,
            local_input_suspended: true,
        }
    }

    pub fn lock(&mut self) -> PresenceTransition {
        self.suspend(ViewerPresence::Locked)
    }

    pub fn background(&mut self) -> PresenceTransition {
        self.suspend(ViewerPresence::Backgrounded)
    }

    /// Registers remote work without submitting it. Useful for tasks that were already running
    /// before the viewer locked or backgrounded.
    pub fn track_work(&mut self, work_id: &str, kind: WorkKind, submitted: bool) {
        self.work
            .entry(work_id.to_string())
            .or_insert_with(|| TrackedRemoteWork {
                work_id: work_id.to_string(),
                kind,
                submitted,
                state: RemoteWorkState::Unknown,
            });
    }

    /// Decides whether work may be submitted now. While locked/backgrounded, submissions are
    /// deferred; after resume, in-flight work must be queried before any resubmission.
    pub fn submit_work(&mut self, work_id: &str, kind: WorkKind) -> SubmitDecision {
        if self.presence != ViewerPresence::Active {
            let entry = self
                .work
                .entry(work_id.to_string())
                .or_insert_with(|| TrackedRemoteWork {
                    work_id: work_id.to_string(),
                    kind,
                    submitted: false,
                    state: RemoteWorkState::Unknown,
                });
            entry.kind = kind;
            if !self.deferred.iter().any(|id| id == work_id) {
                self.deferred.push(work_id.to_string());
            }
            return SubmitDecision::DeferredUntilResume {
                work_id: work_id.to_string(),
            };
        }
        if let Some(existing) = self.work.get_mut(work_id) {
            match existing.state {
                RemoteWorkState::Completed | RemoteWorkState::InProgress => {
                    self.duplicate_submissions_blocked += 1;
                    return SubmitDecision::BlockedDuplicate {
                        work_id: work_id.to_string(),
                        state: existing.state,
                    };
                }
                RemoteWorkState::Unknown if existing.submitted => {
                    self.duplicate_submissions_blocked += 1;
                    return SubmitDecision::BlockedWaitForQuery {
                        work_id: work_id.to_string(),
                    };
                }
                RemoteWorkState::Failed | RemoteWorkState::NotFound => {
                    existing.submitted = true;
                    existing.state = RemoteWorkState::Unknown;
                    self.deferred.retain(|id| id != work_id);
                    return SubmitDecision::SubmitOnce {
                        work_id: work_id.to_string(),
                    };
                }
                RemoteWorkState::Unknown => {
                    existing.kind = kind;
                    existing.submitted = true;
                    self.deferred.retain(|id| id != work_id);
                    return SubmitDecision::SubmitOnce {
                        work_id: work_id.to_string(),
                    };
                }
            }
        }
        self.work.insert(
            work_id.to_string(),
            TrackedRemoteWork {
                work_id: work_id.to_string(),
                kind,
                submitted: true,
                state: RemoteWorkState::Unknown,
            },
        );
        self.deferred.retain(|id| id != work_id);
        SubmitDecision::SubmitOnce {
            work_id: work_id.to_string(),
        }
    }

    /// Resumes the viewer: bumps the epoch and asks the caller to query all unfinished tracked
    /// work before considering any deferred/resubmitted submissions.
    pub fn resume(&mut self, now_unix_ms: u64) -> ResumePlan {
        self.presence = ViewerPresence::Active;
        self.epoch = self.epoch.saturating_add(1);
        self.resumed_at_unix_ms = now_unix_ms;
        self.last_accepted_frame_sequence = 0;
        self.last_accepted_state_sequence = 0;
        let queries = self
            .work
            .values()
            .filter(|work| work.state != RemoteWorkState::Completed)
            .map(|work| work.work_id.clone())
            .collect();
        ResumePlan {
            epoch: self.epoch,
            queries,
            deferred: self.deferred.clone(),
        }
    }

    /// Applies a real remote query result for tracked work and decides whether resubmission is
    /// allowed. Unknown results keep waiting; completed/in-progress results forbid resubmission.
    pub fn apply_remote_query(&mut self, work_id: &str, state: RemoteWorkState) -> QueryResolution {
        let Some(existing) = self.work.get_mut(work_id) else {
            return QueryResolution::DoNotResubmit { state };
        };
        existing.state = state;
        let submitted = existing.submitted;
        match state {
            RemoteWorkState::Completed | RemoteWorkState::InProgress => {
                self.deferred.retain(|id| id != work_id);
                QueryResolution::DoNotResubmit { state }
            }
            RemoteWorkState::Unknown => QueryResolution::WaitForQuery {
                work_id: work_id.to_string(),
            },
            RemoteWorkState::Failed | RemoteWorkState::NotFound => {
                if submitted {
                    QueryResolution::EligibleForResubmit {
                        work_id: work_id.to_string(),
                    }
                } else if self.deferred.iter().any(|id| id == work_id) {
                    QueryResolution::SubmitDeferred {
                        work_id: work_id.to_string(),
                    }
                } else {
                    QueryResolution::EligibleForResubmit {
                        work_id: work_id.to_string(),
                    }
                }
            }
        }
    }

    /// Returns at most one resubmission per work item after a query confirmed it is failed or
    /// missing. Calling again returns nothing until a new query makes it eligible.
    pub fn drain_ready_submissions(&mut self) -> Vec<String> {
        let mut ready = Vec::new();
        let ids: Vec<String> = self.work.keys().cloned().collect();
        for work_id in ids {
            let Some(work) = self.work.get_mut(&work_id) else {
                continue;
            };
            let deferred = self.deferred.iter().any(|id| id == &work_id);
            if matches!(
                work.state,
                RemoteWorkState::Completed | RemoteWorkState::InProgress
            ) {
                self.deferred.retain(|id| id != &work_id);
                continue;
            }
            if work.state == RemoteWorkState::Unknown {
                continue;
            }
            if (work.state == RemoteWorkState::Failed || work.state == RemoteWorkState::NotFound)
                && (work.submitted || deferred || work.kind == WorkKind::UnhandledItem)
            {
                work.submitted = true;
                work.state = RemoteWorkState::Unknown;
                self.deferred.retain(|id| id != &work_id);
                ready.push(work_id);
            }
        }
        ready
    }

    fn check_freshness(
        &self,
        last_sequence: u64,
        epoch: u64,
        sequence: u64,
        captured_at_unix_ms: u64,
        now_unix_ms: u64,
    ) -> Result<(), StaleReason> {
        if epoch != self.epoch {
            return Err(StaleReason::EpochMismatch);
        }
        if sequence == 0 || sequence <= last_sequence {
            return Err(StaleReason::SequenceReplay);
        }
        if captured_at_unix_ms < self.resumed_at_unix_ms {
            return Err(StaleReason::PreResumeCapture);
        }
        if now_unix_ms.saturating_sub(captured_at_unix_ms) > self.max_frame_age_ms {
            return Err(StaleReason::TimestampExpired);
        }
        Ok(())
    }

    /// Accepts a live frame only when epoch, sequence, resume boundary, and age are all fresh.
    pub fn admit_frame(
        &mut self,
        epoch: u64,
        sequence: u64,
        captured_at_unix_ms: u64,
        now_unix_ms: u64,
    ) -> FrameDecision {
        match self.check_freshness(
            self.last_accepted_frame_sequence,
            epoch,
            sequence,
            captured_at_unix_ms,
            now_unix_ms,
        ) {
            Ok(()) => {
                self.last_accepted_frame_sequence = sequence;
                FrameDecision::AcceptFresh
            }
            Err(reason) => {
                self.stale_frames_dropped += 1;
                FrameDecision::DropStale(reason)
            }
        }
    }

    /// Accepts a remote state snapshot only when epoch, sequence, resume boundary, and age are
    /// all fresh. Old state is never presented as current state.
    pub fn admit_state_snapshot(
        &mut self,
        epoch: u64,
        sequence: u64,
        captured_at_unix_ms: u64,
        now_unix_ms: u64,
    ) -> FrameDecision {
        match self.check_freshness(
            self.last_accepted_state_sequence,
            epoch,
            sequence,
            captured_at_unix_ms,
            now_unix_ms,
        ) {
            Ok(()) => {
                self.last_accepted_state_sequence = sequence;
                FrameDecision::AcceptFresh
            }
            Err(reason) => {
                self.stale_states_dropped += 1;
                FrameDecision::DropStale(reason)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// POWER-02: lock-screen authentication contract
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LockKind {
    #[default]
    NormalSessionLock,
    PreBootDiskAuth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockAuthOutcome {
    Locked,
    AuthFailed,
    Unlocked,
    AlreadyUnlocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockAuthAuditEvent {
    pub kind: LockKind,
    pub authenticated: bool,
    pub outcome: LockAuthOutcome,
    pub failed_attempts: u32,
    pub detail: String,
}

/// Credential verification boundary. The verifier receives the credential transiently; the
/// state machine never stores it and never writes it to audit events.
pub trait LockCredentialVerifier: Send + Sync {
    fn verify(&self, kind: LockKind, credential: &str) -> bool;
}

/// POWER-02 lock-screen authentication state machine.
///
/// Normal session lock and pre-boot disk authentication are distinct kinds. Failed attempts keep
/// the machine locked; successful auth unlocks and resets the attempt counter. The machine has no
/// credential field and always reports [`Self::stores_password`] as `false`.
#[derive(Debug, Default)]
pub struct LockScreenAuthMachine {
    kind: LockKind,
    locked: bool,
    failed_attempts: u32,
    audit: Vec<LockAuthAuditEvent>,
}

impl LockScreenAuthMachine {
    pub const STORES_PASSWORD: bool = false;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn stores_password(&self) -> bool {
        Self::STORES_PASSWORD
    }

    pub fn kind(&self) -> LockKind {
        self.kind
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn failed_attempts(&self) -> u32 {
        self.failed_attempts
    }

    pub fn audit_events(&self) -> &[LockAuthAuditEvent] {
        &self.audit
    }

    fn push_audit(&mut self, authenticated: bool, outcome: LockAuthOutcome, detail: &str) {
        self.audit.push(LockAuthAuditEvent {
            kind: self.kind,
            authenticated,
            outcome,
            failed_attempts: self.failed_attempts,
            detail: detail.to_string(),
        });
    }

    pub fn lock(&mut self, kind: LockKind) -> LockAuthOutcome {
        self.kind = kind;
        self.locked = true;
        self.failed_attempts = 0;
        self.push_audit(false, LockAuthOutcome::Locked, "屏幕已锁定，等待本机认证");
        LockAuthOutcome::Locked
    }

    pub fn attempt_unlock(
        &mut self,
        credential: &str,
        verifier: &dyn LockCredentialVerifier,
    ) -> LockAuthOutcome {
        if !self.locked {
            self.push_audit(
                false,
                LockAuthOutcome::AlreadyUnlocked,
                "当前未锁定，无需认证",
            );
            return LockAuthOutcome::AlreadyUnlocked;
        }
        if verifier.verify(self.kind, credential) {
            self.locked = false;
            self.failed_attempts = 0;
            self.push_audit(true, LockAuthOutcome::Unlocked, "认证成功，已解锁");
            LockAuthOutcome::Unlocked
        } else {
            self.failed_attempts = self.failed_attempts.saturating_add(1);
            self.push_audit(
                false,
                LockAuthOutcome::AuthFailed,
                "认证失败，保持锁定；不记录或保存凭据",
            );
            LockAuthOutcome::AuthFailed
        }
    }
}

// ---------------------------------------------------------------------------
// POWER-04: sleep/hibernate/shutdown distinction and wake-path honesty
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    Awake,
    SleepSuspend,
    Hibernate,
    Shutdown,
    Rebooting,
}

impl PowerMode {
    pub const fn from_remote_action(action: RemotePowerAction) -> Self {
        match action {
            RemotePowerAction::LockScreen => Self::Awake,
            RemotePowerAction::Sleep => Self::SleepSuspend,
            RemotePowerAction::Restart => Self::Rebooting,
            RemotePowerAction::Shutdown => Self::Shutdown,
        }
    }

    pub const fn remote_action(self) -> Option<RemotePowerAction> {
        match self {
            Self::Awake => None,
            Self::SleepSuspend | Self::Hibernate => Some(RemotePowerAction::Sleep),
            Self::Shutdown => Some(RemotePowerAction::Shutdown),
            Self::Rebooting => Some(RemotePowerAction::Restart),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakePathKind {
    AlwaysOnlineProxy,
    CloudManagement,
    WakeOnLan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakePathResolution {
    NotNeeded,
    Available { kind: WakePathKind, detail: String },
    Unavailable { reason: String },
}

/// Resolves an available wake path for the requested power mode. Shutdown is never treated as
/// equivalent to sleep/hibernate; WOL alone is rejected for shutdown. Missing paths return an
/// explicit `Unavailable` reason before any action is attempted.
pub fn resolve_wake_path(mode: PowerMode, available_paths: &[WakePathKind]) -> WakePathResolution {
    if matches!(mode, PowerMode::Awake | PowerMode::Rebooting) {
        return WakePathResolution::NotNeeded;
    }
    for preferred in [
        WakePathKind::AlwaysOnlineProxy,
        WakePathKind::CloudManagement,
    ] {
        if available_paths.contains(&preferred) {
            let label = match preferred {
                WakePathKind::AlwaysOnlineProxy => "常在线节点代发",
                WakePathKind::CloudManagement => "云管理接口",
                WakePathKind::WakeOnLan => "WOL",
            };
            return WakePathResolution::Available {
                kind: preferred,
                detail: format!("使用{label}处理 {mode:?} 的唤醒/开机，等待对端实际响应"),
            };
        }
    }
    if available_paths.contains(&WakePathKind::WakeOnLan) {
        if mode == PowerMode::Shutdown {
            return WakePathResolution::Unavailable {
                reason: "关机后仅靠 WOL 无法保证上电：需要常在线节点代发、云管理接口或物理开机，不能静默失败或假装成功".to_string(),
            };
        }
        return WakePathResolution::Available {
            kind: WakePathKind::WakeOnLan,
            detail: format!("使用 WOL 唤醒 {mode:?}，等待对端实际响应"),
        };
    }
    WakePathResolution::Unavailable {
        reason: format!(
            "无可用唤醒/代发路径（模式 {mode:?}）：需要常在线节点、云管理接口或 WOL 硬件支持；不会静默失败或假装成功"
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeResponse {
    Confirmed { detail: String },
    Rejected { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeAttemptStatus {
    NotNeeded,
    Unavailable { reason: String },
    AwaitingResponse { kind: WakePathKind },
    Confirmed { kind: WakePathKind, detail: String },
    Failed { kind: WakePathKind, reason: String },
    NeedsVerification { kind: WakePathKind, detail: String },
    UnknownRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveWake {
    request_id: String,
    kind: WakePathKind,
}

/// Tracks one in-flight wake attempt. Starting an attempt never returns success; success requires
/// an explicit confirmed response. Timeout leaves the attempt as `NeedsVerification`.
#[derive(Debug, Default)]
pub struct WakeStateMachine {
    active: Option<ActiveWake>,
}

impl WakeStateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_awaiting_response(&self) -> bool {
        self.active.is_some()
    }

    pub fn start(
        &mut self,
        request_id: &str,
        mode: PowerMode,
        available_paths: &[WakePathKind],
    ) -> WakeAttemptStatus {
        match resolve_wake_path(mode, available_paths) {
            WakePathResolution::NotNeeded => WakeAttemptStatus::NotNeeded,
            WakePathResolution::Unavailable { reason } => WakeAttemptStatus::Unavailable { reason },
            WakePathResolution::Available { kind, .. } => {
                self.active = Some(ActiveWake {
                    request_id: request_id.to_string(),
                    kind,
                });
                WakeAttemptStatus::AwaitingResponse { kind }
            }
        }
    }

    pub fn complete(&mut self, request_id: &str, response: WakeResponse) -> WakeAttemptStatus {
        let Some(active) = self.active.take() else {
            return WakeAttemptStatus::UnknownRequest;
        };
        if active.request_id != request_id {
            self.active = Some(active);
            return WakeAttemptStatus::UnknownRequest;
        }
        match response {
            WakeResponse::Confirmed { detail } => WakeAttemptStatus::Confirmed {
                kind: active.kind,
                detail,
            },
            WakeResponse::Rejected { reason } => WakeAttemptStatus::Failed {
                kind: active.kind,
                reason,
            },
        }
    }

    pub fn timeout(&mut self, request_id: &str) -> WakeAttemptStatus {
        let Some(active) = self.active.take() else {
            return WakeAttemptStatus::UnknownRequest;
        };
        if active.request_id != request_id {
            self.active = Some(active);
            return WakeAttemptStatus::UnknownRequest;
        }
        WakeAttemptStatus::NeedsVerification {
            kind: active.kind,
            detail: "等待实际响应超时：未确认恢复，保持 needs-verification，不当作成功".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    #[derive(Clone)]
    struct FakeExecutor {
        calls: Arc<AtomicUsize>,
        report: Result<PowerExecutionReport, String>,
    }

    impl FakeExecutor {
        fn new(report: Result<PowerExecutionReport, String>) -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                report,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl PowerActionExecutor for FakeExecutor {
        fn execute(&self, _action: RemotePowerAction) -> Result<PowerExecutionReport, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.report.clone()
        }
    }

    fn request(operation_id: &str, action: RemotePowerAction) -> PowerActionRequest {
        PowerActionRequest {
            operation_id: operation_id.to_string(),
            action,
            impact_acknowledged: true,
            cancel: false,
            expires_at_unix_ms: 0,
        }
    }

    #[test]
    fn power_action_executes_once_and_duplicate_operation_id_is_idempotent() {
        let executor = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "dispatched".into(),
            observation: PowerObservation::Unconfirmed,
        }));
        let mut coordinator = PowerActionCoordinator::new();
        let req = request("op-1", RemotePowerAction::LockScreen);

        let first = coordinator.submit(&req, true, &executor, 1_000);
        assert!(first.ok);
        assert_eq!(first.disposition, PowerActionDisposition::Executed);
        assert_eq!(first.outcome, Some(PowerOutcome::NeedsVerification));
        assert!(first.executed);
        assert!(!first.duplicate);
        assert_eq!(executor.calls(), 1);

        let second = coordinator.submit(&req, true, &executor, 1_001);
        assert!(second.ok);
        assert_eq!(second.disposition, PowerActionDisposition::Duplicate);
        assert_eq!(second.outcome, Some(PowerOutcome::NeedsVerification));
        assert!(!second.executed);
        assert!(second.duplicate);
        assert_eq!(
            executor.calls(),
            1,
            "duplicate operationId must not execute again"
        );
        assert_eq!(coordinator.pending_count(), 0);
    }

    #[test]
    fn power_action_unauthorized_is_rejected_without_execution_and_audited() {
        let executor = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "should not run".into(),
            observation: PowerObservation::ConfirmedRecovered,
        }));
        let mut coordinator = PowerActionCoordinator::new();
        let req = request("op-denied", RemotePowerAction::Shutdown);

        let resp = coordinator.submit(&req, false, &executor, 1_000);
        assert!(!resp.ok);
        assert_eq!(resp.disposition, PowerActionDisposition::Rejected);
        assert!(!resp.executed);
        assert!(resp.error.as_deref().unwrap_or_default().contains("未授权"));
        assert_eq!(executor.calls(), 0, "unauthorized request must not execute");

        let audit = coordinator.audit_events();
        assert_eq!(audit.len(), 1);
        assert!(!audit[0].allowed);
        assert_eq!(audit[0].disposition, PowerActionDisposition::Rejected);
    }

    #[test]
    fn power_action_cancel_tombstone_prevents_later_execution() {
        let executor = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "must not run".into(),
            observation: PowerObservation::ConfirmedRecovered,
        }));
        let mut coordinator = PowerActionCoordinator::new();
        let mut cancel = request("op-cancel", RemotePowerAction::Restart);
        cancel.cancel = true;

        let canceled = coordinator.submit(&cancel, true, &executor, 1_000);
        assert!(canceled.ok);
        assert_eq!(canceled.disposition, PowerActionDisposition::Canceled);
        assert!(!canceled.executed);
        assert_eq!(executor.calls(), 0);

        let later = coordinator.submit(
            &request("op-cancel", RemotePowerAction::Restart),
            true,
            &executor,
            1_001,
        );
        assert!(!later.executed);
        assert_eq!(later.disposition, PowerActionDisposition::Canceled);
        assert_eq!(executor.calls(), 0, "canceled operation must stay canceled");
    }

    #[test]
    fn power_action_expired_and_unacknowledged_requests_do_not_execute() {
        let executor = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "must not run".into(),
            observation: PowerObservation::ConfirmedRecovered,
        }));
        let mut coordinator = PowerActionCoordinator::new();

        let mut expired = request("op-expired", RemotePowerAction::Sleep);
        expired.expires_at_unix_ms = 1_000;
        let resp = coordinator.submit(&expired, true, &executor, 1_000);
        assert!(!resp.ok);
        assert_eq!(resp.disposition, PowerActionDisposition::Expired);
        assert_eq!(executor.calls(), 0);

        let mut unacknowledged = request("op-unack", RemotePowerAction::Shutdown);
        unacknowledged.impact_acknowledged = false;
        let resp = coordinator.submit(&unacknowledged, true, &executor, 1_000);
        assert!(!resp.ok);
        assert_eq!(resp.disposition, PowerActionDisposition::Rejected);
        assert!(resp
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("影响说明"));
        assert_eq!(executor.calls(), 0);
    }

    #[test]
    fn power_action_executor_failure_and_confirmed_outcomes_are_classified_honestly() {
        let failing = FakeExecutor::new(Err("simulated executor failure".into()));
        let mut coordinator = PowerActionCoordinator::new();
        let resp = coordinator.submit(
            &request("op-fail", RemotePowerAction::Restart),
            true,
            &failing,
            1_000,
        );
        assert!(!resp.ok);
        assert_eq!(resp.disposition, PowerActionDisposition::Executed);
        assert_eq!(resp.outcome, Some(PowerOutcome::Interrupted));
        assert!(resp.executed);
        assert_eq!(failing.calls(), 1);

        let recovered = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "peer confirmed online after reboot".into(),
            observation: PowerObservation::ConfirmedRecovered,
        }));
        let resp = coordinator.submit(
            &request("op-recovered", RemotePowerAction::Restart),
            true,
            &recovered,
            2_000,
        );
        assert_eq!(resp.outcome, Some(PowerOutcome::Recovered));

        let interrupted = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "peer reported action canceled by local user".into(),
            observation: PowerObservation::ConfirmedInterrupted,
        }));
        let resp = coordinator.submit(
            &request("op-interrupted", RemotePowerAction::Shutdown),
            true,
            &interrupted,
            3_000,
        );
        assert_eq!(resp.outcome, Some(PowerOutcome::Interrupted));
    }

    #[test]
    fn power_action_conflict_when_operation_id_reused_for_different_action() {
        let executor = FakeExecutor::new(Ok(PowerExecutionReport {
            detail: "dispatched".into(),
            observation: PowerObservation::Unconfirmed,
        }));
        let mut coordinator = PowerActionCoordinator::new();
        let first = coordinator.submit(
            &request("op-conflict", RemotePowerAction::LockScreen),
            true,
            &executor,
            1_000,
        );
        assert_eq!(first.disposition, PowerActionDisposition::Executed);
        let second = coordinator.submit(
            &request("op-conflict", RemotePowerAction::Shutdown),
            true,
            &executor,
            1_001,
        );
        assert!(!second.ok);
        assert_eq!(second.disposition, PowerActionDisposition::Conflict);
        assert_eq!(executor.calls(), 1);
    }

    #[test]
    fn power_01_lock_and_background_keep_remote_work_and_resume_queries_first() {
        let mut viewer = ViewerPowerStateMachine::new(2_000);
        viewer.track_work("task-inflight", WorkKind::InFlightTask, true);
        let locked = viewer.lock();
        assert_eq!(locked.presence, ViewerPresence::Locked);
        assert!(locked.remote_work_continues);
        assert!(locked.local_input_suspended);
        assert_eq!(
            viewer.tracked_work()["task-inflight"].state,
            RemoteWorkState::Unknown
        );

        let deferred = viewer.submit_work("task-while-locked", WorkKind::UnhandledItem);
        assert_eq!(
            deferred,
            SubmitDecision::DeferredUntilResume {
                work_id: "task-while-locked".to_string()
            }
        );

        let plan = viewer.resume(10_000);
        assert_eq!(plan.epoch, 2);
        assert!(plan.queries.contains(&"task-inflight".to_string()));
        assert!(plan.queries.contains(&"task-while-locked".to_string()));
        assert_eq!(plan.deferred, vec!["task-while-locked".to_string()]);

        let resolution = viewer.apply_remote_query("task-inflight", RemoteWorkState::InProgress);
        assert_eq!(
            resolution,
            QueryResolution::DoNotResubmit {
                state: RemoteWorkState::InProgress
            }
        );
        let resolution = viewer.apply_remote_query("task-while-locked", RemoteWorkState::NotFound);
        assert_eq!(
            resolution,
            QueryResolution::SubmitDeferred {
                work_id: "task-while-locked".to_string()
            }
        );

        let ready = viewer.drain_ready_submissions();
        assert_eq!(ready, vec!["task-while-locked".to_string()]);
        assert!(viewer.drain_ready_submissions().is_empty());

        let duplicate = viewer.submit_work("task-inflight", WorkKind::InFlightTask);
        assert_eq!(
            duplicate,
            SubmitDecision::BlockedDuplicate {
                work_id: "task-inflight".to_string(),
                state: RemoteWorkState::InProgress
            }
        );
        assert_eq!(viewer.duplicate_submissions_blocked(), 1);
    }

    #[test]
    fn power_01_background_resume_and_stale_frames_are_rejected() {
        let mut viewer = ViewerPowerStateMachine::new(1_000);
        let backgrounded = viewer.background();
        assert_eq!(backgrounded.presence, ViewerPresence::Backgrounded);
        assert!(backgrounded.remote_work_continues);

        let plan = viewer.resume(10_000);
        assert_eq!(plan.epoch, 2);

        assert_eq!(
            viewer.admit_frame(1, 1, 10_000, 10_100),
            FrameDecision::DropStale(StaleReason::EpochMismatch)
        );
        assert_eq!(
            viewer.admit_frame(2, 1, 9_999, 10_100),
            FrameDecision::DropStale(StaleReason::PreResumeCapture)
        );
        assert_eq!(
            viewer.admit_frame(2, 1, 10_000, 12_500),
            FrameDecision::DropStale(StaleReason::TimestampExpired)
        );
        assert_eq!(
            viewer.admit_frame(2, 2, 10_000, 10_500),
            FrameDecision::AcceptFresh
        );
        assert_eq!(
            viewer.admit_frame(2, 2, 10_000, 10_600),
            FrameDecision::DropStale(StaleReason::SequenceReplay)
        );
        assert_eq!(
            viewer.admit_frame(2, 3, 10_100, 10_600),
            FrameDecision::AcceptFresh
        );

        assert_eq!(
            viewer.admit_state_snapshot(1, 1, 10_000, 10_100),
            FrameDecision::DropStale(StaleReason::EpochMismatch)
        );
        assert_eq!(
            viewer.admit_state_snapshot(2, 1, 10_000, 10_100),
            FrameDecision::AcceptFresh
        );
        assert_eq!(viewer.stale_frames_dropped(), 4);
        assert_eq!(viewer.stale_states_dropped(), 1);
    }

    #[test]
    fn power_01_failed_or_missing_work_is_resubmitted_at_most_once_after_query() {
        let mut viewer = ViewerPowerStateMachine::new(2_000);
        let decision = viewer.submit_work("task-a", WorkKind::InFlightTask);
        assert_eq!(
            decision,
            SubmitDecision::SubmitOnce {
                work_id: "task-a".to_string()
            }
        );
        let blocked = viewer.submit_work("task-a", WorkKind::InFlightTask);
        assert_eq!(
            blocked,
            SubmitDecision::BlockedWaitForQuery {
                work_id: "task-a".to_string()
            }
        );

        let plan = viewer.resume(5_000);
        assert!(plan.queries.contains(&"task-a".to_string()));
        assert_eq!(
            viewer.apply_remote_query("task-a", RemoteWorkState::Unknown),
            QueryResolution::WaitForQuery {
                work_id: "task-a".to_string()
            }
        );
        assert!(viewer.drain_ready_submissions().is_empty());

        assert_eq!(
            viewer.apply_remote_query("task-a", RemoteWorkState::Failed),
            QueryResolution::EligibleForResubmit {
                work_id: "task-a".to_string()
            }
        );
        assert_eq!(viewer.drain_ready_submissions(), vec!["task-a".to_string()]);
        assert!(viewer.drain_ready_submissions().is_empty());

        assert_eq!(
            viewer.apply_remote_query("task-a", RemoteWorkState::Completed),
            QueryResolution::DoNotResubmit {
                state: RemoteWorkState::Completed
            }
        );
        assert!(viewer.drain_ready_submissions().is_empty());
    }

    #[derive(Clone)]
    struct FakeVerifier {
        expected_kind: LockKind,
        expected_credential: &'static str,
        calls: Arc<AtomicUsize>,
    }

    impl LockCredentialVerifier for FakeVerifier {
        fn verify(&self, kind: LockKind, credential: &str) -> bool {
            self.calls.fetch_add(1, Ordering::SeqCst);
            kind == self.expected_kind && credential == self.expected_credential
        }
    }

    #[test]
    fn power_02_failed_auth_stays_locked_and_never_persists_or_audits_credential() {
        let secret = "test-only-credential-marker";
        let verifier = FakeVerifier {
            expected_kind: LockKind::NormalSessionLock,
            expected_credential: secret,
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let mut machine = LockScreenAuthMachine::new();
        assert!(!machine.is_locked());
        assert!(!machine.stores_password());
        const {
            assert!(!LockScreenAuthMachine::STORES_PASSWORD);
        }

        assert_eq!(
            machine.attempt_unlock(secret, &verifier),
            LockAuthOutcome::AlreadyUnlocked
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 0);

        assert_eq!(
            machine.lock(LockKind::NormalSessionLock),
            LockAuthOutcome::Locked
        );
        assert_eq!(
            machine.attempt_unlock("wrong-credential", &verifier),
            LockAuthOutcome::AuthFailed
        );
        assert!(machine.is_locked());
        assert_eq!(machine.failed_attempts(), 1);
        assert_eq!(
            machine.attempt_unlock("wrong-credential-2", &verifier),
            LockAuthOutcome::AuthFailed
        );
        assert!(machine.is_locked());
        assert_eq!(machine.failed_attempts(), 2);

        assert_eq!(
            machine.attempt_unlock(secret, &verifier),
            LockAuthOutcome::Unlocked
        );
        assert!(!machine.is_locked());
        assert_eq!(machine.failed_attempts(), 0);

        let audit = machine.audit_events();
        assert!(audit.iter().all(|event| !event.detail.contains(secret)));
        assert!(audit
            .iter()
            .all(|event| !event.detail.contains("wrong-credential")));
        assert_eq!(
            audit.last().map(|event| event.outcome),
            Some(LockAuthOutcome::Unlocked)
        );
    }

    #[test]
    fn power_02_normal_lock_and_preboot_disk_auth_are_separate_kinds() {
        let session_verifier = FakeVerifier {
            expected_kind: LockKind::NormalSessionLock,
            expected_credential: "session-secret",
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let preboot_verifier = FakeVerifier {
            expected_kind: LockKind::PreBootDiskAuth,
            expected_credential: "disk-secret",
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let mut machine = LockScreenAuthMachine::new();
        assert_eq!(
            machine.lock(LockKind::PreBootDiskAuth),
            LockAuthOutcome::Locked
        );
        assert_eq!(machine.kind(), LockKind::PreBootDiskAuth);
        assert_eq!(
            machine.attempt_unlock("session-secret", &session_verifier),
            LockAuthOutcome::AuthFailed
        );
        assert!(machine.is_locked());
        assert_eq!(
            machine.attempt_unlock("disk-secret", &preboot_verifier),
            LockAuthOutcome::Unlocked
        );
        assert!(!machine.is_locked());
        assert_eq!(
            machine.audit_events().last().map(|event| event.kind),
            Some(LockKind::PreBootDiskAuth)
        );
    }

    #[test]
    fn power_04_sleep_hibernate_shutdown_are_distinct_and_missing_paths_are_explicit() {
        assert_ne!(PowerMode::SleepSuspend, PowerMode::Hibernate);
        assert_ne!(PowerMode::Hibernate, PowerMode::Shutdown);
        assert_eq!(
            PowerMode::from_remote_action(RemotePowerAction::Sleep),
            PowerMode::SleepSuspend
        );
        assert_eq!(
            PowerMode::from_remote_action(RemotePowerAction::Shutdown),
            PowerMode::Shutdown
        );
        assert_eq!(
            PowerMode::Hibernate.remote_action(),
            Some(RemotePowerAction::Sleep)
        );
        assert_eq!(
            PowerMode::Rebooting.remote_action(),
            Some(RemotePowerAction::Restart)
        );

        let unavailable = resolve_wake_path(PowerMode::SleepSuspend, &[]);
        match unavailable {
            WakePathResolution::Unavailable { reason } => {
                assert!(reason.contains("无可用唤醒/代发路径"));
                assert!(reason.contains("不会静默失败或假装成功"));
            }
            other => panic!("expected explicit unavailable reason, got {other:?}"),
        }

        match resolve_wake_path(PowerMode::SleepSuspend, &[WakePathKind::WakeOnLan]) {
            WakePathResolution::Available { kind, .. } => assert_eq!(kind, WakePathKind::WakeOnLan),
            other => panic!("expected WOL available for sleep, got {other:?}"),
        }
        match resolve_wake_path(PowerMode::Hibernate, &[WakePathKind::WakeOnLan]) {
            WakePathResolution::Available { kind, .. } => assert_eq!(kind, WakePathKind::WakeOnLan),
            other => panic!("expected WOL available for hibernate, got {other:?}"),
        }
        match resolve_wake_path(PowerMode::Shutdown, &[WakePathKind::WakeOnLan]) {
            WakePathResolution::Unavailable { reason } => {
                assert!(reason.contains("关机后仅靠 WOL 无法保证上电"));
            }
            other => panic!("expected shutdown WOL rejection, got {other:?}"),
        }
        match resolve_wake_path(
            PowerMode::Shutdown,
            &[WakePathKind::AlwaysOnlineProxy, WakePathKind::WakeOnLan],
        ) {
            WakePathResolution::Available { kind, .. } => {
                assert_eq!(kind, WakePathKind::AlwaysOnlineProxy)
            }
            other => panic!("expected always-online proxy to handle shutdown, got {other:?}"),
        }
    }

    #[test]
    fn power_04_wake_waits_for_real_response_and_timeout_is_needs_verification() {
        let mut machine = WakeStateMachine::new();
        assert_eq!(
            machine.start("wake-1", PowerMode::SleepSuspend, &[]),
            WakeAttemptStatus::Unavailable {
                reason: "无可用唤醒/代发路径（模式 SleepSuspend）：需要常在线节点、云管理接口或 WOL 硬件支持；不会静默失败或假装成功".to_string()
            }
        );
        assert!(!machine.is_awaiting_response());

        let started = machine.start(
            "wake-2",
            PowerMode::SleepSuspend,
            &[WakePathKind::CloudManagement],
        );
        assert_eq!(
            started,
            WakeAttemptStatus::AwaitingResponse {
                kind: WakePathKind::CloudManagement
            }
        );
        assert!(machine.is_awaiting_response());
        assert_eq!(
            machine.complete(
                "other-request",
                WakeResponse::Confirmed { detail: "x".into() }
            ),
            WakeAttemptStatus::UnknownRequest
        );
        assert!(machine.is_awaiting_response());

        assert_eq!(
            machine.complete(
                "wake-2",
                WakeResponse::Confirmed {
                    detail: "peer replied online".into()
                }
            ),
            WakeAttemptStatus::Confirmed {
                kind: WakePathKind::CloudManagement,
                detail: "peer replied online".to_string()
            }
        );
        assert!(!machine.is_awaiting_response());

        assert_eq!(
            machine.start(
                "wake-3",
                PowerMode::Shutdown,
                &[WakePathKind::AlwaysOnlineProxy]
            ),
            WakeAttemptStatus::AwaitingResponse {
                kind: WakePathKind::AlwaysOnlineProxy
            }
        );
        assert_eq!(
            machine.complete(
                "wake-3",
                WakeResponse::Rejected {
                    reason: "proxy cannot power on".into()
                }
            ),
            WakeAttemptStatus::Failed {
                kind: WakePathKind::AlwaysOnlineProxy,
                reason: "proxy cannot power on".to_string()
            }
        );

        assert_eq!(
            machine.start("wake-4", PowerMode::Hibernate, &[WakePathKind::WakeOnLan]),
            WakeAttemptStatus::AwaitingResponse {
                kind: WakePathKind::WakeOnLan
            }
        );
        match machine.timeout("wake-4") {
            WakeAttemptStatus::NeedsVerification { kind, detail } => {
                assert_eq!(kind, WakePathKind::WakeOnLan);
                assert!(detail.contains("needs-verification"));
                assert!(detail.contains("不当作成功"));
            }
            other => panic!("expected needs-verification timeout, got {other:?}"),
        }
        assert!(!machine.is_awaiting_response());
    }
}
