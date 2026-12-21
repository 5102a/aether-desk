use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_core::agent_hub::sessions::{
    default_instance_id, default_session_id, ActionStatus, HubSessionRegistry, InstanceState,
    NewTaskAction, RecoveryReport, RunState, SessionErrorCode, SessionExecutor, SessionSelector,
    SessionSnapshotEnvelope, SessionState, TaskState, UnknownActionResolution,
    SESSION_SNAPSHOT_FILE, SESSION_STATE_SCHEMA_VERSION,
};
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::DeskAppConfig;
use aether_core::audit::{sha256_hex, AuditLogger};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "aether-hub-sessions-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Default)]
struct CountingExecutor {
    runs: Mutex<Vec<(String, String, String)>>,
}

impl CountingExecutor {
    fn count(&self) -> usize {
        self.runs.lock().expect("executor lock").len()
    }

    fn run_ids(&self) -> Vec<String> {
        self.runs
            .lock()
            .expect("executor lock")
            .iter()
            .map(|(_, _, run_id)| run_id.clone())
            .collect()
    }
}

impl SessionExecutor for CountingExecutor {
    fn start_run(&self, endpoint_id: &str, session_id: &str, run_id: &str) -> Result<(), String> {
        self.runs.lock().expect("executor lock").push((
            endpoint_id.to_string(),
            session_id.to_string(),
            run_id.to_string(),
        ));
        Ok(())
    }
}

#[derive(Default)]
struct FailingExecutor {
    calls: Mutex<usize>,
}

impl FailingExecutor {
    fn calls(&self) -> usize {
        *self.calls.lock().expect("executor lock")
    }
}

impl SessionExecutor for FailingExecutor {
    fn start_run(
        &self,
        _endpoint_id: &str,
        _session_id: &str,
        _run_id: &str,
    ) -> Result<(), String> {
        *self.calls.lock().expect("executor lock") += 1;
        Err("synthetic executor failure".to_string())
    }
}

#[test]
fn session01_unspecified_messages_share_default_context_and_survive_lifecycle_events() {
    let mut reg = HubSessionRegistry::new();
    let host = reg.pair_endpoint("local", "Host-1", "Host One").unwrap();
    assert_eq!(host.endpoint_id, "host-1");
    assert_eq!(host.default_instance_id, default_instance_id("host-1"));
    assert_eq!(host.default_session_id, default_session_id("host-1"));
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    reg.pair_endpoint("local", "tablet-1", "Tablet").unwrap();

    let r1 = reg
        .send_message_from_connection(
            "phone-1",
            Some("conn-phone-a"),
            "host-1",
            None,
            "first message",
        )
        .unwrap();
    let r2 = reg
        .send_message_from_connection(
            "tablet-1",
            Some("conn-tablet-b"),
            "host-1",
            None,
            "second message",
        )
        .unwrap();
    assert!(r1.routed_to_default);
    assert!(r2.routed_to_default);
    assert_eq!(r1.session_id, default_session_id("host-1"));
    assert_eq!(r2.session_id, r1.session_id);
    assert_eq!(r1.instance_id, default_instance_id("host-1"));
    assert_eq!(r2.history_len, 2);

    let default_session = reg.get_session(&default_session_id("host-1")).unwrap();
    assert_eq!(default_session.messages.len(), 2);
    assert_eq!(default_session.messages[0].from_peer, "phone-1");
    assert_eq!(
        default_session.messages[0].connection_id.as_deref(),
        Some("conn-phone-a")
    );
    assert_eq!(default_session.messages[1].from_peer, "tablet-1");
    assert_eq!(default_session.messages[1].body, "second message");
    assert_eq!(reg.list_sessions("host-1").unwrap().len(), 1);
    assert_eq!(reg.list_instances("host-1").unwrap().len(), 1);

    let r3 = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Default),
            "third",
        )
        .unwrap();
    let r4 = reg
        .send_message(
            "local",
            "host-1",
            Some(&SessionSelector::Instance {
                id: default_instance_id("host-1"),
            }),
            "fourth",
        )
        .unwrap();
    assert_eq!(r3.session_id, r1.session_id);
    assert_eq!(r4.session_id, r1.session_id);
    assert_eq!(r4.history_len, 4);

    reg.handle_idle_timeout("host-1").unwrap();
    reg.handle_ui_closed("host-1").unwrap();
    reg.disconnect_endpoint("host-1").unwrap();
    reg.reconnect_endpoint("host-1").unwrap();
    let inst = reg.get_instance(&default_instance_id("host-1")).unwrap();
    assert_eq!(inst.state, InstanceState::Active);
    assert!(inst.is_default);
    let sess = reg.get_session(&default_session_id("host-1")).unwrap();
    assert_eq!(sess.messages.len(), 4);
    assert_eq!(sess.state, SessionState::Active);

    let r5 = reg
        .send_message("phone-1", "host-1", None, "fifth")
        .unwrap();
    assert_eq!(r5.session_id, r1.session_id);
    assert_eq!(r5.history_len, 5);

    let again = reg.pair_endpoint("local", "host-1", "Host One").unwrap();
    assert_eq!(again.default_instance_id, default_instance_id("host-1"));
    assert_eq!(
        reg.get_session(&default_session_id("host-1"))
            .unwrap()
            .messages
            .len(),
        5
    );
    assert_eq!(
        reg.list_instances("host-1")
            .unwrap()
            .iter()
            .filter(|i| i.is_default)
            .count(),
        1
    );
}

#[test]
fn session02_primary_instance_and_default_session_delete_requests_are_rejected() {
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    reg.send_message("phone-1", "host-1", None, "keep me")
        .unwrap();
    let default_inst = default_instance_id("host-1");
    let default_sess = default_session_id("host-1");

    for actor in ["local", "phone-1", "gui", "cli", "sdk"] {
        let err = reg.stop_instance(actor, &default_inst).unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::PrimaryInstanceProtected,
            "stop actor {actor}"
        );
        let err = reg.remove_instance(actor, &default_inst).unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::PrimaryInstanceProtected,
            "remove actor {actor}"
        );
        let err = reg
            .remove_session(actor, "host-1", &default_sess)
            .unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::PrimarySessionProtected,
            "remove session actor {actor}"
        );
    }
    let inst = reg.get_instance(&default_inst).unwrap();
    assert_eq!(inst.state, InstanceState::Active);
    assert!(inst.is_default);
    let sess = reg.get_session(&default_sess).unwrap();
    assert_eq!(sess.state, SessionState::Active);
    assert_eq!(sess.messages.len(), 1);

    let denied: Vec<_> = reg
        .audit_entries()
        .iter()
        .filter(|e| {
            !e.allowed
                && matches!(
                    e.action.as_str(),
                    "instance.stop" | "instance.remove" | "session.remove"
                )
        })
        .collect();
    assert_eq!(denied.len(), 15);
    assert!(denied.iter().all(|e| e.detail.contains("PROTECTED")));

    let child = reg
        .create_child_instance("local", "host-1", "worker")
        .unwrap();
    reg.send_message(
        "phone-1",
        "host-1",
        Some(&SessionSelector::Instance {
            id: child.id.clone(),
        }),
        "child task",
    )
    .unwrap();
    reg.remove_instance("local", &child.id).unwrap();
    assert_eq!(
        reg.get_instance(&child.id).unwrap().state,
        InstanceState::Removed
    );
    let receipt = reg
        .send_message("phone-1", "host-1", None, "after child removal")
        .unwrap();
    assert_eq!(receipt.session_id, default_sess);
    assert_eq!(receipt.history_len, 2);
    assert_eq!(
        reg.get_session(&default_sess).unwrap().messages[0].body,
        "keep me"
    );
    assert_eq!(
        reg.get_session(&default_sess).unwrap().messages[1].body,
        "after child removal"
    );
    assert_eq!(
        reg.get_instance(&default_inst).unwrap().state,
        InstanceState::Active
    );
}

