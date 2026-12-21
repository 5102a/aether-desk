//! Integration tests for AD-MAINLINE-20261220 KR1.10 TASK-01..05:
//! network-wide task overview, cross-device dispatch/resume, action-bound remote approval,
//! concurrent approval/lost receipts, and blocker-to-scene jump/return.
//!
//! All fixtures are in-memory synthetic data; no runtime, GUI, CLI, FFI, tunnel or real device
//! I/O is touched.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use aether_core::agent_hub::tasks::{
    ActionDescriptor, ActionLiveContext, ApprovalBroker, ApprovalRequestInput, BlockerKind,
    DispatchOutcome, DispatchRequest, HubAuditEvent, HubTaskState, LateReceiptKind, SceneAction,
    SceneScope, StepPatch, StepState, TaskBlocker, TaskHub, TaskHubError, TaskIntegrity,
    TaskOverviewQuery,
};
use aether_protocol::approval::{ApprovalMode, ApprovalState, ConfirmationChannel};
use serde_json::{json, Value};

struct Fixture {
    hub: TaskHub,
    now: Arc<AtomicU64>,
}

fn logical_clock(start: u64) -> (Arc<AtomicU64>, Arc<dyn Fn() -> u64 + Send + Sync>) {
    let handle = Arc::new(AtomicU64::new(start));
    let read_handle = Arc::clone(&handle);
    let clock: Arc<dyn Fn() -> u64 + Send + Sync> =
        Arc::new(move || read_handle.load(Ordering::SeqCst));
    (handle, clock)
}

fn setup_hub() -> Fixture {
    let (now, clock) = logical_clock(1_000);
    let hub = TaskHub::with_clock(clock);
    hub.register_device("phone-1", "Phone").unwrap();
    hub.register_device("win-pc", "Windows PC").unwrap();
    hub.register_device("mac-1", "Mac").unwrap();
    hub.register_device("tablet-1", "Tablet").unwrap();
    hub.register_instance("phone-agent", "phone-1").unwrap();
    hub.register_instance("win-agent", "win-pc").unwrap();
    hub.register_instance("mac-agent", "mac-1").unwrap();
    hub.register_instance("tablet-agent", "tablet-1").unwrap();
    hub.bind_session("sess-phone", "phone-agent", "peer-phone")
        .unwrap();
    hub.bind_session("sess-win", "win-agent", "peer-win")
        .unwrap();
    hub.bind_session("sess-mac", "mac-agent", "peer-mac")
        .unwrap();
    hub.bind_session("sess-tablet", "tablet-agent", "peer-tablet")
        .unwrap();
    Fixture { hub, now }
}

fn advance(fixture: &Fixture, delta_ms: u64) {
    fixture.now.fetch_add(delta_ms, Ordering::SeqCst);
}

fn dispatch_from_phone(
    fixture: &Fixture,
    key: &str,
    target_device: &str,
    target_instance: &str,
    summary: &str,
    steps: &[&str],
) -> DispatchOutcome {
    fixture
        .hub
        .dispatch_task(DispatchRequest {
            idempotency_key: key.to_string(),
            source_session: "sess-phone".to_string(),
            target_device: target_device.to_string(),
            target_instance: target_instance.to_string(),
            instruction_summary: summary.to_string(),
            steps: steps.iter().map(|step| (*step).to_string()).collect(),
        })
        .expect("dispatch should succeed")
}

fn count_audit(events: &[HubAuditEvent], action: &str, allowed: Option<bool>) -> usize {
    events
        .iter()
        .filter(|event| {
            event.action == action && allowed.map(|flag| event.allowed == flag).unwrap_or(true)
        })
        .count()
}

fn hex_len_64(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn approval_action(params: Value) -> ActionDescriptor {
    ActionDescriptor {
        action_type: "file.write".to_string(),
        target: "C:/work/report.md".to_string(),
        params,
        summary: "Append line to report.md".to_string(),
    }
}

fn approval_input(
    request_id: &str,
    ttl_ms: u64,
    grant_ttl_ms: Option<u64>,
) -> ApprovalRequestInput {
    ApprovalRequestInput {
        request_id: request_id.to_string(),
        device_id: "win-pc".to_string(),
        instance_id: "win-agent".to_string(),
        session_id: "sess-win".to_string(),
        action: approval_action(json!({
            "path": "C:/work/report.md",
            "mode": "append",
            "content": "x",
        })),
        impact: "Modifies report.md on win-pc".to_string(),
        ttl_ms,
        grant_ttl_ms,
    }
}

fn matching_live() -> ActionLiveContext {
    ActionLiveContext {
        device_id: "win-pc".to_string(),
        instance_id: "win-agent".to_string(),
        session_id: "sess-win".to_string(),
        action: approval_action(json!({
            "content": "x",
            "mode": "append",
            "path": "C:/work/report.md",
        })),
    }
}

#[test]
fn task01_overview_projects_all_devices_deterministically() {
    let fx = setup_hub();
    let first = dispatch_from_phone(
        &fx,
        "task01-a",
        "win-pc",
        "win-agent",
        "Summarize quarterly report",
        &["open report", "summarize"],
    );
    assert!(!first.reused);
    assert_eq!(first.task_id, "task-0001");
    assert_eq!(first.state, HubTaskState::Queued);

    advance(&fx, 500);
    fx.hub.start_task("task-0001", "sess-win").unwrap();
    advance(&fx, 300);
    fx.hub
        .update_step(
            "task-0001",
            "sess-win",
            "step-1",
            StepState::Done,
            Some("opened"),
        )
        .unwrap();
    advance(&fx, 200);
    let blocker = TaskBlocker {
        kind: BlockerKind::ApprovalRequired,
        reason: "needs approval for export".to_string(),
        reference: Some("approval-77".to_string()),
    };
    fx.hub
        .block_task("task-0001", "sess-win", blocker.clone())
        .unwrap();

    advance(&fx, 500);
    let second = dispatch_from_phone(
        &fx,
        "task01-b",
        "mac-1",
        "mac-agent",
        "Build release notes",
        &["collect commits"],
    );
    assert_eq!(second.task_id, "task-0002");

    let overview = fx
        .hub
        .list_overview(&TaskOverviewQuery {
            viewer_session: Some("sess-phone".to_string()),
            device_id: None,
        })
        .unwrap();
    assert_eq!(overview.generated_at_ms, 2_500);
    assert_eq!(overview.total_registered, 2);
    assert_eq!(overview.entries.len(), 2);
    assert_eq!(overview.entries[0].task_id, "task-0002");
    assert_eq!(overview.entries[1].task_id, "task-0001");

    let proj = &overview.entries[1];
    assert_eq!(proj.state.known(), Some(&HubTaskState::Blocked));
    assert_eq!(proj.cancel_requested.known(), Some(&false));
    assert_eq!(
        proj.source_device.known().map(String::as_str),
        Some("phone-1")
    );
    assert_eq!(
        proj.source_instance.known().map(String::as_str),
        Some("phone-agent")
    );
    assert_eq!(
        proj.target_device.known().map(String::as_str),
        Some("win-pc")
    );
    assert_eq!(
        proj.target_instance.known().map(String::as_str),
        Some("win-agent")
    );
    assert_eq!(
        proj.instruction_summary.known().map(String::as_str),
        Some("Summarize quarterly report")
    );
    let steps = proj.steps.known().expect("steps known");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].step_id, "step-1");
    assert_eq!(steps[0].state, StepState::Done);
    assert_eq!(steps[0].note.as_deref(), Some("opened"));
    assert_eq!(proj.blocker.known(), Some(&blocker));
    assert!(proj
        .result
        .unknown_reason()
        .is_some_and(|reason| reason.contains("not finished")));
    assert_eq!(proj.updated_at_ms.known(), Some(&2_000));
    assert_eq!(proj.integrity, TaskIntegrity::Valid);

    let filtered = fx
        .hub
        .list_overview(&TaskOverviewQuery {
            viewer_session: None,
            device_id: Some("mac-1".to_string()),
        })
        .unwrap();
    assert_eq!(filtered.total_registered, 2);
    assert_eq!(filtered.entries.len(), 1);
    assert_eq!(filtered.entries[0].task_id, "task-0002");

    let none = fx
        .hub
        .list_overview(&TaskOverviewQuery {
            viewer_session: None,
            device_id: Some("ghost-device".to_string()),
        })
        .unwrap();
    assert_eq!(none.total_registered, 2);
    assert!(none.entries.is_empty());

    let missing_viewer = fx.hub.list_overview(&TaskOverviewQuery {
        viewer_session: Some("sess-unknown".to_string()),
        device_id: None,
    });
    assert_eq!(
        missing_viewer,
        Err(TaskHubError::SessionNotFound {
            session_id: "sess-unknown".to_string()
        })
    );
}

