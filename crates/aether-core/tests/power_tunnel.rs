//! Loopback integration tests for the POWER-03 `0x14` tunnel path.
//!
//! These tests bind isolated loopback endpoints and inject a fake power executor, so no real OS
//! power, lock-screen, sleep, restart, or shutdown command is ever invoked.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aether_core::audit::AuditLogger;
use aether_core::peer_acl::PeerAcl;
use aether_core::power::{
    PowerActionExecutor, PowerExecutionReport, PowerObservation, MAX_OPERATION_ID_CHARS,
};
use aether_core::tunnel::{serve_tunnel_connection, TunnelClient, TunnelHostContext};
use aether_protocol::control::RemotePowerAction;
use aether_protocol::tunnel::{
    PeerPermissions, PowerActionDisposition, PowerActionRequest, PowerOutcome as CorePowerOutcome,
    TunnelCapabilities,
};
use aether_transport::iroh_backend::AetherEndpoint;
use aether_transport::session::TransportConfig;

struct FakePowerExecutor {
    calls: AtomicUsize,
}

impl PowerActionExecutor for FakePowerExecutor {
    fn execute(&self, _action: RemotePowerAction) -> Result<PowerExecutionReport, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(PowerExecutionReport {
            detail: "simulated confirmed recovery".to_string(),
            observation: PowerObservation::ConfirmedRecovered,
        })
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

#[tokio::test]
async fn power_v2_loopback_requires_authorization_and_never_executes_when_denied() {
    let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_endpoint_id = client_ep.endpoint_id().to_string();
    host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

    let audit_dir = std::env::temp_dir().join(format!(
        "aether-power-v2-denied-audit-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&audit_dir);
    std::fs::create_dir_all(&audit_dir).unwrap();
    let audit_path = audit_dir.join("audit.jsonl");

    let mut acl = PeerAcl::default();
    acl.insert(
        &client_endpoint_id,
        PeerPermissions {
            audit_read: true,
            ..Default::default()
        },
        None,
    );

    let fake = Arc::new(FakePowerExecutor {
        calls: AtomicUsize::new(0),
    });
    let executor: Arc<dyn PowerActionExecutor> = fake.clone();
    let ctx = TunnelHostContext::new(
        "PowerDeniedHost",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_peer_acl(Arc::new(RwLock::new(acl)))
    .with_audit_logger(AuditLogger::new(audit_path))
    .with_power_executor(executor);

    let host_addr = host_ep.endpoint_addr();
    let host_ep_bg = host_ep.clone();
    let host_task = tokio::spawn(async move {
        if let Ok(conn) = host_ep_bg.accept_once().await {
            serve_tunnel_connection(conn, ctx).await;
        }
    });

    let client = TunnelClient::new(client_ep.connect_tunnel(host_addr).await.unwrap());

    let denied = client
        .power_action_v2(request("op-denied", RemotePowerAction::Shutdown))
        .await
        .unwrap();
    assert!(!denied.ok);
    assert_eq!(denied.disposition, PowerActionDisposition::Rejected);
    assert!(!denied.executed);
    assert!(denied
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("未授权"));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);

    let legacy_denied = client.power_action(RemotePowerAction::LockScreen).await;
    assert!(matches!(
        legacy_denied,
        Err(aether_core::CoreError::PermissionDenied(_))
    ));
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        0,
        "legacy and v2 paths must both stay gated"
    );

    let entries = client.query_audit(20).await.unwrap();
    assert!(entries.iter().any(|entry| {
        entry.action == "power_action_v2"
            && !entry.allowed
            && entry.detail.contains("op=op-denied")
            && entry.detail.contains("disposition=Rejected")
    }));
    assert!(entries.iter().any(|entry| {
        entry.action == "power_action" && !entry.allowed && entry.detail.contains("LockScreen")
    }));

    client.close();
    let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
    let _ = std::fs::remove_dir_all(&audit_dir);
    client_ep.close().await;
    host_ep.close().await;
}

#[tokio::test]
async fn power_v2_loopback_is_idempotent_and_audits_honest_outcomes() {
    let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_endpoint_id = client_ep.endpoint_id().to_string();
    host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

    let audit_dir = std::env::temp_dir().join(format!(
        "aether-power-v2-audit-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&audit_dir);
    std::fs::create_dir_all(&audit_dir).unwrap();
    let audit_path = audit_dir.join("audit.jsonl");

    let mut acl = PeerAcl::default();
    acl.insert(
        &client_endpoint_id,
        PeerPermissions {
            power_control: true,
            audit_read: true,
            ..Default::default()
        },
        None,
    );

    let fake = Arc::new(FakePowerExecutor {
        calls: AtomicUsize::new(0),
    });
    let executor: Arc<dyn PowerActionExecutor> = fake.clone();
    let ctx = TunnelHostContext::new(
        "PowerAllowedHost",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_allow_power_control(Arc::new(std::sync::atomic::AtomicBool::new(true)))
    .with_peer_acl(Arc::new(RwLock::new(acl)))
    .with_audit_logger(AuditLogger::new(audit_path))
    .with_power_executor(executor);

    let host_addr = host_ep.endpoint_addr();
    let host_ep_bg = host_ep.clone();
    let host_task = tokio::spawn(async move {
        if let Ok(conn) = host_ep_bg.accept_once().await {
            serve_tunnel_connection(conn, ctx).await;
        }
    });

    let client = TunnelClient::new(client_ep.connect_tunnel(host_addr).await.unwrap());

    let first = client
        .power_action_v2(request("op-sleep", RemotePowerAction::Sleep))
        .await
        .unwrap();
    assert!(first.ok);
    assert_eq!(first.disposition, PowerActionDisposition::Executed);
    assert_eq!(first.outcome, Some(CorePowerOutcome::Recovered));
    assert!(first.executed);
    assert!(!first.duplicate);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let duplicate = client
        .power_action_v2(request("op-sleep", RemotePowerAction::Sleep))
        .await
        .unwrap();
    assert!(duplicate.ok);
    assert_eq!(duplicate.disposition, PowerActionDisposition::Duplicate);
    assert_eq!(duplicate.outcome, Some(CorePowerOutcome::Recovered));
    assert!(!duplicate.executed);
    assert!(duplicate.duplicate);
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        1,
        "duplicate operationId must not execute twice"
    );

    let conflict = client
        .power_action_v2(request("op-sleep", RemotePowerAction::Shutdown))
        .await
        .unwrap();
    assert!(!conflict.ok);
    assert_eq!(conflict.disposition, PowerActionDisposition::Conflict);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let mut expired_duplicate = request("op-sleep", RemotePowerAction::Sleep);
    expired_duplicate.expires_at_unix_ms = 1;
    let expired_duplicate_resp = client.power_action_v2(expired_duplicate).await.unwrap();
    assert!(expired_duplicate_resp.ok);
    assert_eq!(
        expired_duplicate_resp.disposition,
        PowerActionDisposition::Duplicate
    );
    assert_eq!(
        expired_duplicate_resp.outcome,
        Some(CorePowerOutcome::Recovered)
    );
    assert!(!expired_duplicate_resp.executed);
    assert!(expired_duplicate_resp.duplicate);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let mut expired_conflict = request("op-sleep", RemotePowerAction::Shutdown);
    expired_conflict.expires_at_unix_ms = 1;
    let expired_conflict_resp = client.power_action_v2(expired_conflict).await.unwrap();
    assert!(!expired_conflict_resp.ok);
    assert_eq!(
        expired_conflict_resp.disposition,
        PowerActionDisposition::Conflict
    );
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let replay_after_expired = client
        .power_action_v2(request("op-sleep", RemotePowerAction::Sleep))
        .await
        .unwrap();
    assert_eq!(
        replay_after_expired.disposition,
        PowerActionDisposition::Duplicate
    );
    assert_eq!(
        replay_after_expired.outcome,
        Some(CorePowerOutcome::Recovered)
    );
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let mut cancel = request("op-cancel", RemotePowerAction::Restart);
    cancel.cancel = true;
    let canceled = client.power_action_v2(cancel).await.unwrap();
    assert!(canceled.ok);
    assert_eq!(canceled.disposition, PowerActionDisposition::Canceled);
    assert!(!canceled.executed);
    let canceled_later = client
        .power_action_v2(request("op-cancel", RemotePowerAction::Restart))
        .await
        .unwrap();
    assert_eq!(canceled_later.disposition, PowerActionDisposition::Canceled);
    assert!(!canceled_later.executed);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let mut expired = request("op-expired", RemotePowerAction::Shutdown);
    expired.expires_at_unix_ms = 1;
    let expired_resp = client.power_action_v2(expired).await.unwrap();
    assert!(!expired_resp.ok);
    assert_eq!(expired_resp.disposition, PowerActionDisposition::Expired);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let mut unacknowledged = request("op-unack", RemotePowerAction::Shutdown);
    unacknowledged.impact_acknowledged = false;
    let unack_resp = client.power_action_v2(unacknowledged).await.unwrap();
    assert!(!unack_resp.ok);
    assert_eq!(unack_resp.disposition, PowerActionDisposition::Rejected);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let too_long = "x".repeat(MAX_OPERATION_ID_CHARS + 1);
    let too_long_resp = client
        .power_action_v2(request(&too_long, RemotePowerAction::LockScreen))
        .await
        .unwrap();
    assert!(!too_long_resp.ok);
    assert_eq!(too_long_resp.disposition, PowerActionDisposition::Rejected);
    assert!(too_long_resp
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("128"));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    let entries = client.query_audit(50).await.unwrap();
    assert!(entries.iter().any(|e| {
        e.action == "power_action_v2"
            && e.allowed
            && e.detail.contains("op=op-sleep")
            && e.detail.contains("disposition=Executed")
            && e.detail.contains("executed=true")
    }));
    assert!(entries.iter().any(|e| {
        e.action == "power_action_v2"
            && e.allowed
            && e.detail.contains("op=op-sleep")
            && e.detail.contains("disposition=Duplicate")
            && e.detail.contains("duplicate=true")
    }));
    assert!(entries.iter().any(|e| {
        e.action == "power_action_v2"
            && e.allowed
            && e.detail.contains("op=op-sleep")
            && e.detail.contains("disposition=Conflict")
    }));
    assert!(entries.iter().any(|e| {
        e.action == "power_action_v2"
            && e.allowed
            && e.detail.contains("op=op-unack")
            && e.detail.contains("disposition=Rejected")
    }));
    assert!(entries.iter().any(|e| {
        e.action == "power_action_v2"
            && !e.allowed
            && e.detail.contains("op=<invalid>")
            && e.detail.contains("disposition=Rejected")
    }));

    client.close();
    let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
    let _ = std::fs::remove_dir_all(&audit_dir);
    client_ep.close().await;
    host_ep.close().await;
}

#[tokio::test]
async fn power_legacy_loopback_path_remains_byte_compatible_and_uses_injected_executor() {
    let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_endpoint_id = client_ep.endpoint_id().to_string();
    host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

    let mut acl = PeerAcl::default();
    acl.insert(
        &client_endpoint_id,
        PeerPermissions {
            power_control: true,
            ..Default::default()
        },
        None,
    );
    let fake = Arc::new(FakePowerExecutor {
        calls: AtomicUsize::new(0),
    });
    let executor: Arc<dyn PowerActionExecutor> = fake.clone();
    let ctx = TunnelHostContext::new(
        "PowerLegacyHost",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_allow_power_control(Arc::new(std::sync::atomic::AtomicBool::new(true)))
    .with_peer_acl(Arc::new(RwLock::new(acl)))
    .with_power_executor(executor);

    let host_addr = host_ep.endpoint_addr();
    let host_ep_bg = host_ep.clone();
    let host_task = tokio::spawn(async move {
        if let Ok(conn) = host_ep_bg.accept_once().await {
            serve_tunnel_connection(conn, ctx).await;
        }
    });

    let client = TunnelClient::new(client_ep.connect_tunnel(host_addr).await.unwrap());

    let legacy = client.power_action(RemotePowerAction::LockScreen).await;
    assert_eq!(legacy.unwrap(), "simulated confirmed recovery");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    client.close();
    let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
    client_ep.close().await;
    host_ep.close().await;
}

#[tokio::test]
async fn power_v2_loopback_concurrent_same_operation_id_executes_once() {
    let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
        .await
        .unwrap();
    let client_endpoint_id = client_ep.endpoint_id().to_string();
    host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

    let mut acl = PeerAcl::default();
    acl.insert(
        &client_endpoint_id,
        PeerPermissions {
            power_control: true,
            ..Default::default()
        },
        None,
    );
    let fake = Arc::new(FakePowerExecutor {
        calls: AtomicUsize::new(0),
    });
    let executor: Arc<dyn PowerActionExecutor> = fake.clone();
    let ctx = TunnelHostContext::new(
        "PowerConcurrentHost",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_allow_power_control(Arc::new(std::sync::atomic::AtomicBool::new(true)))
    .with_peer_acl(Arc::new(RwLock::new(acl)))
    .with_power_executor(executor);

    let host_addr = host_ep.endpoint_addr();
    let host_ep_bg = host_ep.clone();
    let host_task = tokio::spawn(async move {
        if let Ok(conn) = host_ep_bg.accept_once().await {
            serve_tunnel_connection(conn, ctx).await;
        }
    });

    let client = TunnelClient::new(client_ep.connect_tunnel(host_addr).await.unwrap());
    let req = request("op-concurrent", RemotePowerAction::Restart);
    let (first, second) = tokio::join!(
        client.power_action_v2(req.clone()),
        client.power_action_v2(req.clone())
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert!(matches!(
        (first.disposition, second.disposition),
        (
            PowerActionDisposition::Executed,
            PowerActionDisposition::Duplicate
        ) | (
            PowerActionDisposition::Duplicate,
            PowerActionDisposition::Executed
        )
    ));
    assert_eq!(first.outcome, Some(CorePowerOutcome::Recovered));
    assert_eq!(second.outcome, Some(CorePowerOutcome::Recovered));
    assert_eq!(first.executed as u8 + second.executed as u8, 1);
    assert_eq!(first.duplicate as u8 + second.duplicate as u8, 1);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    client.close();
    let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
    client_ep.close().await;
    host_ep.close().await;
}

async fn wait_for_audit_line(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    needle: &str,
    max: Duration,
) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + max;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return seen;
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some(line)) => {
                let matched = line.contains(needle);
                seen.push(line);
                if matched {
                    return seen;
                }
            }
            _ => return seen,
        }
    }
}

#[tokio::test]
async fn power_stream_gate_denies_unregistered_and_expired_peers_with_audit() {
    async fn assert_gate_denies(register_expired: bool, expected_detail: &str) {
        let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let client_endpoint_id = client_ep.endpoint_id().to_string();
        host_ep.set_allowed_peer_ids(vec![client_endpoint_id.clone()]);

        let (audit_tx, mut audit_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut acl = PeerAcl::default();
        if register_expired {
            acl.insert(
                &client_endpoint_id,
                PeerPermissions {
                    power_control: true,
                    ..Default::default()
                },
                Some(1),
            );
        }
        let fake = Arc::new(FakePowerExecutor {
            calls: AtomicUsize::new(0),
        });
        let executor: Arc<dyn PowerActionExecutor> = fake.clone();
        let ctx = TunnelHostContext::new(
            "PowerGateHost",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            Some(audit_tx),
        )
        .with_allow_power_control(Arc::new(std::sync::atomic::AtomicBool::new(true)))
        .with_peer_acl(Arc::new(RwLock::new(acl)))
        .with_power_executor(executor);

        let host_addr = host_ep.endpoint_addr();
        let host_ep_bg = host_ep.clone();
        let host_task = tokio::spawn(async move {
            if let Ok(conn) = host_ep_bg.accept_once().await {
                serve_tunnel_connection(conn, ctx).await;
            }
        });

        let client = TunnelClient::new(client_ep.connect_tunnel(host_addr).await.unwrap());
        let err = client
            .power_action_v2(request("op-blocked", RemotePowerAction::LockScreen))
            .await
            .expect_err("stream gate must deny before handler");
        assert!(
            matches!(err, aether_core::CoreError::Tunnel(_)),
            "unexpected error: {err}"
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        let seen = wait_for_audit_line(
            &mut audit_rx,
            "stream_access_denied",
            Duration::from_secs(2),
        )
        .await;
        assert!(
            seen.iter().any(|line| {
                line.contains("[DENY]")
                    && line.contains("stream_access_denied")
                    && line.contains("power_action")
                    && line.contains(expected_detail)
            }),
            "missing stream gate denial audit record: {seen:?}"
        );

        client.close();
        let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
        client_ep.close().await;
        host_ep.close().await;
    }

    assert_gate_denies(false, "peer is not in the authorized peer list").await;
    assert_gate_denies(true, "peer authorization has expired").await;
}