#[test]
fn session02_revocation_and_unpairing_block_traffic_and_reauth_restores_default() {
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    let default_sess = default_session_id("host-1");
    let child = reg
        .create_child_instance("local", "host-1", "worker")
        .unwrap();
    reg.send_message("phone-1", "host-1", None, "before revoke")
        .unwrap();

    let rec = reg
        .revoke_endpoint("local", "host-1", "lost device")
        .unwrap();
    assert!(rec.revoked);
    let err = reg
        .send_message("phone-1", "host-1", None, "must be rejected")
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::EndpointRevoked);
    let err = reg
        .send_message("host-1", "phone-1", None, "outbound")
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::EndpointRevoked);
    let err = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: child.id.clone(),
            }),
            "child",
        )
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::EndpointRevoked);
    let err = reg
        .new_session("local", "host-1", None, Some("prompt"))
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::EndpointRevoked);
    let err = reg
        .create_child_instance("local", "host-1", "another")
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::EndpointRevoked);

    assert_eq!(reg.get_session(&default_sess).unwrap().messages.len(), 1);
    assert_eq!(
        reg.get_session(&child.default_session_id)
            .unwrap()
            .messages
            .len(),
        0
    );
    assert_eq!(
        reg.remove_instance("phone-1", &default_instance_id("host-1"))
            .unwrap_err()
            .code,
        SessionErrorCode::PrimaryInstanceProtected
    );
    assert!(reg.audit_entries().iter().any(|e| !e.allowed
        && e.action == "message.send"
        && e.detail.contains("ENDPOINT_REVOKED")));

    let rec = reg.authorize_endpoint("local", "host-1").unwrap();
    assert!(!rec.revoked && rec.paired);
    let receipt = reg
        .send_message("phone-1", "host-1", None, "after reauth")
        .unwrap();
    assert_eq!(receipt.session_id, default_sess);
    assert_eq!(receipt.history_len, 2);
    assert_eq!(
        reg.get_session(&default_sess).unwrap().messages[0].body,
        "before revoke"
    );
    assert_eq!(
        reg.get_session(&default_sess).unwrap().messages[1].body,
        "after reauth"
    );

    reg.unpair_endpoint("local", "phone-1", "unpaired").unwrap();
    let err = reg
        .send_message("phone-1", "host-1", None, "from unpaired")
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::Unauthorized);
    let err = reg
        .send_message("host-1", "phone-1", None, "to unpaired")
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::EndpointNotPaired);
    assert_eq!(
        reg.get_session(&default_session_id("phone-1"))
            .unwrap()
            .state,
        SessionState::Active
    );

    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    let receipt = reg
        .send_message("phone-1", "host-1", None, "after repair")
        .unwrap();
    assert_eq!(receipt.history_len, 3);
}

#[test]
fn session02_revoked_and_unpaired_endpoints_cannot_self_restore_authorization() {
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    reg.pair_endpoint("new-host", "new-host", "New Host")
        .unwrap();
    let err = reg
        .pair_endpoint("new-host", "new-host", "New Host")
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::Unauthorized);

    reg.send_message("phone-1", "host-1", None, "before revoke")
        .unwrap();
    let host_session = default_session_id("host-1");

    reg.revoke_endpoint("local", "host-1", "lost").unwrap();
    let before = reg.get_endpoint("host-1").unwrap().clone();
    assert!(before.revoked && before.paired);
    for (actor, path) in [("host-1", "self"), ("phone-1", "remote")] {
        let err = reg.authorize_endpoint(actor, "host-1").unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::Unauthorized,
            "authorize revoked {path}"
        );
        let err = reg.pair_endpoint(actor, "host-1", "Host").unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::Unauthorized,
            "pair revoked {path}"
        );
    }
    let still = reg.get_endpoint("host-1").unwrap().clone();
    assert!(still.revoked && still.paired);
    assert_eq!(still.updated_at_unix, before.updated_at_unix);
    assert_eq!(reg.get_session(&host_session).unwrap().messages.len(), 1);
    assert_eq!(
        reg.send_message("phone-1", "host-1", None, "blocked")
            .unwrap_err()
            .code,
        SessionErrorCode::EndpointRevoked
    );
    assert_eq!(
        reg.new_session("local", "host-1", None, Some("blocked"))
            .unwrap_err()
            .code,
        SessionErrorCode::EndpointRevoked
    );
    let denied_restore = reg
        .audit_entries()
        .iter()
        .filter(|e| {
            !e.allowed
                && (e.action == "endpoint.authorize" || e.action == "endpoint.pair")
                && e.detail.contains("UNAUTHORIZED")
        })
        .count();
    assert!(
        denied_restore >= 5,
        "expected denied restore audits, got {denied_restore}"
    );

    let restored = reg.authorize_endpoint("local", "host-1").unwrap();
    assert!(restored.paired && !restored.revoked);
    let receipt = reg
        .send_message("phone-1", "host-1", None, "after restore")
        .unwrap();
    assert_eq!(receipt.session_id, host_session);
    assert_eq!(receipt.history_len, 2);

    reg.unpair_endpoint("local", "phone-1", "unpaired").unwrap();
    let before = reg.get_endpoint("phone-1").unwrap().clone();
    assert!(!before.paired && !before.revoked);
    for (actor, path) in [("phone-1", "self"), ("host-1", "remote")] {
        let err = reg.authorize_endpoint(actor, "phone-1").unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::Unauthorized,
            "authorize unpaired {path}"
        );
        let err = reg.pair_endpoint(actor, "phone-1", "Phone").unwrap_err();
        assert_eq!(
            err.code,
            SessionErrorCode::Unauthorized,
            "pair unpaired {path}"
        );
    }
    let still = reg.get_endpoint("phone-1").unwrap().clone();
    assert!(!still.paired && !still.revoked);
    assert_eq!(still.updated_at_unix, before.updated_at_unix);
    assert_eq!(
        reg.send_message("phone-1", "host-1", None, "blocked")
            .unwrap_err()
            .code,
        SessionErrorCode::Unauthorized
    );
    assert_eq!(
        reg.send_message("host-1", "phone-1", None, "blocked")
            .unwrap_err()
            .code,
        SessionErrorCode::EndpointNotPaired
    );
    assert_eq!(
        reg.new_session("local", "phone-1", None, Some("blocked"))
            .unwrap_err()
            .code,
        SessionErrorCode::EndpointNotPaired
    );
    let denied_unpaired = reg
        .audit_entries()
        .iter()
        .filter(|e| {
            !e.allowed
                && (e.action == "endpoint.authorize" || e.action == "endpoint.pair")
                && e.detail.contains("UNAUTHORIZED")
                && e.endpoint_id.as_deref() == Some("phone-1")
        })
        .count();
    assert!(
        denied_unpaired >= 4,
        "expected denied unpaired restore audits, got {denied_unpaired}"
    );

    let repaired = reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    assert!(repaired.paired && !repaired.revoked);
    let receipt = reg
        .send_message("phone-1", "host-1", None, "after repair")
        .unwrap();
    assert_eq!(receipt.history_len, 3);
}