#[test]
fn task01_external_import_missing_orphan_and_corrupt_records_visible() {
    let fx = setup_hub();

    let partial_id = fx
        .hub
        .import_external_task(
            r#"{"task_id":"ext-partial","state":"running","source_device":"phone-1","target_device":"win-pc","instruction_summary":"legacy running task"}"#,
        )
        .unwrap();
    assert_eq!(partial_id, "ext-partial");
    let partial = fx.hub.project_task("ext-partial").unwrap();
    assert_eq!(
        partial.source_device.known().map(String::as_str),
        Some("phone-1")
    );
    assert!(partial
        .source_instance
        .unknown_reason()
        .is_some_and(|reason| reason.contains("missing field: source_instance")));
    assert!(partial
        .steps
        .unknown_reason()
        .is_some_and(|reason| reason.contains("missing field: steps")));
    assert!(matches!(partial.integrity, TaskIntegrity::Partial { .. }));

    let orphan_id = fx
        .hub
        .import_external_task(
            r#"{"task_id":"ext-orphan","state":"queued","source_device":"ghost-phone","target_device":"win-pc","instruction_summary":"orphan task"}"#,
        )
        .unwrap();
    assert_eq!(orphan_id, "ext-orphan");
    let orphan = fx.hub.project_task("ext-orphan").unwrap();
    assert!(orphan
        .source_device
        .unknown_reason()
        .is_some_and(|reason| reason.contains("orphan")));
    assert!(matches!(orphan.integrity, TaskIntegrity::Orphan { .. }));

    let invalid_json_id = fx.hub.import_external_task("{not-json").unwrap();
    assert!(invalid_json_id.starts_with("corrupt:corrupt-"));
    let missing_id = fx
        .hub
        .import_external_task(r#"{"state":"running"}"#)
        .unwrap();
    assert!(missing_id.starts_with("corrupt:corrupt-"));
    assert_ne!(invalid_json_id, missing_id);
    let duplicate_id = fx
        .hub
        .import_external_task(r#"{"task_id":"ext-partial","state":"queued"}"#)
        .unwrap();
    assert!(duplicate_id.starts_with("corrupt:corrupt-"));

    let task = dispatch_from_phone(
        &fx,
        "task01-orphan-check",
        "win-pc",
        "win-agent",
        "Run report export",
        &["export"],
    );
    fx.hub.unregister_instance("win-agent").unwrap();
    let orphaned_task = fx.hub.project_task(&task.task_id).unwrap();
    assert!(orphaned_task
        .target_instance
        .unknown_reason()
        .is_some_and(|reason| reason.contains("orphan")));
    assert!(matches!(
        orphaned_task.integrity,
        TaskIntegrity::Orphan { .. }
    ));

    let overview = fx.hub.list_overview(&TaskOverviewQuery::default()).unwrap();
    assert_eq!(overview.total_registered, 6);
    assert_eq!(overview.entries.len(), 6);
    assert_eq!(
        overview
            .entries
            .iter()
            .filter(|entry| matches!(entry.integrity, TaskIntegrity::Corrupt { .. }))
            .count(),
        3
    );
    assert!(overview.entries.iter().all(|entry| {
        match &entry.integrity {
            TaskIntegrity::Corrupt { reason } => !reason.is_empty(),
            _ => true,
        }
    }));
    let partial_entry = overview
        .entries
        .iter()
        .find(|entry| entry.task_id == "ext-partial")
        .expect("partial record present in overview");
    assert_eq!(partial_entry, &partial);
    assert_eq!(
        fx.hub.project_task("missing-task"),
        Err(TaskHubError::TaskNotFound {
            task_id: "missing-task".to_string()
        })
    );
    let corrupt_projection = fx.hub.project_task(&invalid_json_id).unwrap();
    assert!(matches!(
        corrupt_projection.integrity,
        TaskIntegrity::Corrupt { .. }
    ));
    assert!(corrupt_projection.state.unknown_reason().is_some());

    let filtered = fx
        .hub
        .list_overview(&TaskOverviewQuery {
            viewer_session: None,
            device_id: Some("mac-1".to_string()),
        })
        .unwrap();
    assert_eq!(filtered.total_registered, 6);
    assert!(filtered.entries.is_empty());
}

#[test]
fn task02_dispatch_attach_resume_messages_and_artifact_flow() {
    let fx = setup_hub();
    let outcome = dispatch_from_phone(
        &fx,
        "task02-key-1",
        "win-pc",
        "win-agent",
        "Prepare report package",
        &["collect data", "render report"],
    );
    let task_id = outcome.task_id.clone();
    assert_eq!(task_id, "task-0001");

    let replay = fx
        .hub
        .dispatch_task(DispatchRequest {
            idempotency_key: "task02-key-1".to_string(),
            source_session: "sess-phone".to_string(),
            target_device: "win-pc".to_string(),
            target_instance: "win-agent".to_string(),
            instruction_summary: "Prepare report package".to_string(),
            steps: vec!["collect data".to_string(), "render report".to_string()],
        })
        .unwrap();
    assert!(replay.reused);
    assert_eq!(replay.task_id, task_id);
    assert_eq!(replay.state, HubTaskState::Queued);
    assert_eq!(
        fx.hub
            .list_overview(&TaskOverviewQuery::default())
            .unwrap()
            .total_registered,
        1
    );

    let conflict = fx.hub.dispatch_task(DispatchRequest {
        idempotency_key: "task02-key-1".to_string(),
        source_session: "sess-phone".to_string(),
        target_device: "win-pc".to_string(),
        target_instance: "win-agent".to_string(),
        instruction_summary: "Different instruction".to_string(),
        steps: vec!["collect data".to_string(), "render report".to_string()],
    });
    assert_eq!(
        conflict,
        Err(TaskHubError::IdempotencyConflict {
            idempotency_key: "task02-key-1".to_string()
        })
    );

    assert_eq!(
        fx.hub.start_task(&task_id, "sess-phone"),
        Err(TaskHubError::NotExecutor {
            task_id: task_id.clone(),
            session_id: "sess-phone".to_string()
        })
    );
    fx.hub.start_task(&task_id, "sess-win").unwrap();
    fx.hub
        .update_step(
            &task_id,
            "sess-win",
            "step-1",
            StepState::Running,
            Some("collecting"),
        )
        .unwrap();
    let blocker = TaskBlocker {
        kind: BlockerKind::MissingInput,
        reason: "missing sales spreadsheet".to_string(),
        reference: Some("file:sales.xlsx".to_string()),
    };
    fx.hub
        .block_task(&task_id, "sess-win", blocker.clone())
        .unwrap();
    fx.hub.resume_task(&task_id, "sess-win").unwrap();
    assert_eq!(fx.hub.task_state(&task_id).unwrap(), HubTaskState::Running);

    advance(&fx, 100);
    fx.hub
        .grant_task_participant(&task_id, "sess-phone", "sess-mac")
        .unwrap();
    let attached = fx.hub.attach_task(&task_id, "sess-mac").unwrap();
    assert!(!attached.already_attached);
    assert_eq!(attached.device_id, "mac-1");
    assert_eq!(attached.instance_id, "mac-agent");
    assert_eq!(attached.attached_at_ms, 1_100);
    let reattached = fx.hub.attach_task(&task_id, "sess-mac").unwrap();
    assert!(reattached.already_attached);
    assert_eq!(
        fx.hub
            .list_overview(&TaskOverviewQuery::default())
            .unwrap()
            .total_registered,
        1
    );

    let msg1 = fx
        .hub
        .post_task_message(&task_id, "sess-phone", "please check totals")
        .unwrap();
    assert_eq!(msg1.message_id, "msg-0001");
    let msg2 = fx
        .hub
        .post_task_message(&task_id, "sess-win", "totals verified")
        .unwrap();
    assert_eq!(msg2.device_id, "win-pc");
    let msg3 = fx
        .hub
        .post_task_message(&task_id, "sess-mac", "I am following along")
        .unwrap();
    assert_eq!(msg3.device_id, "mac-1");
    assert_eq!(
        fx.hub
            .post_task_message(&task_id, "sess-tablet", "not attached"),
        Err(TaskHubError::PermissionDenied {
            reason: format!("session sess-tablet is not a participant of task {task_id}")
        })
    );
    let phone_history = fx.hub.task_messages(&task_id, "sess-phone").unwrap();
    let mac_history = fx.hub.task_messages(&task_id, "sess-mac").unwrap();
    assert_eq!(phone_history.len(), 3);
    assert_eq!(phone_history, mac_history);
    assert_eq!(phone_history[0].text, "please check totals");
    assert_eq!(
        fx.hub.task_messages(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: format!("session sess-tablet is not a participant of task {task_id}")
        })
    );

    let artifact = fx
        .hub
        .publish_artifact(
            &task_id,
            "sess-win",
            "application/json",
            b"{\"ok\":true}".to_vec(),
            json!({"lines": 1}),
        )
        .unwrap();
    assert_eq!(artifact.artifact_id, "artifact-0001");
    assert_eq!(artifact.sha256.len(), 64);
    assert_eq!(artifact.size_bytes, 11);
    assert_eq!(artifact.metadata, json!({"lines": 1}));
    assert_eq!(artifact.published_at_ms, 1_100);
    let duplicate_content = fx
        .hub
        .publish_artifact(
            &task_id,
            "sess-win",
            "application/json",
            b"{\"ok\":true}".to_vec(),
            json!({}),
        )
        .unwrap();
    assert_eq!(artifact.sha256, duplicate_content.sha256);

    let phone_artifacts = fx.hub.fetch_artifacts(&task_id, "sess-phone").unwrap();
    assert_eq!(phone_artifacts.len(), 2);
    assert_eq!(phone_artifacts[0], artifact);
    assert_eq!(
        fx.hub.fetch_artifacts(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: format!("session sess-tablet is not a participant of task {task_id}")
        })
    );

    fx.hub
        .complete_task(&task_id, "sess-win", "report package ready")
        .unwrap();
    let projection = fx.hub.project_task(&task_id).unwrap();
    assert_eq!(projection.state.known(), Some(&HubTaskState::Succeeded));
    let result = projection.result.known().expect("result known");
    assert_eq!(result.summary, "report package ready");
    assert_eq!(result.completed_at_ms.known(), Some(&1_100));
    assert_eq!(
        fx.hub.complete_task(&task_id, "sess-win", "again"),
        Err(TaskHubError::InvalidTransition {
            task_id: task_id.clone(),
            from: HubTaskState::Succeeded,
            to: HubTaskState::Succeeded
        })
    );
}

#[test]
fn task02_cancel_handshake_rejects_late_receipts() {
    let fx = setup_hub();

    let queued = dispatch_from_phone(
        &fx,
        "cancel-queued",
        "win-pc",
        "win-agent",
        "Queued task",
        &["step one"],
    );
    assert_eq!(
        fx.hub.cancel_task(&queued.task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: format!("session sess-tablet cannot cancel task {}", queued.task_id)
        })
    );
    assert_eq!(
        fx.hub.task_state(&queued.task_id).unwrap(),
        HubTaskState::Queued
    );
    let cancelled = fx.hub.cancel_task(&queued.task_id, "sess-phone").unwrap();
    assert_eq!(cancelled.state, HubTaskState::Cancelled);
    assert!(cancelled.cancel_requested);
    assert!(cancelled.confirmed);
    assert_eq!(
        fx.hub
            .complete_task(&queued.task_id, "sess-win", "late done"),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: queued.task_id.clone(),
            attempted: HubTaskState::Succeeded
        })
    );
    assert_eq!(
        fx.hub.publish_artifact(
            &queued.task_id,
            "sess-win",
            "text/plain",
            b"late".to_vec(),
            json!({}),
        ),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: queued.task_id.clone(),
            attempted: HubTaskState::Succeeded
        })
    );
    assert_eq!(
        fx.hub.task_state(&queued.task_id).unwrap(),
        HubTaskState::Cancelled
    );
    let late = fx
        .hub
        .rejected_late_receipts(&queued.task_id, "sess-phone")
        .unwrap();
    assert_eq!(late.len(), 2);
    assert_eq!(
        late[0].kind,
        aether_core::agent_hub::tasks::LateReceiptKind::Completion
    );
    assert_eq!(
        late[1].kind,
        aether_core::agent_hub::tasks::LateReceiptKind::Artifact
    );

    let running = dispatch_from_phone(
        &fx,
        "cancel-running",
        "win-pc",
        "win-agent",
        "Running task",
        &["step one", "step two"],
    );
    fx.hub.start_task(&running.task_id, "sess-win").unwrap();
    let requested = fx.hub.cancel_task(&running.task_id, "sess-phone").unwrap();
    assert_eq!(requested.state, HubTaskState::CancelRequested);
    assert!(!requested.confirmed);
    let repeat = fx.hub.cancel_task(&running.task_id, "sess-phone").unwrap();
    assert_eq!(repeat.state, HubTaskState::CancelRequested);
    assert_eq!(
        fx.hub.confirm_cancel(&running.task_id, "sess-phone"),
        Err(TaskHubError::NotExecutor {
            task_id: running.task_id.clone(),
            session_id: "sess-phone".to_string()
        })
    );
    assert_eq!(
        fx.hub.task_state(&running.task_id).unwrap(),
        HubTaskState::CancelRequested
    );
    assert_eq!(
        fx.hub.update_step(
            &running.task_id,
            "sess-win",
            "step-1",
            StepState::Done,
            Some("too late")
        ),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: running.task_id.clone(),
            attempted: HubTaskState::CancelRequested
        })
    );
    assert_eq!(
        fx.hub
            .complete_task(&running.task_id, "sess-win", "late completion"),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: running.task_id.clone(),
            attempted: HubTaskState::Succeeded
        })
    );
    assert_eq!(
        fx.hub.publish_artifact(
            &running.task_id,
            "sess-win",
            "text/plain",
            b"late artifact".to_vec(),
            json!({}),
        ),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: running.task_id.clone(),
            attempted: HubTaskState::Succeeded
        })
    );
    assert_eq!(
        fx.hub.task_state(&running.task_id).unwrap(),
        HubTaskState::CancelRequested
    );
    let confirmed = fx.hub.confirm_cancel(&running.task_id, "sess-win").unwrap();
    assert!(confirmed.confirmed);
    assert_eq!(confirmed.state, HubTaskState::Cancelled);
    assert_eq!(
        fx.hub
            .complete_task(&running.task_id, "sess-win", "late after confirm"),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: running.task_id.clone(),
            attempted: HubTaskState::Succeeded
        })
    );
    assert_eq!(
        fx.hub.task_state(&running.task_id).unwrap(),
        HubTaskState::Cancelled
    );
    let late_running = fx
        .hub
        .rejected_late_receipts(&running.task_id, "sess-phone")
        .unwrap();
    assert_eq!(late_running.len(), 4);
    let transitions = fx
        .hub
        .task_transitions(&running.task_id, "sess-phone")
        .unwrap();
    let sequence: Vec<u64> = transitions.iter().map(|entry| entry.seq).collect();
    assert_eq!(sequence, vec![1, 2, 3, 4]);
    assert_eq!(transitions.last().unwrap().to, HubTaskState::Cancelled);
    let events = fx.hub.audit_events();
    assert!(count_audit(&events, "task.cancel_requested", Some(true)) >= 1);
    assert!(count_audit(&events, "task.late_receipt_rejected", Some(false)) >= 5);

    let failed = dispatch_from_phone(
        &fx,
        "cancel-failed",
        "win-pc",
        "win-agent",
        "Failing task",
        &["step one"],
    );
    fx.hub.start_task(&failed.task_id, "sess-win").unwrap();
    fx.hub
        .fail_task(&failed.task_id, "sess-win", "disk full")
        .unwrap();
    assert_eq!(
        fx.hub.cancel_task(&failed.task_id, "sess-phone"),
        Err(TaskHubError::InvalidTransition {
            task_id: failed.task_id.clone(),
            from: HubTaskState::Failed,
            to: HubTaskState::Cancelled
        })
    );
    assert_eq!(
        fx.hub
            .complete_task(&failed.task_id, "sess-win", "after fail"),
        Err(TaskHubError::InvalidTransition {
            task_id: failed.task_id.clone(),
            from: HubTaskState::Failed,
            to: HubTaskState::Succeeded
        })
    );
    let failed_transitions = fx
        .hub
        .task_transitions(&failed.task_id, "sess-win")
        .unwrap();
    assert_eq!(failed_transitions.len(), 3);
    assert_eq!(failed_transitions[2].to, HubTaskState::Failed);
}