#[test]
fn session03_child_instances_are_isolated_and_removal_targets_only_one() {
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    let default_inst = default_instance_id("host-1");
    let default_sess = default_session_id("host-1");
    let alpha = reg
        .create_child_instance("local", "host-1", "alpha")
        .unwrap();
    let beta = reg
        .create_child_instance("local", "host-1", "beta")
        .unwrap();
    assert_ne!(alpha.id, beta.id);
    assert_ne!(alpha.default_session_id, beta.default_session_id);
    assert_eq!(alpha.parent_id.as_deref(), Some(default_inst.as_str()));
    assert_eq!(beta.parent_id.as_deref(), Some(default_inst.as_str()));
    assert_eq!(alpha.endpoint_id, "host-1");
    assert_eq!(alpha.state, InstanceState::Active);
    assert!(!alpha.is_default && !beta.is_default);

    let alpha_session = reg
        .new_session("local", "host-1", Some(&alpha.id), Some("alpha prompt"))
        .unwrap();
    assert_eq!(alpha_session.instance_id, alpha.id);
    assert!(reg
        .get_instance(&alpha.id)
        .unwrap()
        .session_ids
        .contains(&alpha_session.session_id));
    assert!(!reg
        .get_instance(&beta.id)
        .unwrap()
        .session_ids
        .contains(&alpha_session.session_id));

    let ra = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: alpha.id.clone(),
            }),
            "alpha message",
        )
        .unwrap();
    let rb = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: beta.id.clone(),
            }),
            "beta message",
        )
        .unwrap();
    let ra2 = reg
        .send_message(
            "local",
            "host-1",
            Some(&SessionSelector::Session {
                id: alpha_session.session_id.clone(),
            }),
            "alpha session message",
        )
        .unwrap();
    assert_eq!(ra.session_id, alpha.default_session_id);
    assert_eq!(rb.session_id, beta.default_session_id);
    assert_eq!(ra2.session_id, alpha_session.session_id);
    assert_eq!(
        reg.get_session(&alpha.default_session_id)
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(
        reg.get_session(&beta.default_session_id)
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(
        reg.get_session(&alpha_session.session_id)
            .unwrap()
            .messages
            .len(),
        2
    );
    assert!(reg.get_session(&default_sess).unwrap().messages.is_empty());

    let task_a = reg
        .create_task(
            "local",
            "host-1",
            &alpha.default_session_id,
            "alpha task",
            vec![NewTaskAction::new("a1"), NewTaskAction::new("a2")],
        )
        .unwrap();
    let task_b = reg
        .create_task(
            "local",
            "host-1",
            &beta.default_session_id,
            "beta task",
            vec![NewTaskAction::new("b1")],
        )
        .unwrap();
    assert_eq!(task_a.instance_id, alpha.id);
    assert_eq!(task_b.instance_id, beta.id);
    assert_eq!(reg.list_tasks(&alpha.default_session_id).unwrap().len(), 1);
    assert_eq!(reg.list_tasks(&beta.default_session_id).unwrap().len(), 1);
    assert_eq!(reg.get_task(&task_a.id).unwrap().actions.len(), 2);
    assert_eq!(reg.get_task(&task_b.id).unwrap().actions.len(), 1);
    let a1 = reg
        .execute_action("local", &task_a.id, &task_a.actions[0].id)
        .unwrap();
    assert_eq!(a1.status, ActionStatus::Completed);
    assert_eq!(a1.executions, 1);
    assert_eq!(
        reg.get_task(&task_b.id).unwrap().actions[0].status,
        ActionStatus::Pending
    );

    let listed = reg.list_instances("host-1").unwrap();
    assert_eq!(listed.len(), 3);
    assert!(listed[0].is_default);
    assert_eq!(
        listed
            .iter()
            .filter(|i| i.parent_id.as_deref() == Some(default_inst.as_str()))
            .count(),
        2
    );
    assert!(listed.iter().all(|i| i.state == InstanceState::Active));
    assert_eq!(reg.list_all_instances().len(), 4);
    assert_eq!(
        reg.get_instance(&default_instance_id("phone-1"))
            .unwrap()
            .state,
        InstanceState::Active
    );

    assert_eq!(
        reg.stop_instance("local", "host-1::child-9999")
            .unwrap_err()
            .code,
        SessionErrorCode::InstanceNotFound
    );
    assert_eq!(
        reg.remove_instance("local", "host-1::child-9999")
            .unwrap_err()
            .code,
        SessionErrorCode::InstanceNotFound
    );
    assert_eq!(
        reg.get_instance(&alpha.id).unwrap().state,
        InstanceState::Active
    );
    assert_eq!(
        reg.get_instance(&beta.id).unwrap().state,
        InstanceState::Active
    );

    let stopped = reg.stop_instance("local", &beta.id).unwrap();
    assert_eq!(stopped.state, InstanceState::Stopped);
    let err = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: beta.id.clone(),
            }),
            "beta stopped",
        )
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::InstanceStopped);
    let still_alpha = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: alpha.id.clone(),
            }),
            "alpha still works",
        )
        .unwrap();
    assert_eq!(still_alpha.session_id, alpha.default_session_id);
    let default_receipt = reg
        .send_message("phone-1", "host-1", None, "default works")
        .unwrap();
    assert_eq!(default_receipt.session_id, default_sess);

    let removed = reg.remove_instance("local", &alpha.id).unwrap();
    assert_eq!(removed.state, InstanceState::Removed);
    let err = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: alpha.id.clone(),
            }),
            "alpha gone",
        )
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::InstanceRemoved);
    let err = reg
        .new_session("local", "host-1", Some(&alpha.id), None)
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::InstanceRemoved);
    assert_eq!(
        reg.get_instance(&beta.id).unwrap().state,
        InstanceState::Stopped
    );
    assert_eq!(reg.get_task(&task_b.id).unwrap().actions.len(), 1);
    let receipt = reg
        .send_message("phone-1", "host-1", None, "default after remove")
        .unwrap();
    assert_eq!(receipt.session_id, default_sess);
    assert_eq!(receipt.history_len, 2);

    let gamma = reg
        .create_child_instance("local", "host-1", "gamma")
        .unwrap();
    assert_eq!(gamma.state, InstanceState::Active);
    assert_ne!(gamma.id, alpha.id);
    assert_ne!(gamma.id, beta.id);
    let rg = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Instance {
                id: gamma.id.clone(),
            }),
            "gamma works",
        )
        .unwrap();
    assert_eq!(rg.session_id, gamma.default_session_id);
    assert_eq!(
        reg.remove_instance("local", &alpha.id).unwrap_err().code,
        SessionErrorCode::InstanceRemoved
    );
    let remote_stop = reg.stop_instance("phone-1", &gamma.id).unwrap_err();
    assert_eq!(remote_stop.code, SessionErrorCode::Unauthorized);
    assert_eq!(
        reg.get_instance(&gamma.id).unwrap().state,
        InstanceState::Active
    );
}