#[test]
fn task02_validation_and_permission_guards() {
    let fx = setup_hub();
    let base_req = DispatchRequest {
        idempotency_key: "guard-key".to_string(),
        source_session: "sess-phone".to_string(),
        target_device: "win-pc".to_string(),
        target_instance: "win-agent".to_string(),
        instruction_summary: "Do guarded work".to_string(),
        steps: vec!["step one".to_string()],
    };

    let mut empty_key = base_req.clone();
    empty_key.idempotency_key = "   ".to_string();
    assert!(matches!(
        fx.hub.dispatch_task(empty_key),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    let mut empty_summary = base_req.clone();
    empty_summary.instruction_summary = "  ".to_string();
    assert!(matches!(
        fx.hub.dispatch_task(empty_summary),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    let mut empty_step = base_req.clone();
    empty_step.steps = vec!["ok".to_string(), "  ".to_string()];
    assert!(matches!(
        fx.hub.dispatch_task(empty_step),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    let mut missing_instance = base_req.clone();
    missing_instance.target_instance = "win-missing".to_string();
    assert_eq!(
        fx.hub.dispatch_task(missing_instance),
        Err(TaskHubError::InstanceNotFound {
            instance_id: "win-missing".to_string()
        })
    );
    let mut mismatched_instance = base_req.clone();
    mismatched_instance.target_device = "mac-1".to_string();
    assert_eq!(
        fx.hub.dispatch_task(mismatched_instance),
        Err(TaskHubError::InstanceNotFound {
            instance_id: "win-agent".to_string()
        })
    );
    let mut unknown_source = base_req.clone();
    unknown_source.source_session = "sess-ghost".to_string();
    assert_eq!(
        fx.hub.dispatch_task(unknown_source),
        Err(TaskHubError::SessionNotFound {
            session_id: "sess-ghost".to_string()
        })
    );
    fx.hub.set_device_online("win-pc", false).unwrap();
    assert_eq!(
        fx.hub.dispatch_task(base_req.clone()),
        Err(TaskHubError::DeviceOffline {
            device_id: "win-pc".to_string()
        })
    );
    fx.hub.set_device_online("win-pc", true).unwrap();
    fx.hub.set_instance_online("win-agent", false).unwrap();
    assert_eq!(
        fx.hub.dispatch_task(base_req.clone()),
        Err(TaskHubError::InstanceOffline {
            instance_id: "win-agent".to_string()
        })
    );
    fx.hub.set_instance_online("win-agent", true).unwrap();

    let task = fx.hub.dispatch_task(base_req).unwrap();
    let task_id = task.task_id;
    assert_eq!(
        fx.hub.start_task(&task_id, "sess-phone"),
        Err(TaskHubError::NotExecutor {
            task_id: task_id.clone(),
            session_id: "sess-phone".to_string()
        })
    );
    assert_eq!(
        fx.hub.block_task(
            &task_id,
            "sess-win",
            TaskBlocker {
                kind: BlockerKind::Other,
                reason: "not running".to_string(),
                reference: None
            }
        ),
        Err(TaskHubError::InvalidTransition {
            task_id: task_id.clone(),
            from: HubTaskState::Queued,
            to: HubTaskState::Blocked
        })
    );
    assert_eq!(
        fx.hub.complete_task(&task_id, "sess-win", "done too early"),
        Err(TaskHubError::InvalidTransition {
            task_id: task_id.clone(),
            from: HubTaskState::Queued,
            to: HubTaskState::Succeeded
        })
    );
    assert_eq!(
        fx.hub.resume_task(&task_id, "sess-win"),
        Err(TaskHubError::InvalidTransition {
            task_id: task_id.clone(),
            from: HubTaskState::Queued,
            to: HubTaskState::Running
        })
    );
    assert!(matches!(
        fx.hub
            .publish_artifact(&task_id, "sess-win", "text/plain", b"x".to_vec(), json!({})),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    assert!(matches!(
        fx.hub
            .update_step(&task_id, "sess-win", "step-1", StepState::Running, None),
        Err(TaskHubError::InvalidRequest { .. })
    ));

    fx.hub.start_task(&task_id, "sess-win").unwrap();
    assert_eq!(
        fx.hub.start_task(&task_id, "sess-win"),
        Err(TaskHubError::InvalidTransition {
            task_id: task_id.clone(),
            from: HubTaskState::Running,
            to: HubTaskState::Running
        })
    );
    assert_eq!(
        fx.hub
            .update_step(&task_id, "sess-win", "step-999", StepState::Done, None),
        Err(TaskHubError::StepNotFound {
            task_id: task_id.clone(),
            step_id: "step-999".to_string()
        })
    );
    assert!(matches!(
        fx.hub.block_task(
            &task_id,
            "sess-win",
            TaskBlocker {
                kind: BlockerKind::Other,
                reason: "  ".to_string(),
                reference: None
            }
        ),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    fx.hub
        .block_task(
            &task_id,
            "sess-win",
            TaskBlocker {
                kind: BlockerKind::ExternalDependency,
                reason: "waiting for upstream".to_string(),
                reference: None,
            },
        )
        .unwrap();
    assert_eq!(
        fx.hub.resume_task(&task_id, "sess-phone"),
        Err(TaskHubError::NotExecutor {
            task_id: task_id.clone(),
            session_id: "sess-phone".to_string()
        })
    );
    assert_eq!(
        fx.hub.complete_task(&task_id, "sess-phone", "not mine"),
        Err(TaskHubError::NotExecutor {
            task_id: task_id.clone(),
            session_id: "sess-phone".to_string()
        })
    );
    fx.hub.resume_task(&task_id, "sess-win").unwrap();
    assert_eq!(
        fx.hub.attach_task(&task_id, "sess-unknown"),
        Err(TaskHubError::SessionNotFound {
            session_id: "sess-unknown".to_string()
        })
    );
    assert!(matches!(
        fx.hub.post_task_message(&task_id, "sess-win", "   "),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    assert_eq!(
        fx.hub.fetch_artifacts("task-9999", "sess-phone"),
        Err(TaskHubError::TaskNotFound {
            task_id: "task-9999".to_string()
        })
    );
    assert_eq!(
        fx.hub.task_messages(&task_id, "sess-unknown"),
        Err(TaskHubError::SessionNotFound {
            session_id: "sess-unknown".to_string()
        })
    );
}

#[test]
fn task03_approval_query_ticket_single_use_and_lost_receipt_lookup() {
    let (now, clock) = logical_clock(1_000);
    let broker = ApprovalBroker::with_clock(clock);

    let view = broker
        .request_approval(approval_input("req-1", 10_000, Some(2_000)))
        .unwrap();
    assert_eq!(view.request_id, "req-1");
    assert_eq!(view.device_id, "win-pc");
    assert_eq!(view.instance_id, "win-agent");
    assert_eq!(view.session_id, "sess-win");
    assert_eq!(view.action_type, "file.write");
    assert_eq!(view.action_target, "C:/work/report.md");
    assert_eq!(view.action_params_summary, "Append line to report.md");
    assert_eq!(view.impact, "Modifies report.md on win-pc");
    assert_eq!(view.state, ApprovalState::Pending);
    assert_eq!(view.created_at_ms, 1_000);
    assert_eq!(view.expires_at_ms, 11_000);
    assert!(!view.ticket_available);
    assert!(hex_len_64(&view.target_fingerprint));
    assert!(hex_len_64(&view.action_fingerprint));
    assert_ne!(view.target_fingerprint, view.action_fingerprint);

    let voice = broker.decide(
        "req-1",
        "approver-phone",
        ApprovalMode::ApproveOnce,
        ConfirmationChannel::VoiceHintOnly,
    );
    assert!(matches!(
        voice,
        Err(TaskHubError::ApprovalBypassRejected { .. })
    ));
    assert_eq!(
        broker.query_approval("req-1").unwrap().state,
        ApprovalState::Pending
    );
    let events = broker.audit_events();
    assert_eq!(
        count_audit(&events, "approval.voice_rejected", Some(false)),
        1
    );

    let approved = broker
        .decide(
            "req-1",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert!(approved.newly_decided);
    assert_eq!(approved.state, ApprovalState::Approved);
    let ticket = approved.ticket.expect("approve once must issue ticket");
    assert_eq!(ticket.request_id, "req-1");
    assert_eq!(ticket.device_id, "win-pc");
    assert_eq!(ticket.instance_id, "win-agent");
    assert_eq!(ticket.session_id, "sess-win");
    assert_eq!(ticket.action_type, "file.write");
    assert_eq!(ticket.action_target, "C:/work/report.md");
    assert_eq!(ticket.target_fingerprint, view.target_fingerprint);
    assert_eq!(ticket.action_fingerprint, view.action_fingerprint);
    assert_eq!(ticket.issued_at_ms, 1_000);
    assert_eq!(ticket.expires_at_ms, 3_000);
    assert!(hex_len_64(&ticket.signature_hex));
    assert_eq!(ticket.nonce.len(), 32);
    assert!(broker.query_approval("req-1").unwrap().ticket_available);

    let duplicate = broker
        .decide(
            "req-1",
            "approver-mac",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert!(!duplicate.newly_decided);
    assert_eq!(duplicate.state, ApprovalState::Approved);
    assert!(duplicate.ticket.is_none());

    let executions = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&executions);
    let live = matching_live();
    let receipt = broker
        .execute_approved_action("op-1", &ticket, &live, move |action| {
            counter.fetch_add(1, Ordering::SeqCst);
            assert_eq!(action.target, "C:/work/report.md");
            "wrote-report".to_string()
        })
        .unwrap();
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(receipt.operation_id, "op-1");
    assert_eq!(receipt.request_id, "req-1");
    assert_eq!(receipt.ticket_id, ticket.ticket_id);
    assert_eq!(receipt.state, ApprovalState::Consumed);
    assert_eq!(receipt.result, "wrote-report");
    assert_eq!(receipt.executed_at_ms, 1_000);
    assert_eq!(
        broker.query_approval("req-1").unwrap().state,
        ApprovalState::Consumed
    );
    assert!(!broker.query_approval("req-1").unwrap().ticket_available);

    let replay_counter = Arc::clone(&executions);
    let duplicate_receipt = broker
        .execute_approved_action("op-1", &ticket, &live, move |_| {
            replay_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        })
        .unwrap();
    assert_eq!(duplicate_receipt, receipt);
    assert_eq!(executions.load(Ordering::SeqCst), 1);

    let reused_counter = Arc::clone(&executions);
    let replay = broker.execute_approved_action("op-2", &ticket, &live, move |_| {
        reused_counter.fetch_add(1, Ordering::SeqCst);
        "must-not-run".to_string()
    });
    assert_eq!(
        replay,
        Err(TaskHubError::TicketAlreadyUsed {
            ticket_id: ticket.ticket_id.clone()
        })
    );
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    let events = broker.audit_events();
    assert!(count_audit(&events, "approval.ticket_rejected", Some(false)) >= 1);

    assert_eq!(broker.query_execution("op-1").unwrap(), receipt);
    assert_eq!(broker.query_execution_by_request("req-1").unwrap(), receipt);
    assert_eq!(
        broker.query_execution("op-unknown"),
        Err(TaskHubError::OperationNotFound {
            operation_id: "op-unknown".to_string()
        })
    );
    assert_eq!(
        broker.query_execution_by_request("req-unknown"),
        Err(TaskHubError::UnknownApprovalRequest {
            request_id: "req-unknown".to_string()
        })
    );

    broker
        .request_approval(approval_input("req-noexec", 10_000, None))
        .unwrap();
    let noexec = broker
        .decide(
            "req-noexec",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert!(noexec.newly_decided);
    assert_eq!(
        broker.query_execution_by_request("req-noexec"),
        Err(TaskHubError::RequestHasNoExecution {
            request_id: "req-noexec".to_string()
        })
    );

    broker
        .request_approval(approval_input("req-2", 10_000, None))
        .unwrap();
    let approved2 = broker
        .decide(
            "req-2",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    let ticket2 = approved2.ticket.expect("second ticket");
    let conflict =
        broker.execute_approved_action("op-1", &ticket2, &live, |_| "must-not-run".to_string());
    assert_eq!(
        conflict,
        Err(TaskHubError::OperationIdConflict {
            operation_id: "op-1".to_string()
        })
    );
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(
        broker.query_approval("req-2").unwrap().state,
        ApprovalState::Approved
    );
    now.fetch_add(50, Ordering::SeqCst);
    assert_eq!(
        broker.query_approval("req-2").unwrap().state,
        ApprovalState::Approved
    );
}

#[test]
fn task03_deny_expire_forged_and_fingerprint_mismatch_never_execute() {
    let (now, clock) = logical_clock(1_000);
    let broker = ApprovalBroker::with_clock(clock);
    let executions = Arc::new(AtomicUsize::new(0));

    broker
        .request_approval(approval_input("req-deny", 5_000, None))
        .unwrap();
    let denied = broker
        .decide(
            "req-deny",
            "approver-phone",
            ApprovalMode::Deny,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert!(denied.newly_decided);
    assert_eq!(denied.state, ApprovalState::Denied);
    assert!(denied.ticket.is_none());
    let denied_again = broker
        .decide(
            "req-deny",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert!(!denied_again.newly_decided);
    assert_eq!(denied_again.state, ApprovalState::Denied);
    assert_eq!(
        broker.query_approval("req-deny").unwrap().state,
        ApprovalState::Denied
    );

    broker
        .request_approval(approval_input("req-expire", 500, None))
        .unwrap();
    now.store(1_600, Ordering::SeqCst);
    let expired_view = broker.query_approval("req-expire").unwrap();
    assert_eq!(expired_view.state, ApprovalState::Expired);
    assert!(!expired_view.ticket_available);
    assert_eq!(
        broker.decide(
            "req-expire",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        ),
        Err(TaskHubError::ApprovalExpired {
            request_id: "req-expire".to_string()
        })
    );
    let events = broker.audit_events();
    assert_eq!(count_audit(&events, "approval.expired", Some(false)), 1);

    broker
        .request_approval(approval_input("req-timeout", 5_000, None))
        .unwrap();
    let timeout = broker
        .decide(
            "req-timeout",
            "approver-phone",
            ApprovalMode::Timeout,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert!(timeout.newly_decided);
    assert_eq!(timeout.state, ApprovalState::Expired);
    assert!(timeout.ticket.is_none());
    let events = broker.audit_events();
    assert_eq!(count_audit(&events, "approval.expired", Some(false)), 2);

    broker
        .request_approval(approval_input("req-ticket-ttl", 10_000, Some(500)))
        .unwrap();
    let approved_ttl = broker
        .decide(
            "req-ticket-ttl",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    let short_ticket = approved_ttl.ticket.expect("short-lived ticket");
    assert_eq!(short_ticket.expires_at_ms, 2_100);
    now.store(2_200, Ordering::SeqCst);
    let live = matching_live();
    let expired_counter = Arc::clone(&executions);
    let expired_exec =
        broker.execute_approved_action("op-ticket-expired", &short_ticket, &live, move |_| {
            expired_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        });
    assert_eq!(
        expired_exec,
        Err(TaskHubError::ApprovalExpired {
            request_id: "req-ticket-ttl".to_string()
        })
    );
    assert_eq!(
        broker.query_approval("req-ticket-ttl").unwrap().state,
        ApprovalState::Expired
    );
    let events = broker.audit_events();
    assert_eq!(
        count_audit(&events, "approval.ticket_expired", Some(false)),
        1
    );

    broker
        .request_approval(approval_input("req-forged", 10_000, None))
        .unwrap();
    let forged_ticket = broker
        .decide(
            "req-forged",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("ticket");
    let mut tampered = forged_ticket.clone();
    tampered.expires_at_ms += 100;
    let forged_counter = Arc::clone(&executions);
    let forged_result = broker.execute_approved_action("op-forged", &tampered, &live, move |_| {
        forged_counter.fetch_add(1, Ordering::SeqCst);
        "must-not-run".to_string()
    });
    assert_eq!(
        forged_result,
        Err(TaskHubError::ForgedTicket {
            ticket_id: forged_ticket.ticket_id.clone()
        })
    );
    let mut unknown = forged_ticket.clone();
    unknown.ticket_id = "ticket-9999".to_string();
    let unknown_counter = Arc::clone(&executions);
    let unknown_result =
        broker.execute_approved_action("op-unknown-ticket", &unknown, &live, move |_| {
            unknown_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        });
    assert_eq!(
        unknown_result,
        Err(TaskHubError::UnknownTicket {
            ticket_id: "ticket-9999".to_string()
        })
    );
    let events = broker.audit_events();
    assert_eq!(
        count_audit(&events, "approval.ticket_rejected", Some(false)),
        2
    );

    let mut target_input = approval_input("req-target-mismatch", 10_000, None);
    target_input.action.target = "C:/work/a.txt".to_string();
    target_input.action.params = json!({"path": "C:/work/a.txt"});
    broker.request_approval(target_input).unwrap();
    let target_ticket = broker
        .decide(
            "req-target-mismatch",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("target ticket");
    let wrong_live = ActionLiveContext {
        device_id: "win-pc".to_string(),
        instance_id: "win-agent".to_string(),
        session_id: "sess-win".to_string(),
        action: ActionDescriptor {
            action_type: "file.write".to_string(),
            target: "C:/work/b.txt".to_string(),
            params: json!({"path": "C:/work/b.txt"}),
            summary: "Append line to report.md".to_string(),
        },
    };
    let target_counter = Arc::clone(&executions);
    let target_result = broker.execute_approved_action(
        "op-target-mismatch",
        &target_ticket,
        &wrong_live,
        move |_| {
            target_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        },
    );
    assert_eq!(
        target_result,
        Err(TaskHubError::TargetMismatch {
            request_id: "req-target-mismatch".to_string()
        })
    );
    assert_eq!(
        broker.query_approval("req-target-mismatch").unwrap().state,
        ApprovalState::Canceled
    );
    let retry_target_counter = Arc::clone(&executions);
    let retry_target =
        broker.execute_approved_action("op-target-retry", &target_ticket, &wrong_live, move |_| {
            retry_target_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        });
    assert!(matches!(
        retry_target,
        Err(TaskHubError::ApprovalNotApproved {
            state: ApprovalState::Canceled,
            ..
        })
    ));
    let events = broker.audit_events();
    assert_eq!(
        count_audit(&events, "approval.target_mismatch", Some(false)),
        1
    );

    broker
        .request_approval(approval_input("req-action-mismatch", 10_000, None))
        .unwrap();
    let action_ticket = broker
        .decide(
            "req-action-mismatch",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("action ticket");
    let changed_action = ActionLiveContext {
        device_id: "win-pc".to_string(),
        instance_id: "win-agent".to_string(),
        session_id: "sess-win".to_string(),
        action: approval_action(json!({
            "path": "C:/work/report.md",
            "mode": "append",
            "content": "y",
        })),
    };
    let action_counter = Arc::clone(&executions);
    let action_result = broker.execute_approved_action(
        "op-action-mismatch",
        &action_ticket,
        &changed_action,
        move |_| {
            action_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        },
    );
    assert_eq!(
        action_result,
        Err(TaskHubError::ActionMismatch {
            request_id: "req-action-mismatch".to_string()
        })
    );
    assert_eq!(
        broker.query_approval("req-action-mismatch").unwrap().state,
        ApprovalState::Canceled
    );
    let action_retry_counter = Arc::clone(&executions);
    let action_retry =
        broker.execute_approved_action("op-action-retry", &action_ticket, &live, move |_| {
            action_retry_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        });
    assert!(matches!(
        action_retry,
        Err(TaskHubError::ApprovalNotApproved {
            state: ApprovalState::Canceled,
            ..
        })
    ));
    let events = broker.audit_events();
    assert_eq!(
        count_audit(&events, "approval.action_mismatch", Some(false)),
        1
    );

    broker
        .request_approval(approval_input("req-cross-session", 10_000, None))
        .unwrap();
    let cross_ticket = broker
        .decide(
            "req-cross-session",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("cross ticket");
    let cross_live = ActionLiveContext {
        device_id: "mac-1".to_string(),
        instance_id: "mac-agent".to_string(),
        session_id: "sess-mac".to_string(),
        action: approval_action(json!({
            "path": "C:/work/report.md",
            "mode": "append",
            "content": "x",
        })),
    };
    let cross_counter = Arc::clone(&executions);
    let cross_result =
        broker.execute_approved_action("op-cross-session", &cross_ticket, &cross_live, move |_| {
            cross_counter.fetch_add(1, Ordering::SeqCst);
            "must-not-run".to_string()
        });
    assert_eq!(
        cross_result,
        Err(TaskHubError::TargetMismatch {
            request_id: "req-cross-session".to_string()
        })
    );
    assert_eq!(
        broker.query_approval("req-cross-session").unwrap().state,
        ApprovalState::Canceled
    );
    let events = broker.audit_events();
    assert_eq!(
        count_audit(&events, "approval.target_mismatch", Some(false)),
        2
    );
    assert_eq!(executions.load(Ordering::SeqCst), 0);
    assert_eq!(
        count_audit(&events, "approval.action_executed", Some(true)),
        0
    );
}

#[test]
fn task04_concurrent_decide_has_single_winner_state_and_audit() {
    let (_now, clock) = logical_clock(5_000);
    let broker = Arc::new(ApprovalBroker::with_clock(clock));
    broker
        .request_approval(approval_input("req-race", 10_000, None))
        .unwrap();

    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for idx in 0..4 {
        let broker = Arc::clone(&broker);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            broker.decide(
                "req-race",
                &format!("approver-{idx}"),
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            )
        }));
    }
    let outcomes: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread should not panic"))
        .collect::<Result<Vec<_>, _>>()
        .expect("all decisions should be Ok");
    assert_eq!(outcomes.len(), 4);
    let winners: Vec<_> = outcomes
        .iter()
        .filter(|entry| entry.newly_decided)
        .collect();
    assert_eq!(winners.len(), 1);
    assert_eq!(
        outcomes.iter().filter(|entry| !entry.newly_decided).count(),
        3
    );
    assert!(outcomes
        .iter()
        .all(|entry| entry.state == ApprovalState::Approved));
    let tickets: Vec<_> = outcomes
        .iter()
        .filter_map(|entry| entry.ticket.as_ref())
        .collect();
    assert_eq!(tickets.len(), 1);
    assert!(outcomes
        .iter()
        .filter(|entry| !entry.newly_decided)
        .all(|entry| entry.ticket.is_none()));
    assert_eq!(
        broker.query_approval("req-race").unwrap().state,
        ApprovalState::Approved
    );
    assert!(broker.query_approval("req-race").unwrap().ticket_available);
    let decisions = broker
        .audit_events()
        .into_iter()
        .filter(|event| {
            event.action == "approval.decided" && event.request_id.as_deref() == Some("req-race")
        })
        .count();
    assert_eq!(decisions, 1);

    let executions = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&executions);
    let live = matching_live();
    let receipt = broker
        .execute_approved_action("op-race-winner", tickets[0], &live, move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            "winner-executed".to_string()
        })
        .unwrap();
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(receipt.result, "winner-executed");
    assert_eq!(receipt.executed_at_ms, 5_000);
}

#[test]
fn task04_duplicate_submit_executes_once_and_receipt_is_recoverable() {
    let (_now, clock) = logical_clock(3_000);
    let broker = Arc::new(ApprovalBroker::with_clock(clock));
    broker
        .request_approval(approval_input("req-exec", 10_000, None))
        .unwrap();
    let ticket = broker
        .decide(
            "req-exec",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("ticket");
    let live = matching_live();
    let executions = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let broker = Arc::clone(&broker);
        let ticket = ticket.clone();
        let live = live.clone();
        let barrier = Arc::clone(&barrier);
        let counter = Arc::clone(&executions);
        handles.push(thread::spawn(move || {
            barrier.wait();
            broker.execute_approved_action("op-same", &ticket, &live, move |_| {
                let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
                format!("executed-{count}")
            })
        }));
    }
    let receipts: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread should not panic"))
        .collect::<Result<Vec<_>, _>>()
        .expect("duplicate submit should return receipts");
    assert_eq!(receipts.len(), 4);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert!(receipts.iter().all(|entry| *entry == receipts[0]));
    assert_eq!(receipts[0].result, "executed-1");
    assert_eq!(receipts[0].executed_at_ms, 3_000);
    assert_eq!(receipts[0].state, ApprovalState::Consumed);

    assert_eq!(broker.query_execution("op-same").unwrap(), receipts[0]);
    assert_eq!(
        broker.query_execution_by_request("req-exec").unwrap(),
        receipts[0]
    );
    assert_eq!(
        broker.query_execution("op-missing"),
        Err(TaskHubError::OperationNotFound {
            operation_id: "op-missing".to_string()
        })
    );

    broker
        .request_approval(approval_input("req-no-exec", 10_000, None))
        .unwrap();
    let _ = broker
        .decide(
            "req-no-exec",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap();
    assert_eq!(
        broker.query_execution_by_request("req-no-exec"),
        Err(TaskHubError::RequestHasNoExecution {
            request_id: "req-no-exec".to_string()
        })
    );
    assert_eq!(
        broker.query_execution_by_request("req-ghost"),
        Err(TaskHubError::UnknownApprovalRequest {
            request_id: "req-ghost".to_string()
        })
    );
    let executed_audit = broker
        .audit_events()
        .into_iter()
        .filter(|event| event.action == "approval.action_executed" && event.allowed)
        .count();
    assert_eq!(executed_audit, 1);
}

#[test]
fn task05_scene_jump_from_blocker_and_return_with_context() {
    let fx = setup_hub();
    let task = dispatch_from_phone(
        &fx,
        "scene-key",
        "win-pc",
        "win-agent",
        "Resolve blocked dialog",
        &["dismiss dialog", "continue export"],
    );
    let task_id = task.task_id;
    fx.hub.start_task(&task_id, "sess-win").unwrap();
    fx.hub
        .update_step(
            &task_id,
            "sess-win",
            "step-1",
            StepState::Running,
            Some("waiting"),
        )
        .unwrap();
    let blocker = TaskBlocker {
        kind: BlockerKind::ExecutionError,
        reason: "modal dialog blocks export".to_string(),
        reference: Some("dialog-1".to_string()),
    };
    advance(&fx, 500);
    fx.hub
        .block_task(&task_id, "sess-win", blocker.clone())
        .unwrap();
    advance(&fx, 500);

    let grant = fx
        .hub
        .request_scene_jump(&task_id, "sess-phone", SceneScope::Desktop)
        .unwrap();
    assert_eq!(grant.jump_id, "jump-0001");
    let open = &grant.open_request;
    assert_eq!(open.open_request_id, "open-0001");
    assert_eq!(open.task_id, task_id);
    assert_eq!(open.blocker, blocker);
    assert_eq!(open.route.target_device, "win-pc");
    assert_eq!(open.route.target_instance, "win-agent");
    assert_eq!(open.route.target_session, "sess-win");
    assert_eq!(open.route.capability.capability_id, "aether.scene.desktop");
    assert_eq!(open.route.capability.scope, SceneScope::Desktop);
    assert_eq!(open.issued_at_ms, 2_000);
    assert_eq!(open.expires_at_ms, 62_000);
    assert!(open.note.contains("descriptor only"));
    assert!(
        !fx.hub
            .scene_jump(&grant.jump_id, "sess-phone")
            .unwrap()
            .returned
    );
    let events = fx.hub.audit_events();
    assert_eq!(count_audit(&events, "scene.jump_opened", Some(true)), 1);

    let action = SceneAction {
        description: "dismiss dialog".to_string(),
        step_updates: vec![StepPatch {
            step_id: "step-1".to_string(),
            state: StepState::Done,
            note: Some("dialog dismissed".to_string()),
        }],
        blocker_addressed: true,
    };
    let record = fx
        .hub
        .return_from_scene(&grant.jump_id, "sess-phone", action.clone())
        .unwrap();
    assert_eq!(record.jump_id, "jump-0001");
    assert_eq!(record.task_id, task_id);
    assert_eq!(record.actor_session, "sess-phone");
    assert_eq!(record.returned_at_ms, 2_000);
    assert_eq!(record.before.task_id, task_id);
    assert_eq!(record.before.state, HubTaskState::Blocked);
    assert_eq!(record.before.owner_device, "phone-1");
    assert_eq!(record.before.owner_instance, "phone-agent");
    assert_eq!(record.before.owner_session, "sess-phone");
    assert_eq!(record.before.target_device, "win-pc");
    assert_eq!(record.before.target_instance, "win-agent");
    assert_eq!(record.before.blocker.known(), Some(&blocker));
    assert_eq!(record.before.progress[0].state, StepState::Running);
    assert_eq!(record.after.task_id, task_id);
    assert_eq!(record.after.state, HubTaskState::Blocked);
    assert_eq!(record.after.target_device, "win-pc");
    assert_eq!(record.after.progress[0].state, StepState::Done);
    assert_eq!(
        record.after.progress[0].note.as_deref(),
        Some("dialog dismissed")
    );
    assert_eq!(record.after.blocker.known(), Some(&blocker));
    assert_eq!(record.blocker_preserved.known(), Some(&blocker));
    assert!(record.context_points_to_task);
    assert_eq!(record.action, action);

    let projection = fx.hub.project_task(&task_id).unwrap();
    assert_eq!(projection.state.known(), Some(&HubTaskState::Blocked));
    assert_eq!(projection.blocker.known(), Some(&blocker));
    assert_eq!(projection.updated_at_ms.known(), Some(&2_000));
    let steps = projection.steps.known().unwrap();
    assert_eq!(steps[0].state, StepState::Done);
    assert_eq!(steps[1].state, StepState::Pending);

    let returns = fx.hub.task_scene_returns(&task_id, "sess-phone").unwrap();
    assert_eq!(returns, vec![record.clone()]);
    let jump_view = fx.hub.scene_jump(&grant.jump_id, "sess-phone").unwrap();
    assert!(jump_view.returned);
    assert_eq!(jump_view.return_record, Some(record.clone()));
    assert_eq!(
        fx.hub
            .return_from_scene(&grant.jump_id, "sess-phone", action.clone()),
        Err(TaskHubError::SceneJumpAlreadyReturned {
            jump_id: "jump-0001".to_string()
        })
    );
    assert_eq!(
        fx.hub
            .return_from_scene("jump-9999", "sess-phone", action.clone()),
        Err(TaskHubError::SceneJumpNotFound {
            jump_id: "jump-9999".to_string()
        })
    );

    let grant2 = fx
        .hub
        .request_scene_jump(&task_id, "sess-phone", SceneScope::Terminal)
        .unwrap();
    assert_eq!(grant2.jump_id, "jump-0002");
    assert_eq!(
        grant2.open_request.route.capability.capability_id,
        "aether.scene.terminal"
    );
    let bad_action = SceneAction {
        description: "partial invalid patch".to_string(),
        step_updates: vec![
            StepPatch {
                step_id: "step-2".to_string(),
                state: StepState::Running,
                note: Some("should not apply".to_string()),
            },
            StepPatch {
                step_id: "step-999".to_string(),
                state: StepState::Done,
                note: None,
            },
        ],
        blocker_addressed: false,
    };
    assert_eq!(
        fx.hub
            .return_from_scene(&grant2.jump_id, "sess-phone", bad_action),
        Err(TaskHubError::StepNotFound {
            task_id: task_id.clone(),
            step_id: "step-999".to_string()
        })
    );
    assert!(
        !fx.hub
            .scene_jump(&grant2.jump_id, "sess-phone")
            .unwrap()
            .returned
    );
    let unchanged = fx.hub.project_task(&task_id).unwrap();
    assert_eq!(
        unchanged.steps.known().unwrap()[1].state,
        StepState::Pending
    );
    assert_eq!(unchanged.steps.known().unwrap()[1].note, None);
    assert_eq!(
        fx.hub
            .task_scene_returns(&task_id, "sess-phone")
            .unwrap()
            .len(),
        1
    );

    let valid_second = SceneAction {
        description: "run follow-up command".to_string(),
        step_updates: vec![StepPatch {
            step_id: "step-2".to_string(),
            state: StepState::Running,
            note: Some("started".to_string()),
        }],
        blocker_addressed: false,
    };
    let second_record = fx
        .hub
        .return_from_scene(&grant2.jump_id, "sess-phone", valid_second)
        .unwrap();
    assert_eq!(second_record.before.progress[1].state, StepState::Pending);
    assert_eq!(second_record.after.progress[1].state, StepState::Running);
    assert_eq!(second_record.after.state, HubTaskState::Blocked);
    assert!(second_record.blocker_preserved.known().is_some());
    assert_eq!(
        fx.hub
            .task_scene_returns(&task_id, "sess-phone")
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn task05_scene_jump_rejects_invalid_targets_and_unauthorized_devices() {
    let fx = setup_hub();
    let blocked = dispatch_from_phone(
        &fx,
        "scene-blocked",
        "win-pc",
        "win-agent",
        "Blocked task",
        &["step one"],
    );
    let blocked_id = blocked.task_id;
    fx.hub.start_task(&blocked_id, "sess-win").unwrap();
    let blocker = TaskBlocker {
        kind: BlockerKind::ExecutionError,
        reason: "window blocked".to_string(),
        reference: None,
    };
    fx.hub
        .block_task(&blocked_id, "sess-win", blocker.clone())
        .unwrap();
    let queued = dispatch_from_phone(
        &fx,
        "scene-queued",
        "win-pc",
        "win-agent",
        "Queued task",
        &["step one"],
    );

    assert_eq!(
        fx.hub
            .request_scene_jump(&queued.task_id, "sess-phone", SceneScope::Desktop),
        Err(TaskHubError::NoBlocker {
            task_id: queued.task_id.clone()
        })
    );
    assert_eq!(
        fx.hub.task_state(&queued.task_id).unwrap(),
        HubTaskState::Queued
    );
    assert_eq!(
        count_audit(&fx.hub.audit_events(), "scene.jump_rejected", Some(false)),
        1
    );

    fx.hub.set_device_online("win-pc", false).unwrap();
    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked_id, "sess-phone", SceneScope::Desktop),
        Err(TaskHubError::DeviceOffline {
            device_id: "win-pc".to_string()
        })
    );
    fx.hub.set_device_online("win-pc", true).unwrap();
    fx.hub.set_instance_online("win-agent", false).unwrap();
    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked_id, "sess-phone", SceneScope::Desktop),
        Err(TaskHubError::InstanceOffline {
            instance_id: "win-agent".to_string()
        })
    );
    fx.hub.set_instance_online("win-agent", true).unwrap();

    assert!(matches!(
        fx.hub.request_scene_jump(
            &blocked_id,
            "sess-phone",
            SceneScope::Files {
                path_prefix: "../escape".to_string()
            }
        ),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    assert!(matches!(
        fx.hub.request_scene_jump(
            &blocked_id,
            "sess-phone",
            SceneScope::Files {
                path_prefix: "   ".to_string()
            }
        ),
        Err(TaskHubError::InvalidRequest { .. })
    ));
    assert_eq!(
        count_audit(&fx.hub.audit_events(), "scene.jump_rejected", Some(false)),
        5
    );

    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked_id, "sess-tablet", SceneScope::Desktop),
        Err(TaskHubError::PermissionDenied {
            reason: "device tablet-1 has no scene access to device win-pc".to_string()
        })
    );
    let projection = fx.hub.project_task(&blocked_id).unwrap();
    assert_eq!(projection.state.known(), Some(&HubTaskState::Blocked));
    assert_eq!(projection.blocker.known(), Some(&blocker));

    fx.hub.grant_scene_access("tablet-1", "win-pc").unwrap();
    let grant = fx
        .hub
        .request_scene_jump(
            &blocked_id,
            "sess-tablet",
            SceneScope::Files {
                path_prefix: "C:/work/reports".to_string(),
            },
        )
        .unwrap();
    assert_eq!(grant.jump_id, "jump-0001");
    assert_eq!(grant.open_request.route.target_device, "win-pc");
    assert_eq!(
        grant.open_request.route.capability.capability_id,
        "aether.scene.files"
    );
    assert_eq!(
        grant.open_request.route.capability.scope,
        SceneScope::Files {
            path_prefix: "C:/work/reports".to_string()
        }
    );
    assert!(fx.hub.revoke_scene_access("tablet-1", "win-pc"));
    assert!(!fx.hub.revoke_scene_access("tablet-1", "win-pc"));
    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked_id, "sess-tablet", SceneScope::Desktop),
        Err(TaskHubError::PermissionDenied {
            reason: "device tablet-1 has no scene access to device win-pc".to_string()
        })
    );

    fx.hub.unregister_instance("win-agent").unwrap();
    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked_id, "sess-phone", SceneScope::Desktop),
        Err(TaskHubError::InstanceNotFound {
            instance_id: "win-agent".to_string()
        })
    );
    let still_blocked = fx.hub.project_task(&blocked_id).unwrap();
    assert_eq!(still_blocked.state.known(), Some(&HubTaskState::Blocked));
    assert_eq!(still_blocked.blocker.known(), Some(&blocker));
    assert!(count_audit(&fx.hub.audit_events(), "scene.jump_opened", Some(true)) == 1);
    assert!(count_audit(&fx.hub.audit_events(), "scene.jump_rejected", Some(false)) >= 8);
}

#[test]
fn fix1_m1_attach_authorization_and_participant_only_reads() {
    let fx = setup_hub();
    let task = dispatch_from_phone(
        &fx,
        "fix1-m1",
        "win-pc",
        "win-agent",
        "Guard task context",
        &["step one"],
    );
    let task_id = task.task_id;
    let before = fx.hub.project_task(&task_id).unwrap();
    assert_eq!(
        fx.hub.attach_task(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: format!("session sess-tablet is not authorized to attach to task {task_id}")
        })
    );
    assert_eq!(fx.hub.project_task(&task_id).unwrap(), before);
    assert_eq!(
        count_audit(&fx.hub.audit_events(), "task.attach_rejected", Some(false)),
        1
    );
    assert!(matches!(
        fx.hub
            .grant_task_participant(&task_id, "sess-tablet", "sess-tablet"),
        Err(TaskHubError::PermissionDenied { .. })
    ));
    assert_eq!(
        fx.hub.attach_task(&task_id, "sess-mac"),
        Err(TaskHubError::PermissionDenied {
            reason: format!("session sess-mac is not authorized to attach to task {task_id}")
        })
    );
    fx.hub
        .grant_task_participant(&task_id, "sess-phone", "sess-mac")
        .unwrap();
    let attached = fx.hub.attach_task(&task_id, "sess-mac").unwrap();
    assert!(!attached.already_attached);
    let denied = format!("session sess-tablet is not a participant of task {task_id}");
    assert_eq!(
        fx.hub.fetch_artifacts(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: denied.clone()
        })
    );
    assert_eq!(
        fx.hub.task_messages(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: denied.clone()
        })
    );
    assert_eq!(
        fx.hub.task_transitions(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: denied.clone()
        })
    );
    assert_eq!(
        fx.hub.rejected_late_receipts(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: denied.clone()
        })
    );
    assert_eq!(
        fx.hub.task_scene_returns(&task_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: denied.clone()
        })
    );
    assert!(!fx
        .hub
        .task_transitions(&task_id, "sess-mac")
        .unwrap()
        .is_empty());

    fx.hub
        .bind_session("sess-win-2", "win-agent", "peer-win-2")
        .unwrap();
    assert!(
        !fx.hub
            .attach_task(&task_id, "sess-win-2")
            .unwrap()
            .already_attached
    );
    fx.hub
        .bind_session("sess-phone-2", "phone-agent", "peer-phone-2")
        .unwrap();
    assert!(
        !fx.hub
            .attach_task(&task_id, "sess-phone-2")
            .unwrap()
            .already_attached
    );
    fx.hub
        .grant_task_participant(&task_id, "sess-win", "sess-tablet")
        .unwrap();
    assert!(
        !fx.hub
            .attach_task(&task_id, "sess-tablet")
            .unwrap()
            .already_attached
    );
    assert!(fx
        .hub
        .task_messages(&task_id, "sess-tablet")
        .unwrap()
        .is_empty());
}

#[test]
fn fix1_m2_approval_normalizes_whitespace_before_fingerprinting() {
    let (_now, clock) = logical_clock(1_000);
    let broker = ApprovalBroker::with_clock(clock);
    let mut input = approval_input(" req-padded ", 10_000, Some(2_000));
    input.device_id = "  win-pc  ".to_string();
    input.instance_id = "  win-agent  ".to_string();
    input.session_id = "  sess-win  ".to_string();
    input.action.action_type = "  file.write  ".to_string();
    input.action.target = "  C:/work/report.md  ".to_string();
    input.action.summary = "  Append line to report.md  ".to_string();
    input.impact = "  Modifies report.md on win-pc  ".to_string();
    let view = broker.request_approval(input).unwrap();
    assert_eq!(view.request_id, "req-padded");
    assert_eq!(view.device_id, "win-pc");
    assert_eq!(view.instance_id, "win-agent");
    assert_eq!(view.session_id, "sess-win");
    assert_eq!(view.action_type, "file.write");
    assert_eq!(view.action_target, "C:/work/report.md");
    assert_eq!(view.action_params_summary, "Append line to report.md");
    assert_eq!(view.impact, "Modifies report.md on win-pc");
    let ticket = broker
        .decide(
            "req-padded",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("clean request ticket");
    let live = matching_live();
    let receipt = broker
        .execute_approved_action("op-padded", &ticket, &live, |action| {
            assert_eq!(action.target, "C:/work/report.md");
            "clean-executed".to_string()
        })
        .unwrap();
    assert_eq!(receipt.result, "clean-executed");

    let mut padded_live = matching_live();
    padded_live.device_id = " win-pc ".to_string();
    padded_live.instance_id = " win-agent ".to_string();
    padded_live.session_id = " sess-win ".to_string();
    padded_live.action.target = " C:/work/report.md ".to_string();
    padded_live.action.action_type = " file.write ".to_string();
    padded_live.action.summary = " Append line to report.md ".to_string();
    broker
        .request_approval(approval_input("req-padded-live", 10_000, None))
        .unwrap();
    let ticket_live = broker
        .decide(
            "req-padded-live",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("padded live ticket");
    let live_receipt = broker
        .execute_approved_action("op-padded-live", &ticket_live, &padded_live, |action| {
            assert_eq!(action.action_type, "file.write");
            assert_eq!(action.summary, "Append line to report.md");
            "padded-live-executed".to_string()
        })
        .unwrap();
    assert_eq!(live_receipt.result, "padded-live-executed");

    broker
        .request_approval(approval_input("req-padded-target", 10_000, None))
        .unwrap();
    let target_ticket = broker
        .decide(
            "req-padded-target",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("target ticket");
    let mut wrong_live = matching_live();
    wrong_live.action.target = "C:/work/other.md".to_string();
    assert_eq!(
        broker.execute_approved_action("op-padded-target", &target_ticket, &wrong_live, |_| {
            "must-not-run".to_string()
        }),
        Err(TaskHubError::TargetMismatch {
            request_id: "req-padded-target".to_string()
        })
    );
    broker
        .request_approval(approval_input("req-padded-action", 10_000, None))
        .unwrap();
    let action_ticket = broker
        .decide(
            "req-padded-action",
            "approver-phone",
            ApprovalMode::ApproveOnce,
            ConfirmationChannel::PhysicalConfirm,
        )
        .unwrap()
        .ticket
        .expect("action ticket");
    let mut changed_params = matching_live();
    changed_params.action.params = json!({
        "path": "C:/work/report.md",
        "mode": "append",
        "content": "y",
    });
    assert_eq!(
        broker.execute_approved_action("op-padded-action", &action_ticket, &changed_params, |_| {
            "must-not-run".to_string()
        }),
        Err(TaskHubError::ActionMismatch {
            request_id: "req-padded-action".to_string()
        })
    );
}

#[test]
fn fix1_m3_scene_return_and_query_require_authorized_session_and_unexpired_grant() {
    let fx = setup_hub();
    let task = dispatch_from_phone(
        &fx,
        "fix1-m3",
        "win-pc",
        "win-agent",
        "Blocked scene task",
        &["step one"],
    );
    let task_id = task.task_id;
    fx.hub.start_task(&task_id, "sess-win").unwrap();
    fx.hub
        .block_task(
            &task_id,
            "sess-win",
            TaskBlocker {
                kind: BlockerKind::ExecutionError,
                reason: "blocked".to_string(),
                reference: None,
            },
        )
        .unwrap();
    let grant = fx
        .hub
        .request_scene_jump(&task_id, "sess-phone", SceneScope::Desktop)
        .unwrap();
    let action = SceneAction {
        description: "resolve".to_string(),
        step_updates: vec![StepPatch {
            step_id: "step-1".to_string(),
            state: StepState::Done,
            note: Some("done".to_string()),
        }],
        blocker_addressed: true,
    };
    assert_eq!(
        fx.hub
            .return_from_scene(&grant.jump_id, "sess-tablet", action.clone()),
        Err(TaskHubError::PermissionDenied {
            reason: format!(
                "session sess-tablet is not authorized to return jump {}",
                grant.jump_id
            )
        })
    );
    assert_eq!(
        fx.hub.scene_jump(&grant.jump_id, "sess-tablet"),
        Err(TaskHubError::PermissionDenied {
            reason: format!(
                "session sess-tablet is not authorized to query jump {}",
                grant.jump_id
            )
        })
    );
    assert_eq!(
        count_audit(&fx.hub.audit_events(), "scene.return_rejected", Some(false)),
        1
    );
    assert_eq!(
        count_audit(
            &fx.hub.audit_events(),
            "scene.jump_query_rejected",
            Some(false)
        ),
        1
    );
    assert!(
        !fx.hub
            .scene_jump(&grant.jump_id, "sess-phone")
            .unwrap()
            .returned
    );
    let before = fx.hub.project_task(&task_id).unwrap();
    advance(&fx, 60_000);
    assert_eq!(
        fx.hub
            .return_from_scene(&grant.jump_id, "sess-phone", action),
        Err(TaskHubError::SceneJumpExpired {
            jump_id: grant.jump_id.clone()
        })
    );
    assert_eq!(fx.hub.project_task(&task_id).unwrap(), before);
    assert!(
        !fx.hub
            .scene_jump(&grant.jump_id, "sess-phone")
            .unwrap()
            .returned
    );
    assert!(fx
        .hub
        .task_scene_returns(&task_id, "sess-phone")
        .unwrap()
        .is_empty());
    assert!(count_audit(&fx.hub.audit_events(), "scene.return_rejected", Some(false)) >= 2);
}

#[test]
fn fix1_m4_scene_return_rejected_after_cancel_without_mutation() {
    let fx = setup_hub();
    let task = dispatch_from_phone(
        &fx,
        "fix1-m4",
        "win-pc",
        "win-agent",
        "Cancelled scene task",
        &["step one"],
    );
    let task_id = task.task_id;
    fx.hub.start_task(&task_id, "sess-win").unwrap();
    fx.hub
        .block_task(
            &task_id,
            "sess-win",
            TaskBlocker {
                kind: BlockerKind::ExecutionError,
                reason: "blocked".to_string(),
                reference: None,
            },
        )
        .unwrap();
    let grant = fx
        .hub
        .request_scene_jump(&task_id, "sess-phone", SceneScope::Desktop)
        .unwrap();
    let action = SceneAction {
        description: "late return".to_string(),
        step_updates: vec![StepPatch {
            step_id: "step-1".to_string(),
            state: StepState::Done,
            note: Some("should not apply".to_string()),
        }],
        blocker_addressed: false,
    };
    let requested = fx.hub.cancel_task(&task_id, "sess-phone").unwrap();
    assert_eq!(requested.state, HubTaskState::CancelRequested);
    let after_cancel_request = fx.hub.project_task(&task_id).unwrap();
    assert_eq!(
        fx.hub
            .return_from_scene(&grant.jump_id, "sess-phone", action.clone()),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: task_id.clone(),
            attempted: HubTaskState::Blocked
        })
    );
    assert_eq!(fx.hub.project_task(&task_id).unwrap(), after_cancel_request);
    assert!(
        !fx.hub
            .scene_jump(&grant.jump_id, "sess-phone")
            .unwrap()
            .returned
    );
    let confirmed = fx.hub.confirm_cancel(&task_id, "sess-win").unwrap();
    assert_eq!(confirmed.state, HubTaskState::Cancelled);
    let after_confirm = fx.hub.project_task(&task_id).unwrap();
    assert_eq!(
        fx.hub
            .return_from_scene(&grant.jump_id, "sess-phone", action),
        Err(TaskHubError::LateReceiptAfterCancel {
            task_id: task_id.clone(),
            attempted: HubTaskState::Blocked
        })
    );
    assert_eq!(fx.hub.project_task(&task_id).unwrap(), after_confirm);
    assert!(
        !fx.hub
            .scene_jump(&grant.jump_id, "sess-phone")
            .unwrap()
            .returned
    );
    assert!(fx
        .hub
        .task_scene_returns(&task_id, "sess-phone")
        .unwrap()
        .is_empty());
    let late = fx
        .hub
        .rejected_late_receipts(&task_id, "sess-phone")
        .unwrap();
    assert_eq!(late.len(), 2);
    assert!(late
        .iter()
        .all(|entry| entry.kind == LateReceiptKind::StepUpdate));
    assert!(late
        .iter()
        .all(|entry| entry.attempted_state == Some(HubTaskState::Blocked)));
    assert_eq!(
        count_audit(
            &fx.hub.audit_events(),
            "task.late_receipt_rejected",
            Some(false)
        ),
        2
    );
}

#[test]
fn fix1_m5_external_missing_nested_timestamps_are_unknown_and_partial() {
    let fx = setup_hub();
    let id = fx
        .hub
        .import_external_task(
            r#"{
                "task_id":"ext-nested-missing",
                "state":"succeeded",
                "source_device":"phone-1",
                "source_instance":"phone-agent",
                "target_device":"win-pc",
                "target_instance":"win-agent",
                "instruction_summary":"legacy task",
                "updated_at_ms":5000,
                "steps":[{"step_id":"s1","title":"do work","state":"done"}],
                "result":{"summary":"done"}
            }"#,
        )
        .unwrap();
    assert_eq!(id, "ext-nested-missing");
    let projection = fx.hub.project_task(&id).unwrap();
    let steps = projection.steps.known().expect("steps known");
    assert_eq!(
        steps[0].updated_at_ms.unknown_reason(),
        Some("missing field: steps[0].updated_at_ms")
    );
    let result = projection.result.known().expect("result known");
    assert_eq!(
        result.completed_at_ms.unknown_reason(),
        Some("missing field: result.completed_at_ms")
    );
    assert_eq!(projection.updated_at_ms.known(), Some(&5_000));
    match projection.integrity {
        TaskIntegrity::Partial {
            reason,
            missing_fields,
        } => {
            assert!(missing_fields.contains(&"steps[0].updated_at_ms".to_string()));
            assert!(missing_fields.contains(&"result.completed_at_ms".to_string()));
            assert!(missing_fields.contains(&"blocker".to_string()));
            assert!(reason.contains("steps[0].updated_at_ms"));
            assert!(reason.contains("result.completed_at_ms"));
        }
        other => panic!("expected Partial integrity, got {other:?}"),
    }

    let invalid_ts_id = fx
        .hub
        .import_external_task(
            r#"{
                "task_id":"ext-nested-invalid-ts",
                "state":"succeeded",
                "source_device":"phone-1",
                "source_instance":"phone-agent",
                "target_device":"win-pc",
                "target_instance":"win-agent",
                "instruction_summary":"legacy task",
                "updated_at_ms":5000,
                "steps":[{"step_id":"s1","title":"do work","state":"done","updated_at_ms":"oops"}],
                "blocker":{"kind":"other","reason":"legacy"},
                "result":{"summary":"done","completed_at_ms":"oops"}
            }"#,
        )
        .unwrap();
    let invalid_projection = fx.hub.project_task(&invalid_ts_id).unwrap();
    assert!(invalid_projection.steps.known().unwrap()[0]
        .updated_at_ms
        .unknown_reason()
        .is_some_and(|reason| reason.contains("invalid field: steps[0].updated_at_ms")));
    assert!(invalid_projection
        .result
        .known()
        .unwrap()
        .completed_at_ms
        .unknown_reason()
        .is_some_and(|reason| reason.contains("invalid field: result.completed_at_ms")));
    match invalid_projection.integrity {
        TaskIntegrity::Partial { missing_fields, .. } => {
            assert!(missing_fields.contains(&"steps[0].updated_at_ms".to_string()));
            assert!(missing_fields.contains(&"result.completed_at_ms".to_string()));
        }
        other => panic!("expected Partial integrity, got {other:?}"),
    }

    let valid_id = fx
        .hub
        .import_external_task(
            r#"{
                "task_id":"ext-nested-valid",
                "state":"succeeded",
                "source_device":"phone-1",
                "source_instance":"phone-agent",
                "target_device":"win-pc",
                "target_instance":"win-agent",
                "instruction_summary":"legacy task",
                "updated_at_ms":6000,
                "cancel_requested":false,
                "steps":[{"step_id":"s1","title":"do work","state":"done","updated_at_ms":5500}],
                "blocker":{"kind":"other","reason":"legacy"},
                "result":{"summary":"done","completed_at_ms":5600}
            }"#,
        )
        .unwrap();
    let valid_projection = fx.hub.project_task(&valid_id).unwrap();
    assert_eq!(valid_projection.integrity, TaskIntegrity::Valid);
    assert_eq!(
        valid_projection.steps.known().unwrap()[0]
            .updated_at_ms
            .known(),
        Some(&5_500)
    );
    assert_eq!(
        valid_projection
            .result
            .known()
            .unwrap()
            .completed_at_ms
            .known(),
        Some(&5_600)
    );
}

#[test]
fn fix1_m1_corrupt_prefix_import_rejected_and_overview_ids_unique() {
    let fx = setup_hub();
    let corrupt_id = fx.hub.import_external_task("{not-json").unwrap();
    assert_eq!(corrupt_id, "corrupt:corrupt-0001");
    assert_eq!(
        fx.hub
            .import_external_task(r#"{"task_id":"corrupt:corrupt-0001","state":"queued"}"#),
        Err(TaskHubError::InvalidRequest {
            reason: "task_id must not start with reserved prefix 'corrupt:'".to_string()
        })
    );
    assert_eq!(
        fx.hub
            .import_external_task(r#"{"task_id":"  corrupt:custom  ","state":"queued"}"#),
        Err(TaskHubError::InvalidRequest {
            reason: "task_id must not start with reserved prefix 'corrupt:'".to_string()
        })
    );
    let overview = fx.hub.list_overview(&TaskOverviewQuery::default()).unwrap();
    assert_eq!(overview.total_registered, 1);
    let ids: Vec<&str> = overview
        .entries
        .iter()
        .map(|entry| entry.task_id.as_str())
        .collect();
    assert_eq!(ids, vec!["corrupt:corrupt-0001"]);
    assert!(matches!(
        overview.entries[0].integrity,
        TaskIntegrity::Corrupt { .. }
    ));
    assert_eq!(
        count_audit(
            &fx.hub.audit_events(),
            "task.external_import_rejected",
            Some(false)
        ),
        2
    );
}

#[test]
fn fix1_m2_scene_jump_authorization_checked_before_task_state() {
    let fx = setup_hub();
    let queued = dispatch_from_phone(
        &fx,
        "fix1-m2-queued",
        "win-pc",
        "win-agent",
        "Queued task",
        &["step one"],
    );
    assert_eq!(
        fx.hub
            .request_scene_jump(&queued.task_id, "sess-tablet", SceneScope::Desktop),
        Err(TaskHubError::PermissionDenied {
            reason: "device tablet-1 has no scene access to device win-pc".to_string()
        })
    );
    let blocked = dispatch_from_phone(
        &fx,
        "fix1-m2-blocked",
        "win-pc",
        "win-agent",
        "Blocked task",
        &["step one"],
    );
    fx.hub.start_task(&blocked.task_id, "sess-win").unwrap();
    fx.hub
        .block_task(
            &blocked.task_id,
            "sess-win",
            TaskBlocker {
                kind: BlockerKind::ExecutionError,
                reason: "blocked".to_string(),
                reference: None,
            },
        )
        .unwrap();
    fx.hub.set_device_online("win-pc", false).unwrap();
    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked.task_id, "sess-tablet", SceneScope::Desktop),
        Err(TaskHubError::PermissionDenied {
            reason: "device tablet-1 has no scene access to device win-pc".to_string()
        })
    );
    assert_eq!(
        fx.hub
            .request_scene_jump(&blocked.task_id, "sess-phone", SceneScope::Desktop),
        Err(TaskHubError::DeviceOffline {
            device_id: "win-pc".to_string()
        })
    );
    assert_eq!(
        count_audit(&fx.hub.audit_events(), "scene.jump_rejected", Some(false)),
        3
    );
}

#[test]
fn fix1_m3_dispatch_idempotency_scoped_to_source_and_visible_on_replay() {
    let fx = setup_hub();
    let phone = dispatch_from_phone(
        &fx,
        "shared-key",
        "win-pc",
        "win-agent",
        "Phone task",
        &["step one"],
    );
    assert_eq!(phone.task_id, "task-0001");
    let mac = fx
        .hub
        .dispatch_task(DispatchRequest {
            idempotency_key: "shared-key".to_string(),
            source_session: "sess-mac".to_string(),
            target_device: "win-pc".to_string(),
            target_instance: "win-agent".to_string(),
            instruction_summary: "Mac task".to_string(),
            steps: vec!["mac step".to_string()],
        })
        .unwrap();
    assert!(!mac.reused);
    assert_eq!(mac.task_id, "task-0002");
    let mac_replay = fx
        .hub
        .dispatch_task(DispatchRequest {
            idempotency_key: "shared-key".to_string(),
            source_session: "sess-mac".to_string(),
            target_device: "win-pc".to_string(),
            target_instance: "win-agent".to_string(),
            instruction_summary: "Mac task".to_string(),
            steps: vec!["mac step".to_string()],
        })
        .unwrap();
    assert!(mac_replay.reused);
    assert_eq!(mac_replay.task_id, "task-0002");
    assert_eq!(
        fx.hub.dispatch_task(DispatchRequest {
            idempotency_key: "shared-key".to_string(),
            source_session: "sess-mac".to_string(),
            target_device: "win-pc".to_string(),
            target_instance: "win-agent".to_string(),
            instruction_summary: "Mac changed".to_string(),
            steps: vec!["mac step".to_string()],
        }),
        Err(TaskHubError::IdempotencyConflict {
            idempotency_key: "shared-key".to_string()
        })
    );
    assert_eq!(
        fx.hub.dispatch_task(DispatchRequest {
            idempotency_key: "shared-key".to_string(),
            source_session: "sess-phone".to_string(),
            target_device: "win-pc".to_string(),
            target_instance: "win-agent".to_string(),
            instruction_summary: "Phone changed".to_string(),
            steps: vec!["step one".to_string()],
        }),
        Err(TaskHubError::IdempotencyConflict {
            idempotency_key: "shared-key".to_string()
        })
    );

    fx.hub
        .bind_session("sess-phone-2", "phone-agent", "peer-phone-2")
        .unwrap();
    let replay_other_session = fx.hub.dispatch_task(DispatchRequest {
        idempotency_key: "shared-key".to_string(),
        source_session: "sess-phone-2".to_string(),
        target_device: "win-pc".to_string(),
        target_instance: "win-agent".to_string(),
        instruction_summary: "Phone task".to_string(),
        steps: vec!["step one".to_string()],
    });
    assert_eq!(
        replay_other_session,
        Err(TaskHubError::PermissionDenied {
            reason: format!(
                "session sess-phone-2 is not a participant of task {}",
                phone.task_id
            )
        })
    );
    assert_eq!(
        count_audit(
            &fx.hub.audit_events(),
            "task.dispatch_replay_rejected",
            Some(false)
        ),
        1
    );
    fx.hub
        .grant_task_participant(&phone.task_id, "sess-phone", "sess-phone-2")
        .unwrap();
    fx.hub.attach_task(&phone.task_id, "sess-phone-2").unwrap();
    let replay_after_attach = fx.hub.dispatch_task(DispatchRequest {
        idempotency_key: "shared-key".to_string(),
        source_session: "sess-phone-2".to_string(),
        target_device: "win-pc".to_string(),
        target_instance: "win-agent".to_string(),
        instruction_summary: "Phone task".to_string(),
        steps: vec!["step one".to_string()],
    });
    let replay_outcome = replay_after_attach.unwrap();
    assert!(replay_outcome.reused);
    assert_eq!(replay_outcome.task_id, phone.task_id);
}

#[test]
fn fix1_m4_mixed_approve_and_deny_race_has_single_terminal_state() {
    for round in 0..8 {
        let (_now, clock) = logical_clock(10_000);
        let broker = Arc::new(ApprovalBroker::with_clock(clock));
        let request_id = format!("req-mixed-{round}");
        broker
            .request_approval(approval_input(&request_id, 10_000, None))
            .unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let broker_a = Arc::clone(&broker);
        let barrier_a = Arc::clone(&barrier);
        let request_a = request_id.clone();
        let handle_a = thread::spawn(move || {
            barrier_a.wait();
            broker_a.decide(
                &request_a,
                "approver-approve",
                ApprovalMode::ApproveOnce,
                ConfirmationChannel::PhysicalConfirm,
            )
        });
        let broker_d = Arc::clone(&broker);
        let barrier_d = Arc::clone(&barrier);
        let request_d = request_id.clone();
        let handle_d = thread::spawn(move || {
            barrier_d.wait();
            broker_d.decide(
                &request_d,
                "approver-deny",
                ApprovalMode::Deny,
                ConfirmationChannel::PhysicalConfirm,
            )
        });
        let outcomes = vec![
            handle_a.join().expect("approve thread should not panic"),
            handle_d.join().expect("deny thread should not panic"),
        ]
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .expect("both decisions should return Ok");
        assert_eq!(
            outcomes.iter().filter(|entry| entry.newly_decided).count(),
            1
        );
        let winner = outcomes
            .iter()
            .find(|entry| entry.newly_decided)
            .expect("exactly one winner");
        let view = broker.query_approval(&request_id).unwrap();
        assert_eq!(view.state, winner.state);
        assert!(matches!(
            view.state,
            ApprovalState::Approved | ApprovalState::Denied
        ));
        let tickets: Vec<_> = outcomes
            .iter()
            .filter_map(|entry| entry.ticket.as_ref())
            .collect();
        if view.state == ApprovalState::Approved {
            assert_eq!(tickets.len(), 1);
            let executions = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&executions);
            let live = matching_live();
            let receipt = broker
                .execute_approved_action(
                    &format!("op-mixed-{round}"),
                    tickets[0],
                    &live,
                    move |_| {
                        counter.fetch_add(1, Ordering::SeqCst);
                        "executed".to_string()
                    },
                )
                .unwrap();
            assert_eq!(executions.load(Ordering::SeqCst), 1);
            assert_eq!(receipt.state, ApprovalState::Consumed);
        } else {
            assert!(tickets.is_empty());
            assert_eq!(
                broker.query_execution_by_request(&request_id),
                Err(TaskHubError::RequestHasNoExecution {
                    request_id: request_id.clone()
                })
            );
        }
        let decided_audit = broker
            .audit_events()
            .into_iter()
            .filter(|event| event.action == "approval.decided")
            .count();
        assert_eq!(decided_audit, 1);
    }
}