#[test]
fn session04_new_attach_resume_semantics_and_no_duplicate_execution() {
    let executor = Arc::new(CountingExecutor::default());
    let mut reg = HubSessionRegistry::new();
    reg.set_executor(Some(executor.clone()));
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    let default_inst = default_instance_id("host-1");
    let default_sess = default_session_id("host-1");
    reg.send_message("phone-1", "host-1", None, "default seed")
        .unwrap();
    let default_before = reg.get_session(&default_sess).unwrap().clone();

    let created = reg
        .new_session("local", "host-1", None, Some("initial prompt"))
        .unwrap();
    assert_ne!(created.session_id, default_sess);
    assert_eq!(created.instance_id, default_inst);
    assert!(!created.is_endpoint_default);
    assert_eq!(created.run_state, Some(RunState::Running));
    assert_eq!(created.execution_count, 1);
    assert_eq!(created.history.len(), 1);
    assert_eq!(created.history[0].body, "initial prompt");
    assert_eq!(executor.count(), 1);
    let run_id = created.run_id.clone().unwrap();

    let ep_after_new = reg.get_endpoint("host-1").unwrap().clone();
    assert_eq!(ep_after_new.default_session_id, default_sess);
    let default_after_new = reg.get_session(&default_sess).unwrap();
    assert_eq!(default_after_new.messages, default_before.messages);
    assert_eq!(default_after_new.run, None);

    let attach1 = reg
        .attach_session("phone-1", "host-1", &created.session_id)
        .unwrap();
    let attach2 = reg
        .attach_session("local", "host-1", &created.session_id)
        .unwrap();
    assert_eq!(attach1.session_id, created.session_id);
    assert_eq!(attach1.run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(attach2.run_id, attach1.run_id);
    assert_eq!(attach1.execution_count, 1);
    assert_eq!(attach2.execution_count, 1);
    assert_eq!(executor.count(), 1);
    assert_eq!(executor.run_ids(), vec![run_id.clone()]);
    assert_eq!(
        reg.attach_session("local", "host-1", &default_sess)
            .unwrap_err()
            .code,
        SessionErrorCode::SessionNotRunning
    );

    let completed = reg
        .complete_session_run("local", "host-1", &created.session_id)
        .unwrap();
    assert_eq!(completed.run_state, Some(RunState::Completed));
    assert_eq!(
        reg.attach_session("local", "host-1", &created.session_id)
            .unwrap_err()
            .code,
        SessionErrorCode::SessionNotRunning
    );
    let resumed = reg
        .resume_session(
            "phone-1",
            "host-1",
            &created.session_id,
            Some("continue after history"),
        )
        .unwrap();
    assert_eq!(resumed.session_id, created.session_id);
    assert_eq!(resumed.run_state, Some(RunState::Running));
    assert_eq!(resumed.execution_count, 2);
    assert_ne!(resumed.run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(resumed.history.len(), 2);
    assert_eq!(resumed.history[0].body, "initial prompt");
    assert_eq!(resumed.history[1].body, "continue after history");
    assert_eq!(executor.count(), 2);
    let resumed_run = resumed.run_id.clone().unwrap();

    let resumed_again = reg
        .resume_session(
            "local",
            "host-1",
            &created.session_id,
            Some("note while running"),
        )
        .unwrap();
    assert_eq!(resumed_again.run_id.as_deref(), Some(resumed_run.as_str()));
    assert_eq!(resumed_again.execution_count, 2);
    assert_eq!(executor.count(), 2);
    assert_eq!(resumed_again.history.len(), 3);
    assert_eq!(resumed_again.history[2].body, "note while running");

    let extra = reg
        .new_session("local", "host-1", Some(&default_inst), Some("extra"))
        .unwrap();
    assert_ne!(extra.session_id, default_sess);
    assert_eq!(extra.instance_id, default_inst);
    assert_eq!(
        reg.get_endpoint("host-1").unwrap().default_session_id,
        default_sess
    );
    assert_eq!(
        reg.get_instance(&default_inst).unwrap().default_session_id,
        default_sess
    );
    assert_eq!(
        reg.get_session(&default_sess).unwrap().messages,
        default_before.messages
    );

    let resumed_default = reg
        .resume_session(
            "local",
            "host-1",
            &default_sess,
            Some("default continuation"),
        )
        .unwrap();
    assert_eq!(resumed_default.session_id, default_sess);
    assert!(resumed_default.is_endpoint_default);
    assert_eq!(resumed_default.history.len(), 2);
    assert_eq!(resumed_default.history[0].body, "default seed");
    assert_eq!(resumed_default.history[1].body, "default continuation");
    assert_eq!(executor.count(), 4);
    assert_eq!(
        reg.get_endpoint("host-1").unwrap().default_session_id,
        default_sess
    );
    assert_eq!(
        reg.get_instance(&default_inst).unwrap().default_session_id,
        default_sess
    );
    assert_eq!(
        reg.list_instances("host-1")
            .unwrap()
            .iter()
            .filter(|i| i.is_default)
            .count(),
        1
    );
}

#[test]
fn session04_new_session_executor_failure_rolls_back_sequence_and_state() {
    let executor = Arc::new(FailingExecutor::default());
    let mut reg = HubSessionRegistry::new();
    reg.set_executor(Some(executor.clone()));
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    let before = reg.state_snapshot();
    let err = reg
        .new_session("local", "host-1", None, Some("will fail"))
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::ExecutorFailed);
    let after = reg.state_snapshot();
    assert_eq!(after.next_session_seq, before.next_session_seq);
    assert_eq!(after.sessions, before.sessions);
    assert_eq!(after.instances, before.instances);
    assert_eq!(after.endpoints, before.endpoints);
    assert_eq!(after.tasks, before.tasks);
    assert_eq!(after.audit.len(), before.audit.len() + 1);
    let denied = after.audit.last().unwrap();
    assert!(!denied.allowed);
    assert_eq!(denied.action, "session.new");
    assert!(denied.detail.contains("EXECUTOR_FAILED"));
    assert_eq!(executor.calls(), 1);

    reg.set_executor(None);
    let created = reg
        .new_session("local", "host-1", None, Some("after failure"))
        .unwrap();
    assert_eq!(created.session_id, "host-1::session-0001");
    assert_eq!(created.execution_count, 1);
}

#[test]
fn session04_complete_session_run_checks_instance_state() {
    let executor = Arc::new(CountingExecutor::default());
    let mut reg = HubSessionRegistry::new();
    reg.set_executor(Some(executor.clone()));
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    let child = reg
        .create_child_instance("local", "host-1", "worker")
        .unwrap();
    let created = reg
        .new_session("local", "host-1", Some(&child.id), Some("prompt"))
        .unwrap();
    reg.stop_instance("local", &child.id).unwrap();
    let err = reg
        .complete_session_run("local", "host-1", &created.session_id)
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::InstanceStopped);
    assert_eq!(
        reg.get_session(&created.session_id)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .state,
        RunState::Running
    );
    reg.remove_instance("local", &child.id).unwrap();
    let err = reg
        .complete_session_run("local", "host-1", &created.session_id)
        .unwrap_err();
    assert_eq!(err.code, SessionErrorCode::InstanceRemoved);
    assert!(reg.audit_entries().iter().any(|e| {
        !e.allowed && e.action == "session.run.complete" && e.detail.contains("INSTANCE_STOPPED")
    }));
    assert!(reg.audit_entries().iter().any(|e| {
        !e.allowed && e.action == "session.run.complete" && e.detail.contains("INSTANCE_REMOVED")
    }));
}

#[test]
fn session04_concurrent_attach_and_resume_under_mutex_keep_single_execution() {
    let executor = Arc::new(CountingExecutor::default());
    let mut reg = HubSessionRegistry::new();
    reg.set_executor(Some(executor.clone()));
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    let created = reg
        .new_session("local", "host-1", None, Some("seed"))
        .unwrap();
    let sid = created.session_id.clone();
    let initial_run = created.run_id.clone().unwrap();
    assert_eq!(created.execution_count, 1);
    let shared = Arc::new(Mutex::new(reg));

    let mut handles = Vec::new();
    for _ in 0..8 {
        let shared = Arc::clone(&shared);
        let sid = sid.clone();
        let expected_run = initial_run.clone();
        handles.push(std::thread::spawn(move || {
            let mut guard = shared.lock().unwrap();
            let attached = guard.attach_session("phone-1", "host-1", &sid).unwrap();
            assert_eq!(attached.run_id.as_deref(), Some(expected_run.as_str()));
            assert_eq!(attached.execution_count, 1);
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(executor.count(), 1);

    let mut handles = Vec::new();
    for i in 0..8 {
        let shared = Arc::clone(&shared);
        let sid = sid.clone();
        let expected_run = initial_run.clone();
        handles.push(std::thread::spawn(move || {
            let mut guard = shared.lock().unwrap();
            let resumed = guard
                .resume_session(
                    "phone-1",
                    "host-1",
                    &sid,
                    Some(&format!("running note {i}")),
                )
                .unwrap();
            assert_eq!(resumed.run_id.as_deref(), Some(expected_run.as_str()));
            assert_eq!(resumed.execution_count, 1);
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(executor.count(), 1);
    {
        let guard = shared.lock().unwrap();
        let session = guard.get_session(&sid).unwrap();
        assert_eq!(session.execution_count, 1);
        assert_eq!(session.messages.len(), 9);
        assert_eq!(session.run.as_ref().unwrap().run_id, initial_run);
    }

    {
        let mut guard = shared.lock().unwrap();
        guard.complete_session_run("local", "host-1", &sid).unwrap();
    }
    let mut handles = Vec::new();
    for i in 0..8 {
        let shared = Arc::clone(&shared);
        let sid = sid.clone();
        let expected_run = format!("{sid}::run-2");
        handles.push(std::thread::spawn(move || {
            let mut guard = shared.lock().unwrap();
            let resumed = guard
                .resume_session(
                    "local",
                    "host-1",
                    &sid,
                    Some(&format!("after complete {i}")),
                )
                .unwrap();
            assert_eq!(resumed.run_id.as_deref(), Some(expected_run.as_str()));
            assert_eq!(resumed.execution_count, 2);
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(executor.count(), 2);
    let guard = shared.lock().unwrap();
    let session = guard.get_session(&sid).unwrap();
    assert_eq!(session.execution_count, 2);
    assert_eq!(session.messages.len(), 17);
    assert_eq!(
        session.run.as_ref().unwrap().run_id,
        format!("{sid}::run-2")
    );
    assert_eq!(
        guard
            .get_session(&default_session_id("host-1"))
            .unwrap()
            .messages
            .len(),
        0
    );
}

#[test]
fn session04_parallel_sessions_isolated_under_interleaved_and_concurrent_use() {
    let executor = Arc::new(CountingExecutor::default());
    let mut reg = HubSessionRegistry::new();
    reg.set_executor(Some(executor.clone()));
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.pair_endpoint("local", "phone-1", "Phone").unwrap();
    reg.pair_endpoint("local", "tablet-1", "Tablet").unwrap();
    let default_sess = default_session_id("host-1");
    let s1 = reg
        .new_session("local", "host-1", None, Some("session one"))
        .unwrap();
    let s2 = reg
        .new_session("local", "host-1", None, Some("session two"))
        .unwrap();
    assert_ne!(s1.session_id, s2.session_id);
    assert_eq!(executor.count(), 2);

    let m1 = reg
        .send_message(
            "phone-1",
            "host-1",
            Some(&SessionSelector::Session {
                id: s1.session_id.clone(),
            }),
            "s1 msg",
        )
        .unwrap();
    let m2 = reg
        .send_message(
            "tablet-1",
            "host-1",
            Some(&SessionSelector::Session {
                id: s2.session_id.clone(),
            }),
            "s2 msg",
        )
        .unwrap();
    assert_eq!(m1.session_id, s1.session_id);
    assert_eq!(m2.session_id, s2.session_id);

    let t1 = reg
        .create_task(
            "local",
            "host-1",
            &s1.session_id,
            "task one",
            vec![NewTaskAction::new("s1 step")],
        )
        .unwrap();
    let t2 = reg
        .create_task(
            "local",
            "host-1",
            &s2.session_id,
            "task two",
            vec![NewTaskAction::new("s2 step")],
        )
        .unwrap();
    let _ = reg
        .execute_action("local", &t1.id, &t1.actions[0].id)
        .unwrap();
    assert_eq!(
        reg.get_task(&t1.id).unwrap().actions[0].status,
        ActionStatus::Completed
    );
    assert_eq!(
        reg.get_task(&t2.id).unwrap().actions[0].status,
        ActionStatus::Pending
    );
    let _ = reg
        .execute_action("local", &t2.id, &t2.actions[0].id)
        .unwrap();
    assert_eq!(
        reg.get_task(&t2.id).unwrap().actions[0].status,
        ActionStatus::Completed
    );

    let shared = Arc::new(Mutex::new(reg));
    let shared1 = Arc::clone(&shared);
    let s1_id = s1.session_id.clone();
    let t_a = std::thread::spawn(move || {
        for i in 0..20 {
            let mut guard = shared1.lock().unwrap();
            let receipt = guard
                .send_message(
                    "phone-1",
                    "host-1",
                    Some(&SessionSelector::Session { id: s1_id.clone() }),
                    &format!("s1 concurrent {i}"),
                )
                .unwrap();
            assert_eq!(receipt.session_id, s1_id);
        }
    });
    let shared2 = Arc::clone(&shared);
    let s2_id = s2.session_id.clone();
    let t_b = std::thread::spawn(move || {
        for i in 0..20 {
            let mut guard = shared2.lock().unwrap();
            let receipt = guard
                .send_message(
                    "tablet-1",
                    "host-1",
                    Some(&SessionSelector::Session { id: s2_id.clone() }),
                    &format!("s2 concurrent {i}"),
                )
                .unwrap();
            assert_eq!(receipt.session_id, s2_id);
        }
    });
    t_a.join().unwrap();
    t_b.join().unwrap();

    let guard = shared.lock().unwrap();
    let sess1 = guard.get_session(&s1.session_id).unwrap();
    let sess2 = guard.get_session(&s2.session_id).unwrap();
    assert_eq!(sess1.messages.len(), 22);
    assert_eq!(sess2.messages.len(), 22);
    assert!(sess1
        .messages
        .iter()
        .filter(|m| m.body.starts_with("s1 concurrent"))
        .all(|m| m.from_peer == "phone-1"));
    assert!(sess2
        .messages
        .iter()
        .filter(|m| m.body.starts_with("s2 concurrent"))
        .all(|m| m.from_peer == "tablet-1"));
    assert!(sess1.messages.iter().all(|m| !m.body.starts_with("s2")));
    assert!(sess2.messages.iter().all(|m| !m.body.starts_with("s1")));
    assert_eq!(guard.get_session(&default_sess).unwrap().messages.len(), 0);
    assert_eq!(guard.list_tasks(&s1.session_id).unwrap().len(), 1);
    assert_eq!(guard.list_tasks(&s2.session_id).unwrap().len(), 1);
    assert_eq!(
        guard.get_endpoint("host-1").unwrap().default_session_id,
        default_sess
    );
    assert_eq!(executor.count(), 2);
}

#[test]
fn session05_crash_recovery_preserves_defaults_history_and_actions() {
    let tmp = TempDir::new("recover");
    let executor = Arc::new(CountingExecutor::default());
    let mut reg = HubSessionRegistry::new();
    reg.set_executor(Some(executor.clone()));
    reg.pair_endpoint("local", "host-a", "Host A").unwrap();
    reg.pair_endpoint("local", "host-c", "Host C").unwrap();
    reg.pair_endpoint("local", "phone-b", "Phone B").unwrap();
    let default_a = default_session_id("host-a");
    let default_c = default_session_id("host-c");
    reg.send_message_from_connection("phone-b", Some("conn-1"), "host-a", None, "a-history-1")
        .unwrap();
    reg.send_message_from_connection("local", Some("ui-1"), "host-a", None, "a-history-2")
        .unwrap();
    reg.send_message("phone-b", "host-c", None, "c-history-1")
        .unwrap();

    let created = reg
        .new_session("local", "host-a", None, Some("crash session prompt"))
        .unwrap();
    let session_id = created.session_id.clone();
    let run_id = created.run_id.clone().unwrap();
    let task = reg
        .create_task(
            "local",
            "host-a",
            &session_id,
            "crash task",
            vec![
                NewTaskAction::with_idempotency_key("step one", "idem-step-1"),
                NewTaskAction::with_idempotency_key("step two", "idem-step-2"),
                NewTaskAction::with_idempotency_key("step three", "idem-step-3"),
            ],
        )
        .unwrap();
    let step1 = task.actions[0].id.clone();
    let step2 = task.actions[1].id.clone();
    let step3 = task.actions[2].id.clone();
    let done1 = reg.execute_action("local", &task.id, &step1).unwrap();
    assert_eq!(done1.status, ActionStatus::Completed);
    assert_eq!(done1.executions, 1);
    let running2 = reg.begin_action("local", &task.id, &step2).unwrap();
    assert_eq!(running2.status, ActionStatus::Running);
    assert_eq!(running2.executions, 1);

    let task_uncertain = reg
        .create_task(
            "local",
            "host-a",
            &session_id,
            "uncertain task",
            vec![NewTaskAction::with_idempotency_key(
                "uncertain step",
                "idem-uncertain",
            )],
        )
        .unwrap();
    let uncertain_step = task_uncertain.actions[0].id.clone();
    let begun_uncertain = reg
        .begin_action("local", &task_uncertain.id, &uncertain_step)
        .unwrap();
    assert_eq!(begun_uncertain.status, ActionStatus::Running);
    assert_eq!(begun_uncertain.executions, 1);

    let snapshot_path = reg.save_snapshot(tmp.path()).unwrap();
    assert_eq!(snapshot_path.file_name().unwrap(), SESSION_SNAPSHOT_FILE);
    assert!(snapshot_path.exists());
    let raw_snapshot = fs::read(&snapshot_path).unwrap();
    assert!(!raw_snapshot.is_empty());
    drop(reg);

    let mut restored = HubSessionRegistry::load_snapshot(tmp.path()).unwrap();
    assert_eq!(
        restored.get_endpoint("host-a").unwrap().default_instance_id,
        default_instance_id("host-a")
    );
    assert_eq!(
        restored.get_endpoint("host-a").unwrap().default_session_id,
        default_a
    );
    assert_eq!(restored.get_session(&default_a).unwrap().messages.len(), 2);
    assert_eq!(restored.get_session(&default_c).unwrap().messages.len(), 1);
    assert_eq!(
        restored
            .get_instance(&default_instance_id("host-a"))
            .unwrap()
            .state,
        InstanceState::Active
    );

    let report: RecoveryReport = restored.recover_after_crash("local").unwrap();
    assert_eq!(report.interrupted_runs, vec![run_id.clone()]);
    assert!(report.unknown_actions_require_explicit_resolution);
    assert_eq!(report.default_instances.len(), 3);
    let host_a_report = report
        .default_instances
        .iter()
        .find(|r| r.endpoint_id == "host-a")
        .unwrap();
    assert_eq!(host_a_report.instance_id, default_instance_id("host-a"));
    assert_eq!(host_a_report.session_id, default_a);
    assert_eq!(host_a_report.history_len, 2);
    let host_c_report = report
        .default_instances
        .iter()
        .find(|r| r.endpoint_id == "host-c")
        .unwrap();
    assert_eq!(host_c_report.history_len, 1);
    assert_eq!(report.completed_actions.len(), 1);
    assert_eq!(report.completed_actions[0].action_id, step1);
    assert_eq!(report.completed_actions[0].executions, 1);
    assert_eq!(report.retryable_actions.len(), 1);
    assert_eq!(report.retryable_actions[0].action_id, step3);
    assert_eq!(report.retryable_actions[0].executions, 0);
    assert_eq!(report.unknown_actions.len(), 2);
    let unknown_step2 = report
        .unknown_actions
        .iter()
        .find(|a| a.action_id == step2)
        .unwrap();
    assert_eq!(unknown_step2.executions, 1);
    assert_eq!(unknown_step2.idempotency_key, "idem-step-2");
    let unknown_uncertain = report
        .unknown_actions
        .iter()
        .find(|a| a.action_id == uncertain_step)
        .unwrap();
    assert_eq!(unknown_uncertain.executions, 1);
    assert_eq!(unknown_uncertain.idempotency_key, "idem-uncertain");

    for endpoint in ["host-a", "host-c", "phone-b"] {
        let instances = restored.list_instances(endpoint).unwrap();
        assert_eq!(
            instances.iter().filter(|i| i.is_default).count(),
            1,
            "endpoint {endpoint}"
        );
        let default_inst = instances.iter().find(|i| i.is_default).unwrap();
        assert_eq!(default_inst.id, default_instance_id(endpoint));
        assert_eq!(default_inst.state, InstanceState::Active);
        let ep = restored.get_endpoint(endpoint).unwrap();
        assert_eq!(ep.default_instance_id, default_instance_id(endpoint));
        assert_eq!(ep.default_session_id, default_session_id(endpoint));
        assert_eq!(
            restored
                .get_session(&default_session_id(endpoint))
                .unwrap()
                .state,
            SessionState::Active
        );
    }
    let recovered_run = restored
        .get_session(&session_id)
        .unwrap()
        .run
        .clone()
        .unwrap();
    assert_eq!(recovered_run.run_id, run_id);
    assert_eq!(recovered_run.state, RunState::Interrupted);

    let report2 = restored.recover_after_crash("local").unwrap();
    assert!(report2.interrupted_runs.is_empty());
    assert_eq!(report2.completed_actions.len(), 1);
    assert_eq!(report2.completed_actions[0].executions, 1);
    assert_eq!(report2.retryable_actions.len(), 1);
    assert_eq!(report2.unknown_actions.len(), 2);
    for endpoint in ["host-a", "host-c", "phone-b"] {
        assert_eq!(
            restored
                .list_instances(endpoint)
                .unwrap()
                .iter()
                .filter(|i| i.is_default)
                .count(),
            1
        );
    }

    let receipt = restored
        .send_message("phone-b", "host-a", None, "after crash")
        .unwrap();
    assert_eq!(receipt.session_id, default_a);
    assert_eq!(receipt.history_len, 3);
    assert_eq!(receipt.message.from_peer, "phone-b");
    let history_a = restored.get_session(&default_a).unwrap();
    assert_eq!(history_a.messages[0].body, "a-history-1");
    assert_eq!(history_a.messages[1].body, "a-history-2");
    assert_eq!(history_a.messages[2].body, "after crash");
    assert_eq!(
        restored.get_session(&default_c).unwrap().messages[0].body,
        "c-history-1"
    );

    let restored_task = restored.get_task(&task.id).unwrap().clone();
    assert_eq!(restored_task.session_id, session_id);
    assert_eq!(restored_task.instance_id, default_instance_id("host-a"));
    assert_eq!(restored_task.endpoint_id, "host-a");
    assert_eq!(restored_task.state, TaskState::Interrupted);

    let replay = restored.execute_action("local", &task.id, &step1).unwrap();
    assert_eq!(replay.status, ActionStatus::Completed);
    assert_eq!(replay.executions, 1);

    let continued = restored
        .continue_pending_actions("local", &task.id)
        .unwrap();
    assert_eq!(continued.len(), 1);
    assert_eq!(continued[0].id, step3);
    assert_eq!(continued[0].executions, 1);
    let after_continue = restored.get_task(&task.id).unwrap();
    assert_eq!(after_continue.actions[0].executions, 1);
    assert_eq!(after_continue.actions[1].status, ActionStatus::Unknown);
    assert_eq!(after_continue.actions[1].executions, 1);
    assert_eq!(after_continue.actions[2].status, ActionStatus::Completed);

    let mismatch = restored
        .resolve_unknown_action(
            "local",
            &task.id,
            &step2,
            UnknownActionResolution::Retry {
                idempotency_key: "wrong-key".into(),
            },
        )
        .unwrap_err();
    assert_eq!(mismatch.code, SessionErrorCode::IdempotencyKeyMismatch);
    let still_unknown = restored.get_task(&task.id).unwrap();
    assert_eq!(still_unknown.actions[1].status, ActionStatus::Unknown);
    assert_eq!(still_unknown.actions[1].executions, 1);
    let retried = restored
        .resolve_unknown_action(
            "local",
            &task.id,
            &step2,
            UnknownActionResolution::Retry {
                idempotency_key: "idem-step-2".into(),
            },
        )
        .unwrap();
    assert_eq!(retried.status, ActionStatus::Completed);
    assert_eq!(retried.executions, 2);
    assert_eq!(
        restored.get_task(&task.id).unwrap().state,
        TaskState::Completed
    );

    let confirmed = restored
        .resolve_unknown_action(
            "local",
            &task_uncertain.id,
            &uncertain_step,
            UnknownActionResolution::ConfirmedCompleted,
        )
        .unwrap();
    assert_eq!(confirmed.status, ActionStatus::Completed);
    assert_eq!(confirmed.executions, 1);
    assert_eq!(
        restored.get_task(&task_uncertain.id).unwrap().state,
        TaskState::Completed
    );

    let recovery_audits: Vec<_> = restored
        .audit_entries()
        .iter()
        .filter(|e| e.action == "recovery.reconcile")
        .collect();
    assert_eq!(recovery_audits.len(), 2);
    assert!(recovery_audits.iter().all(|e| e.allowed));
    assert!(restored
        .audit_entries()
        .iter()
        .any(|e| !e.allowed && e.detail.contains("IDEMPOTENCY_KEY_MISMATCH")));

    restored.set_executor(Some(executor.clone()));
    let resumed = restored
        .resume_session("local", "host-a", &session_id, Some("resume after crash"))
        .unwrap();
    assert_eq!(resumed.session_id, session_id);
    assert_eq!(resumed.execution_count, 2);
    assert_eq!(resumed.run_state, Some(RunState::Running));
    assert_eq!(resumed.history.len(), 2);
    assert_eq!(resumed.history[0].body, "crash session prompt");
    assert_eq!(resumed.history[1].body, "resume after crash");
    assert_eq!(executor.count(), 2);
}

#[test]
fn session05_corrupt_and_invariant_violating_snapshots_fail_closed() {
    let tmp = TempDir::new("corrupt");
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    reg.send_message("local", "host-1", None, "keep").unwrap();
    let path = reg.save_snapshot(tmp.path()).unwrap();
    assert_eq!(path, tmp.path().join(SESSION_SNAPSHOT_FILE));

    let r1 = HubSessionRegistry::load_snapshot(tmp.path()).unwrap();
    let r2 = HubSessionRegistry::load_snapshot(tmp.path()).unwrap();
    assert_eq!(
        r1.list_instances("host-1")
            .unwrap()
            .iter()
            .filter(|i| i.is_default)
            .count(),
        1
    );
    assert_eq!(
        r2.list_instances("host-1")
            .unwrap()
            .iter()
            .filter(|i| i.is_default)
            .count(),
        1
    );
    assert_eq!(
        r1.get_session(&default_session_id("host-1"))
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(
        r2.get_session(&default_session_id("host-1"))
            .unwrap()
            .messages
            .len(),
        1
    );

    let valid_bytes = fs::read(&path).unwrap();
    fs::write(&path, &valid_bytes[..valid_bytes.len() / 2]).unwrap();
    let err = HubSessionRegistry::load_snapshot(tmp.path())
        .err()
        .expect("snapshot must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);

    let mut tampered: SessionSnapshotEnvelope = reg.snapshot_envelope().unwrap();
    tampered.checksum_sha256 = "0".repeat(64);
    fs::write(&path, serde_json::to_vec(&tampered).unwrap()).unwrap();
    let err = HubSessionRegistry::load_snapshot(tmp.path())
        .err()
        .expect("snapshot must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);

    let mut envelope = reg.snapshot_envelope().unwrap();
    let mut duplicate = envelope
        .state
        .instances
        .get(&default_instance_id("host-1"))
        .unwrap()
        .clone();
    duplicate.id = "host-1::default-copy".to_string();
    duplicate.is_default = true;
    envelope
        .state
        .instances
        .insert(duplicate.id.clone(), duplicate);
    let state_bytes = serde_json::to_vec(&envelope.state).unwrap();
    envelope.checksum_sha256 = sha256_hex(&state_bytes);
    fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    let err = HubSessionRegistry::load_snapshot(tmp.path())
        .err()
        .expect("snapshot must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotInvariantViolation);

    let mut envelope = reg.snapshot_envelope().unwrap();
    let removed = envelope
        .state
        .sessions
        .remove(&default_session_id("host-1"));
    assert!(removed.is_some());
    let state_bytes = serde_json::to_vec(&envelope.state).unwrap();
    envelope.checksum_sha256 = sha256_hex(&state_bytes);
    fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    let err = HubSessionRegistry::load_snapshot(tmp.path())
        .err()
        .expect("snapshot must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotInvariantViolation);

    let mut envelope = reg.snapshot_envelope().unwrap();
    let mut second_session = envelope
        .state
        .sessions
        .get(&default_session_id("host-1"))
        .unwrap()
        .clone();
    second_session.id = "host-1::default-session-copy".to_string();
    second_session.is_endpoint_default = true;
    envelope
        .state
        .sessions
        .insert(second_session.id.clone(), second_session);
    let state_bytes = serde_json::to_vec(&envelope.state).unwrap();
    envelope.checksum_sha256 = sha256_hex(&state_bytes);
    fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    let err = HubSessionRegistry::load_snapshot(tmp.path())
        .err()
        .expect("snapshot must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotInvariantViolation);

    let mut envelope = reg.snapshot_envelope().unwrap();
    envelope.schema_version = SESSION_STATE_SCHEMA_VERSION + 1;
    let err = HubSessionRegistry::restore_from_envelope(envelope)
        .err()
        .expect("envelope schema mismatch must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);

    let mut envelope = reg.snapshot_envelope().unwrap();
    envelope.state.schema_version = SESSION_STATE_SCHEMA_VERSION + 1;
    envelope.checksum_sha256 = sha256_hex(&serde_json::to_vec(&envelope.state).unwrap());
    let err = HubSessionRegistry::restore_from_envelope(envelope)
        .err()
        .expect("state schema mismatch must fail");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);

    assert_eq!(SESSION_STATE_SCHEMA_VERSION, 1);
    assert_eq!(
        HubSessionRegistry::restore_from_envelope(reg.snapshot_envelope().unwrap())
            .unwrap()
            .get_endpoint("host-1")
            .unwrap()
            .default_session_id,
        default_session_id("host-1")
    );
}

#[test]
fn session05_snapshot_alias_keys_are_rejected_as_corrupt() {
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    let child = reg
        .create_child_instance("local", "host-1", "worker")
        .unwrap();
    let session = reg
        .new_session("local", "host-1", Some(&child.id), Some("prompt"))
        .unwrap();
    let task = reg
        .create_task(
            "local",
            "host-1",
            &session.session_id,
            "task",
            vec![NewTaskAction::new("step")],
        )
        .unwrap();
    let base = reg.snapshot_envelope().unwrap();

    let mut envelope = base.clone();
    let instance = envelope.state.instances.get(&child.id).unwrap().clone();
    envelope
        .state
        .instances
        .insert("host-1::ghost-instance".to_string(), instance);
    envelope.checksum_sha256 = sha256_hex(&serde_json::to_vec(&envelope.state).unwrap());
    let err = HubSessionRegistry::restore_from_envelope(envelope)
        .err()
        .expect("alias instance key must be rejected");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);

    let mut envelope = base.clone();
    let session_copy = envelope
        .state
        .sessions
        .get(&session.session_id)
        .unwrap()
        .clone();
    envelope
        .state
        .sessions
        .insert("host-1::ghost-session".to_string(), session_copy);
    envelope.checksum_sha256 = sha256_hex(&serde_json::to_vec(&envelope.state).unwrap());
    let err = HubSessionRegistry::restore_from_envelope(envelope)
        .err()
        .expect("alias session key must be rejected");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);

    let mut envelope = base.clone();
    let task_copy = envelope.state.tasks.get(&task.id).unwrap().clone();
    envelope
        .state
        .tasks
        .insert("host-1::ghost-task".to_string(), task_copy);
    envelope.checksum_sha256 = sha256_hex(&serde_json::to_vec(&envelope.state).unwrap());
    let err = HubSessionRegistry::restore_from_envelope(envelope)
        .err()
        .expect("alias task key must be rejected");
    assert_eq!(err.code, SessionErrorCode::SnapshotCorrupt);
}

#[test]
fn session05_snapshot_save_failure_cleans_temp_and_restore_reinjects_audit_logger() {
    let tmp = TempDir::new("snapshot-fail");
    let mut reg = HubSessionRegistry::new();
    reg.pair_endpoint("local", "host-1", "Host").unwrap();
    let dest = tmp.path().join(SESSION_SNAPSHOT_FILE);
    let backup = dest.with_extension("json.bak");
    fs::create_dir_all(&dest).unwrap();
    fs::create_dir_all(&backup).unwrap();
    fs::write(backup.join("occupied"), b"x").unwrap();
    let err = reg
        .save_snapshot(tmp.path())
        .expect_err("save must fail when atomic replace cannot complete");
    assert_eq!(err.code, SessionErrorCode::SnapshotIo);
    let temp_prefix = format!("{SESSION_SNAPSHOT_FILE}.tmp.");
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&temp_prefix))
        .collect();
    assert!(
        leftovers.is_empty(),
        "snapshot temp files must be cleaned up: {leftovers:?}"
    );

    let tmp_restore = TempDir::new("restore-audit");
    let audit_path = tmp_restore.path().join("audit").join("audit.jsonl");
    let mut original = HubSessionRegistry::new();
    original.pair_endpoint("local", "host-1", "Host").unwrap();
    original.save_snapshot(tmp_restore.path()).unwrap();
    drop(original);
    let mut restored = HubSessionRegistry::load_snapshot(tmp_restore.path()).unwrap();
    assert!(!audit_path.exists());
    restored.set_audit_logger(AuditLogger::new(audit_path.clone()));
    let receipt = restored
        .send_message("local", "host-1", None, "after restore")
        .unwrap();
    assert_eq!(receipt.session_id, default_session_id("host-1"));
    assert_eq!(receipt.history_len, 1);
    let audit_text = fs::read_to_string(&audit_path).unwrap();
    assert!(audit_text.contains("message.send"));
    assert!(audit_text.contains("routed_to_default=true"));
}

#[test]
fn hub_service_exposes_shared_session_registry_with_audit_logger() {
    let tmp = TempDir::new("service");
    let audit_path = tmp.path().join("audit").join("audit.jsonl");
    let audit = AuditLogger::new(audit_path.clone());
    let cfg = DeskAppConfig {
        device_name: "Offline Hub".into(),
        ..Default::default()
    };
    let service = AgentHubService::new(
        "local-endpoint-id".to_string(),
        &cfg,
        None,
        tmp.path().join("artifacts"),
        Some(audit),
    );
    let sessions = service.hub_sessions();
    {
        let mut reg = sessions.lock().unwrap();
        reg.pair_endpoint("local", "host-1", "Host").unwrap();
        let receipt = reg
            .send_message("local", "host-1", None, "hello hub")
            .unwrap();
        assert_eq!(receipt.session_id, default_session_id("host-1"));
        assert_eq!(receipt.history_len, 1);
        assert!(reg
            .audit_entries()
            .iter()
            .any(|e| e.action == "message.send"));
    }
    let audit_text = fs::read_to_string(&audit_path).unwrap();
    assert!(audit_text.contains("message.send"));
    assert!(audit_text.contains("routed_to_default=true"));
}
