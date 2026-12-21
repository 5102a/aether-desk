//! Loopback integration tests for NET-03 (direct/relay path selection, failover and failback)
//! and NET-05 (network/relay outage recovery, bounded reconnect, cancellation, idempotent
//! operation query/recovery). All endpoints bind `127.0.0.1` on ephemeral ports; no external
//! network, relay server, OS service, or GUI is touched. Temp directories are unique per test
//! and removed on completion.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aether_core::peer_acl::PeerAcl;
use aether_core::route_recovery::RouteRecoveryClient;
use aether_core::tunnel::{audit_peer_tag, serve_tunnel_connection, TunnelHostContext};
use aether_core::CoreError;
use aether_protocol::tunnel::{
    OperationAction, OperationStatus, OperationSubmitRequest, PeerPermissions, TunnelCapabilities,
};
use aether_transport::iroh_backend::AetherEndpoint;
use aether_transport::route_failover::{ActivePath, RoutePhase, RoutePolicy, RouteSwitchReason};
use aether_transport::session::TransportConfig;
use aether_transport::{EndpointAddr, EndpointId, SecretKey};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Instant};

struct HostHandle {
    endpoint: AetherEndpoint,
    task: JoinHandle<()>,
}

impl HostHandle {
    fn addr(&self) -> EndpointAddr {
        self.endpoint.endpoint_addr()
    }

    async fn stop(self) {
        let HostHandle { endpoint, task } = self;
        task.abort();
        let _ = task.await;
        endpoint.close().await;
    }
}

fn host_context(name: &str) -> TunnelHostContext {
    TunnelHostContext::new(
        name,
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
}

fn register_peer(ctx: &TunnelHostContext, peer_id: &EndpointId, permissions: PeerPermissions) {
    ctx.peer_acl
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(&peer_id.to_string(), permissions, None);
}

async fn spawn_host_with_key(
    host_secret: SecretKey,
    allowed_client: EndpointId,
    ctx: TunnelHostContext,
) -> HostHandle {
    let mut cfg = TransportConfig::loopback();
    cfg.allowed_peer_ids.push(allowed_client.to_string());
    let endpoint = AetherEndpoint::bind(cfg, Some(host_secret))
        .await
        .expect("bind loopback host endpoint");
    let accept_ep = endpoint.clone();
    let task = tokio::spawn(async move {
        while let Ok(conn) = accept_ep.accept_authorized().await {
            if conn.is_tunnel() {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    serve_tunnel_connection(conn, ctx).await;
                });
            }
        }
    });
    HostHandle { endpoint, task }
}

async fn bind_client(secret: SecretKey) -> AetherEndpoint {
    AetherEndpoint::bind(TransportConfig::loopback(), Some(secret))
        .await
        .expect("bind loopback client endpoint")
}

fn test_policy() -> RoutePolicy {
    RoutePolicy {
        direct_failure_threshold: 1,
        direct_recovery_threshold: 2,
        relay_failure_threshold: 1,
        min_switch_cooldown_ms: 0,
        reconnect_base_ms: 5,
        reconnect_max_ms: 20,
        max_reconnect_attempts: 3,
        probe_interval_ms: 20,
        probe_timeout_ms: 300,
        connect_timeout_ms: 400,
        direct_timeout_ms: 5_000,
        operation_timeout_ms: 3_000,
        max_operation_recovery_rounds: 4,
    }
}

fn unique_temp_dir(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "aether-net0305-{}-{}-{}",
        std::process::id(),
        label,
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create unique temp dir");
    dir
}

fn non_empty_line_count(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|content| {
            content
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
        })
        .unwrap_or(0)
}

async fn wait_for_file_contains(path: &Path, needle: &str, max: Duration) -> bool {
    let deadline = Instant::now() + max;
    loop {
        if let Ok(content) = tokio::fs::read_to_string(path).await {
            if content.contains(needle) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn net03_direct_preferred_relay_fallback_and_failback_preserve_session_and_operations() {
    let run = async {
        let host_secret = SecretKey::generate();
        let host_id = host_secret.public();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let ctx = host_context("net03-host");
        register_peer(&ctx, &client_id, PeerPermissions::default());
        let host = spawn_host_with_key(host_secret, client_id, ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery = RouteRecoveryClient::connect(client_ep, host.addr(), test_policy())
            .await
            .expect("connect route recovery client");

        // (a) Direct path is preferred when available.
        let initial = recovery.route_status();
        assert_eq!(initial.phase, RoutePhase::DirectActive);
        assert_eq!(initial.active_path, Some(ActivePath::Direct));
        assert_eq!(initial.last_reason, Some(RouteSwitchReason::InitialDirect));
        assert_eq!(initial.switch_count, 1);
        assert!(recovery.has_direct_link());
        assert_eq!(recovery.remote_id(), host_id);
        let generation_before = recovery.session_generation();
        assert_eq!(generation_before, 1);

        let _ = recovery
            .client()
            .expect("session client")
            .ping()
            .await
            .expect("ping over direct");
        let dir = unique_temp_dir("net03");
        let file = dir.join("direct-op.log");
        let direct_action = OperationAction::AppendFile {
            path: file.to_string_lossy().into_owned(),
            contents: "direct-1\n".into(),
        };
        let direct_record = recovery
            .run_operation("op-net03-direct", direct_action.clone())
            .await
            .expect("execute operation over direct path");
        assert_eq!(direct_record.status, OperationStatus::Succeeded);
        assert_eq!(direct_record.execution_count, 1);
        assert_eq!(direct_record.exit_code, Some(0));
        assert_eq!(non_empty_line_count(&file), 1);
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&client_id.to_string(), "op-net03-direct"),
            1
        );

        // (b) Direct path blocked/lost with a healthy baseline -> relay fallback, same session.
        recovery.set_allow_direct(false);
        assert!(recovery.detach_direct_link(b"simulated direct path loss"));
        let fallback = recovery
            .refresh_route()
            .await
            .expect("refresh after direct loss");
        assert_eq!(fallback.phase, RoutePhase::RelayActive);
        assert_eq!(fallback.active_path, Some(ActivePath::Relay));
        assert_eq!(fallback.last_reason, Some(RouteSwitchReason::DirectFailed));
        assert_eq!(fallback.switch_count, 2);
        assert!(!recovery.has_direct_link());
        assert_eq!(
            recovery.session_generation(),
            generation_before,
            "path switch must preserve the logical session"
        );
        assert_eq!(recovery.remote_id(), host_id);
        let _ = recovery
            .client()
            .expect("session client")
            .ping()
            .await
            .expect("ping over relay fallback");
        let cached = recovery
            .run_operation("op-net03-direct", direct_action.clone())
            .await
            .expect("cached operation still available");
        assert_eq!(cached, direct_record);
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&client_id.to_string(), "op-net03-direct"),
            1,
            "cached replay must not resubmit to host"
        );
        assert_eq!(non_empty_line_count(&file), 1);
        let relay_file = dir.join("relay-op.log");
        let relay_record = recovery
            .run_operation(
                "op-net03-relay",
                OperationAction::AppendFile {
                    path: relay_file.to_string_lossy().into_owned(),
                    contents: "relay-1\n".into(),
                },
            )
            .await
            .expect("execute operation over relay path");
        assert_eq!(relay_record.status, OperationStatus::Succeeded);
        assert_eq!(relay_record.execution_count, 1);
        assert_eq!(non_empty_line_count(&relay_file), 1);

        // (c) Direct path recovers: one healthy observation is below the recovery threshold, the
        // second fails back to Direct with the same session and preserved operation journal.
        recovery.set_allow_direct(true);
        let promoted = recovery.promote_direct().await.expect("promote direct");
        assert_eq!(promoted.phase, RoutePhase::RelayActive);
        assert_eq!(promoted.last_reason, Some(RouteSwitchReason::DirectFailed));
        assert!(recovery.has_direct_link());
        let recovered = recovery
            .refresh_route()
            .await
            .expect("refresh after direct recovery");
        assert_eq!(recovered.phase, RoutePhase::DirectActive);
        assert_eq!(recovered.active_path, Some(ActivePath::Direct));
        assert_eq!(
            recovered.last_reason,
            Some(RouteSwitchReason::DirectRecovered)
        );
        assert_eq!(recovered.switch_count, 3);
        assert_eq!(
            recovery.session_generation(),
            generation_before,
            "failback must preserve the logical session"
        );
        assert_eq!(recovery.remote_id(), host_id);
        let _ = recovery
            .client()
            .expect("session client")
            .ping()
            .await
            .expect("ping over recovered direct path");
        assert_eq!(
            recovery
                .run_operation("op-net03-direct", direct_action)
                .await
                .expect("cached operation after failback"),
            direct_record
        );
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&client_id.to_string(), "op-net03-relay"),
            1
        );
        let failback_file = dir.join("failback-op.log");
        let failback_record = recovery
            .run_operation(
                "op-net03-direct-2",
                OperationAction::AppendFile {
                    path: failback_file.to_string_lossy().into_owned(),
                    contents: "direct-again\n".into(),
                },
            )
            .await
            .expect("execute operation after failback");
        assert_eq!(failback_record.status, OperationStatus::Succeeded);
        assert_eq!(non_empty_line_count(&failback_file), 1);

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(90), run)
        .await
        .expect("NET-03 loopback test timed out");
}

#[tokio::test]
async fn net05_network_switch_rebinds_same_identity_and_recovers_session() {
    let run = async {
        let host_secret = SecretKey::generate();
        let host_id = host_secret.public();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let ctx = host_context("net05-switch-host");
        register_peer(&ctx, &client_id, PeerPermissions::default());
        let host = spawn_host_with_key(host_secret, client_id, ctx.clone()).await;
        let old_endpoint = bind_client(client_secret.clone()).await;
        assert_eq!(old_endpoint.endpoint_id(), client_id);
        let recovery = RouteRecoveryClient::connect_with_direct(
            old_endpoint,
            host.addr(),
            test_policy(),
            false,
        )
        .await
        .expect("connect relay-only client");
        assert_eq!(recovery.route_status().phase, RoutePhase::RelayActive);
        assert_eq!(recovery.remote_id(), host_id);
        let generation_before = recovery.session_generation();
        assert_eq!(generation_before, 1);

        // Network switch: a new local endpoint is bound with the SAME persisted client identity,
        // the old endpoint/session is dropped, and the client reconnects to the same Host identity.
        let new_endpoint = bind_client(client_secret).await;
        assert_eq!(new_endpoint.endpoint_id(), client_id);
        recovery.replace_endpoint(new_endpoint).await;
        let disconnected = recovery.route_status();
        assert_eq!(disconnected.phase, RoutePhase::Reconnecting);
        assert_eq!(disconnected.active_path, None);
        assert_eq!(
            disconnected.last_reason,
            Some(RouteSwitchReason::ConnectionLost)
        );
        assert!(recovery.client().is_none());

        let reconnected = recovery
            .reconnect()
            .await
            .expect("reconnect after network switch");
        assert_eq!(reconnected.phase, RoutePhase::RelayActive);
        assert_eq!(reconnected.active_path, Some(ActivePath::Relay));
        assert_eq!(
            reconnected.last_reason,
            Some(RouteSwitchReason::ReconnectedRelay)
        );
        assert_eq!(recovery.session_generation(), generation_before + 1);
        assert_eq!(recovery.remote_id(), host_id);
        let _ = recovery
            .client()
            .expect("session client")
            .ping()
            .await
            .expect("ping after network switch");

        let dir = unique_temp_dir("net05-switch");
        let file = dir.join("after-switch.log");
        let record = recovery
            .run_operation(
                "op-net05-switch",
                OperationAction::AppendFile {
                    path: file.to_string_lossy().into_owned(),
                    contents: "after-switch\n".into(),
                },
            )
            .await
            .expect("operation after network switch");
        assert_eq!(record.status, OperationStatus::Succeeded);
        assert_eq!(record.execution_count, 1);
        assert_eq!(non_empty_line_count(&file), 1);
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&client_id.to_string(), "op-net05-switch"),
            1
        );

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(90), run)
        .await
        .expect("NET-05 network switch test timed out");
}

#[tokio::test]
async fn net05_no_backup_path_enters_reconnecting_then_unavailable_and_recovers() {
    let run = async {
        let host_secret = SecretKey::generate();
        let host_id = host_secret.public();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let ctx = host_context("net05-outage-host");
        register_peer(&ctx, &client_id, PeerPermissions::default());
        let host = spawn_host_with_key(host_secret.clone(), client_id, ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery =
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), test_policy(), false)
                .await
                .expect("connect relay-only client");
        assert_eq!(recovery.route_status().phase, RoutePhase::RelayActive);
        assert_eq!(recovery.remote_id(), host_id);

        // All paths gone: host closed, no direct path allowed. Reconnect must be bounded and end
        // in an explicit Unavailable state rather than reporting a fake success.
        host.stop().await;
        recovery.disconnect();
        assert_eq!(recovery.route_status().phase, RoutePhase::Reconnecting);
        let started = Instant::now();
        let err = recovery
            .reconnect()
            .await
            .expect_err("reconnect must fail when no path exists");
        assert!(
            err.to_string().contains("network unavailable"),
            "unexpected error: {err}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let unavailable = recovery.route_status();
        assert_eq!(unavailable.phase, RoutePhase::Unavailable);
        assert_eq!(unavailable.active_path, None);
        assert_eq!(
            unavailable.last_reason,
            Some(RouteSwitchReason::ReconnectExhausted)
        );
        assert_eq!(unavailable.switch_count, 1, "no path activation occurred");
        assert!(unavailable.reconnect_attempt > 3);
        assert_eq!(unavailable.next_retry_delay_ms, 0);
        assert!(recovery.client().is_none());

        // Host identity comes back (same key, same ledger context) on a new loopback port.
        let host2 = spawn_host_with_key(host_secret, client_id, ctx.clone()).await;
        recovery.update_target_addr(host2.addr());
        let recovered = recovery
            .recover_once()
            .await
            .expect("recover after host returns");
        assert_eq!(recovered.phase, RoutePhase::RelayActive);
        assert_eq!(recovered.active_path, Some(ActivePath::Relay));
        assert_eq!(
            recovered.last_reason,
            Some(RouteSwitchReason::RelayRecovered)
        );
        assert_eq!(recovered.switch_count, 2);
        assert_eq!(recovery.remote_id(), host_id);
        assert_eq!(recovery.session_generation(), 2);
        let _ = recovery
            .client()
            .expect("session client")
            .ping()
            .await
            .expect("ping after recovery");

        let dir = unique_temp_dir("net05-outage");
        let file = dir.join("after-outage.log");
        let record = recovery
            .run_operation(
                "op-net05-outage",
                OperationAction::AppendFile {
                    path: file.to_string_lossy().into_owned(),
                    contents: "after-outage\n".into(),
                },
            )
            .await
            .expect("operation after outage recovery");
        assert_eq!(record.status, OperationStatus::Succeeded);
        assert_eq!(record.execution_count, 1);
        assert_eq!(non_empty_line_count(&file), 1);
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&client_id.to_string(), "op-net05-outage"),
            1
        );

        recovery.shutdown().await;
        host2.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(90), run)
        .await
        .expect("NET-05 outage recovery test timed out");
}

#[tokio::test]
async fn net05_cancel_is_bounded_and_resume_allows_recovery() {
    let run = async {
        let host_secret = SecretKey::generate();
        let host_id = host_secret.public();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let ctx = host_context("net05-cancel-host");
        register_peer(&ctx, &client_id, PeerPermissions::default());
        let host = spawn_host_with_key(host_secret.clone(), client_id, ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let mut policy = test_policy();
        policy.reconnect_base_ms = 5_000;
        policy.reconnect_max_ms = 5_000;
        let recovery = Arc::new(
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), policy, false)
                .await
                .expect("connect relay-only client"),
        );
        assert_eq!(recovery.route_status().phase, RoutePhase::RelayActive);

        host.stop().await;
        recovery.disconnect();
        let clone = Arc::clone(&recovery);
        let handle = tokio::spawn(async move { clone.reconnect().await });
        sleep(Duration::from_millis(50)).await;
        let cancel_started = Instant::now();
        recovery.cancel();
        let result = timeout(Duration::from_secs(1), handle)
            .await
            .expect("cancel must wake the reconnect sleep promptly")
            .expect("reconnect task must join");
        let err = result.expect_err("cancelled reconnect must fail");
        assert!(
            err.to_string().contains("cancelled"),
            "unexpected cancel error: {err}"
        );
        assert!(cancel_started.elapsed() < Duration::from_secs(1));
        let cancelled = recovery.route_status();
        assert_eq!(cancelled.phase, RoutePhase::Unavailable);
        assert_eq!(cancelled.active_path, None);
        assert_eq!(cancelled.last_reason, Some(RouteSwitchReason::Cancelled));
        assert!(cancelled.cancelled);

        // Resume is an explicit transition; recovery works once a path is available again.
        recovery.resume().expect("resume route machine");
        let probing = recovery.route_status();
        assert_eq!(probing.phase, RoutePhase::Probing);
        assert_eq!(probing.last_reason, Some(RouteSwitchReason::Resumed));
        assert!(!probing.cancelled);

        let host2 = spawn_host_with_key(host_secret, client_id, ctx.clone()).await;
        recovery.update_target_addr(host2.addr());
        let recovered = recovery.recover_once().await.expect("recover after resume");
        assert_eq!(recovered.phase, RoutePhase::RelayActive);
        assert_eq!(recovered.active_path, Some(ActivePath::Relay));
        assert_eq!(recovered.last_reason, Some(RouteSwitchReason::InitialRelay));
        assert_eq!(recovery.remote_id(), host_id);

        recovery.shutdown().await;
        host2.stop().await;
    };
    timeout(Duration::from_secs(60), run)
        .await
        .expect("NET-05 cancel/resume test timed out");
}

#[tokio::test]
async fn net05_operation_query_prevents_duplicate_side_effects_after_receipt_loss() {
    let run = async {
        let host_secret = SecretKey::generate();
        let host_id = host_secret.public();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let ctx = host_context("net05-idempotent-host");
        register_peer(&ctx, &client_id, PeerPermissions::default());
        let host = spawn_host_with_key(host_secret, client_id, ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery = RouteRecoveryClient::connect(client_ep, host.addr(), test_policy())
            .await
            .expect("connect route recovery client");
        assert_eq!(recovery.route_status().phase, RoutePhase::DirectActive);

        let dir = unique_temp_dir("net05-idempotent");
        let file = dir.join("idempotent.log");
        let action = OperationAction::AppendFile {
            path: file.to_string_lossy().into_owned(),
            contents: "once\n".into(),
        };
        let op_id = "op-net05-receipt-loss";

        // Simulate a submission whose response is lost: the raw request is in flight when the
        // client task is aborted and the connection is closed, while the Host executes and records
        // the operation in its ledger.
        let raw_client = recovery.client().expect("session client");
        let in_flight_action = action.clone();
        let in_flight = tokio::spawn(async move {
            raw_client
                .submit_operation(OperationSubmitRequest {
                    operation_id: op_id.to_string(),
                    action: in_flight_action,
                })
                .await
        });
        assert!(
            wait_for_file_contains(&file, "once", Duration::from_secs(10)).await,
            "host must have applied the side effect before the client loses the receipt"
        );
        in_flight.abort();
        let _ = in_flight.await;
        recovery.disconnect();
        assert_eq!(recovery.route_status().phase, RoutePhase::Reconnecting);

        // Client recovery reconnects with the same identities, then QUERY-BEFORE-RETRY returns the
        // original record without re-executing the operation.
        let recovered = recovery
            .run_operation(op_id, action.clone())
            .await
            .expect("recover operation after lost receipt");
        assert_eq!(recovered.operation_id, op_id);
        assert_eq!(recovered.status, OperationStatus::Succeeded);
        assert_eq!(recovered.execution_count, 1);
        assert_eq!(recovered.exit_code, Some(0));
        assert_eq!(non_empty_line_count(&file), 1);
        let peer = client_id.to_string();
        let ledger = ctx.operation_ledger();
        assert_eq!(ledger.submit_attempts(&peer, op_id), 1);
        assert_eq!(
            ledger
                .query(&peer, op_id)
                .map(|record| record.execution_count),
            Some(1)
        );
        assert_eq!(recovery.remote_id(), host_id);
        assert!(recovery.session_generation() >= 2);

        // A duplicate raw submission is replayed from the ledger, never re-executed.
        let replay = recovery
            .client()
            .expect("session client")
            .submit_operation(OperationSubmitRequest {
                operation_id: op_id.to_string(),
                action: action.clone(),
            })
            .await
            .expect("duplicate submit replays");
        assert!(replay.ok && replay.found && replay.replayed);
        let replayed_record = replay.record.expect("replayed record");
        assert_eq!(replayed_record.execution_count, 1);
        assert_eq!(replayed_record.status, OperationStatus::Succeeded);
        assert_eq!(non_empty_line_count(&file), 1);
        assert_eq!(ledger.submit_attempts(&peer, op_id), 2);

        // Subsequent run_operation is served by the local cache with no additional host submit.
        let cached = recovery
            .run_operation(op_id, action.clone())
            .await
            .expect("local cached operation record");
        assert_eq!(cached, recovered);
        assert_eq!(ledger.submit_attempts(&peer, op_id), 2);

        // A fresh Exec operation executes once and returns captured stdout.
        let exec_record = recovery
            .run_operation(
                "op-net05-exec",
                OperationAction::Exec {
                    command: "echo aether-net05-op-ok".into(),
                    args: Vec::new(),
                    cwd: None,
                },
            )
            .await
            .expect("exec operation");
        assert_eq!(exec_record.status, OperationStatus::Succeeded);
        assert_eq!(exec_record.exit_code, Some(0));
        assert_eq!(exec_record.execution_count, 1);
        assert!(String::from_utf8_lossy(&exec_record.stdout).contains("aether-net05-op-ok"));
        assert_eq!(ledger.submit_attempts(&peer, "op-net05-exec"), 1);

        // Invalid operation ids are rejected before any host-side execution.
        assert!(recovery
            .run_operation("bad id/with spaces", action)
            .await
            .is_err());
        assert!(ledger.query(&peer, "bad id/with spaces").is_none());

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(90), run)
        .await
        .expect("NET-05 idempotent operation test timed out");
}

#[tokio::test]
async fn net03_supervisor_promotes_recovered_direct_path_and_stops_cleanly() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let ctx = host_context("net03-supervisor-host");
        register_peer(&ctx, &client_id, PeerPermissions::default());
        let host = spawn_host_with_key(host_secret, client_id, ctx).await;
        let client_ep = bind_client(client_secret).await;
        let recovery = Arc::new(
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), test_policy(), false)
                .await
                .expect("connect relay-only client"),
        );
        assert_eq!(recovery.route_status().phase, RoutePhase::RelayActive);
        assert_eq!(recovery.active_path(), Some(ActivePath::Relay));

        let supervisor = recovery.spawn_supervisor();
        recovery.set_allow_direct(true);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = recovery.route_status();
            if status.phase == RoutePhase::DirectActive {
                assert_eq!(status.active_path, Some(ActivePath::Direct));
                assert_eq!(status.last_reason, Some(RouteSwitchReason::DirectRecovered));
                assert!(recovery.has_direct_link());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "supervisor did not promote recovered direct path (status={status:?})"
            );
            sleep(Duration::from_millis(20)).await;
        }
        let _ = recovery
            .client()
            .expect("session client")
            .ping()
            .await
            .expect("ping after supervisor promotion");
        supervisor.stop().await;

        recovery.shutdown().await;
        host.stop().await;
    };
    timeout(Duration::from_secs(60), run)
        .await
        .expect("NET-03 supervisor test timed out");
}

fn host_context_with(
    name: &str,
    caps: Arc<RwLock<TunnelCapabilities>>,
    audit_tx: Option<mpsc::UnboundedSender<String>>,
    acl: Arc<RwLock<PeerAcl>>,
) -> TunnelHostContext {
    TunnelHostContext::new(name, caps, audit_tx).with_peer_acl(acl)
}

async fn spawn_host_with_peers(
    host_secret: SecretKey,
    allowed_clients: &[EndpointId],
    ctx: TunnelHostContext,
) -> HostHandle {
    let mut cfg = TransportConfig::loopback();
    for client in allowed_clients {
        cfg.allowed_peer_ids.push(client.to_string());
    }
    let endpoint = AetherEndpoint::bind(cfg, Some(host_secret))
        .await
        .expect("bind loopback host endpoint");
    let accept_ep = endpoint.clone();
    let task = tokio::spawn(async move {
        while let Ok(conn) = accept_ep.accept_authorized().await {
            if conn.is_tunnel() {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    serve_tunnel_connection(conn, ctx).await;
                });
            }
        }
    });
    HostHandle { endpoint, task }
}

/// Accepts authorized tunnel connections but never serves streams, modelling a silent black-hole
/// peer whose RPCs never produce a response.
async fn spawn_blackhole_host(host_secret: SecretKey, allowed_client: EndpointId) -> HostHandle {
    let mut cfg = TransportConfig::loopback();
    cfg.allowed_peer_ids.push(allowed_client.to_string());
    let endpoint = AetherEndpoint::bind(cfg, Some(host_secret))
        .await
        .expect("bind blackhole host endpoint");
    let accept_ep = endpoint.clone();
    let task = tokio::spawn(async move {
        let mut held_connections = Vec::new();
        while let Ok(conn) = accept_ep.accept_authorized().await {
            if conn.is_tunnel() {
                held_connections.push(conn);
            }
        }
    });
    HostHandle { endpoint, task }
}

async fn wait_for_audit_line(
    rx: &mut mpsc::UnboundedReceiver<String>,
    needle: &str,
    max: Duration,
) -> Vec<String> {
    let deadline = Instant::now() + max;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return seen;
        }
        match timeout(remaining, rx.recv()).await {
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
async fn net05_operation_submit_exec_denied_without_remote_terminal_permission() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let peer = client_id.to_string();
        let peer_tag = audit_peer_tag(&peer);
        let (audit_tx, mut audit_rx) = mpsc::unbounded_channel();
        let caps = Arc::new(RwLock::new(TunnelCapabilities {
            allow_remote_terminal: false,
            ..Default::default()
        }));
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write().unwrap_or_else(|e| e.into_inner()).insert(
            &peer,
            PeerPermissions::default(),
            None,
        );
        let ctx = host_context_with("net05-deny-exec-host", caps, Some(audit_tx), acl);
        let host = spawn_host_with_peers(host_secret, &[client_id], ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery =
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), test_policy(), false)
                .await
                .expect("connect route recovery client");

        let dir = unique_temp_dir("net05-deny-exec");
        let marker = dir.join("exec-marker.txt");
        let command = format!("echo executed > \"{}\"", marker.display());
        let err = recovery
            .run_operation(
                "op-denied-exec",
                OperationAction::Exec {
                    command: command.clone(),
                    args: Vec::new(),
                    cwd: None,
                },
            )
            .await
            .expect_err("Exec must be denied when allow_remote_terminal=false");
        assert!(
            matches!(&err, CoreError::PermissionDenied(_)),
            "unexpected error: {err}"
        );
        assert!(
            err.to_string()
                .contains("被控端未开启「允许远程终端与命令执行」权限"),
            "host capability denial reason must be reported: {err}"
        );
        assert!(!marker.exists(), "denied Exec must not run the command");
        assert!(ctx
            .operation_ledger()
            .query(&peer, "op-denied-exec")
            .is_none());
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-denied-exec"),
            0
        );
        let seen = wait_for_audit_line(
            &mut audit_rx,
            "op-denied-exec exec denied",
            Duration::from_secs(2),
        )
        .await;
        assert!(
            seen.iter().any(|line| {
                line.contains("[DENY]")
                    && line.contains("operation_submit")
                    && line.contains(&format!("({peer_tag})"))
                    && line.contains(
                        "op-denied-exec exec denied reason=被控端未开启「允许远程终端与命令执行」权限",
                    )
                    && line.contains("command=len=")
                    && line.contains("sha256=")
            }),
            "missing DENY audit record: {seen:?}"
        );
        assert!(
            seen.iter().all(|line| !line.contains(&command)),
            "structured audit must not leak the raw command: {seen:?}"
        );

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(30), run)
        .await
        .expect("NET-05 denied Exec test timed out");
}

#[tokio::test]
async fn net05_operation_submit_exec_denied_for_view_only_peer_with_audit() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let peer = client_id.to_string();
        let peer_tag = audit_peer_tag(&peer);
        let (audit_tx, mut audit_rx) = mpsc::unbounded_channel();
        let caps = Arc::new(RwLock::new(TunnelCapabilities {
            allow_remote_terminal: true,
            ..Default::default()
        }));
        let permissions = PeerPermissions::view_only();
        assert!(
            !permissions.remote_terminal,
            "view_only must lack remote_terminal for this test"
        );
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(&peer, permissions, None);
        let ctx = host_context_with(
            "net05-deny-exec-peer-host",
            caps,
            Some(audit_tx),
            Arc::clone(&acl),
        );
        let host = spawn_host_with_peers(host_secret, &[client_id], ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery =
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), test_policy(), false)
                .await
                .expect("connect route recovery client");

        let dir = unique_temp_dir("net05-deny-exec-peer");
        let denied_marker = dir.join("denied-exec-marker.txt");
        let denied_command = format!("echo executed > \"{}\"", denied_marker.display());
        let err = recovery
            .run_operation(
                "op-denied-exec-peer-acl",
                OperationAction::Exec {
                    command: denied_command.clone(),
                    args: Vec::new(),
                    cwd: None,
                },
            )
            .await
            .expect_err(
                "Exec must be denied when the peer's ACL lacks remote_terminal even if host allows it",
            );
        assert!(
            matches!(&err, CoreError::PermissionDenied(_)),
            "unexpected error: {err}"
        );
        assert!(
            err.to_string().contains("当前授权设备"),
            "peer ACL denial reason must be distinguished from host capability denial: {err}"
        );
        assert!(
            !denied_marker.exists(),
            "denied Exec must not run the command"
        );
        assert!(ctx
            .operation_ledger()
            .query(&peer, "op-denied-exec-peer-acl")
            .is_none());
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-denied-exec-peer-acl"),
            0
        );
        let seen = wait_for_audit_line(
            &mut audit_rx,
            "op-denied-exec-peer-acl exec denied",
            Duration::from_secs(2),
        )
        .await;
        assert!(
            seen.iter().any(|line| {
                line.contains("[DENY]")
                    && line.contains("operation_submit")
                    && line.contains(&format!("({peer_tag})"))
                    && line.contains("op-denied-exec-peer-acl exec denied reason=权限不足")
                    && line.contains("command=len=")
                    && line.contains("sha256=")
                    && !line.contains("被控端未开启")
            }),
            "missing peer ACL DENY audit record: {seen:?}"
        );
        assert!(
            seen.iter().all(|line| !line.contains(&denied_command)),
            "structured audit must not leak the raw command: {seen:?}"
        );

        // Positive control: once the peer has remote_terminal permission, Exec succeeds and the
        // same ACL-backed gate no longer blocks it.
        assert!(acl
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .update_permissions(&peer, PeerPermissions::default()));
        let allowed_marker = dir.join("allowed-exec-marker.txt");
        let record = recovery
            .run_operation(
                "op-allowed-exec-peer-acl",
                OperationAction::Exec {
                    command: format!("echo executed > \"{}\"", allowed_marker.display()),
                    args: Vec::new(),
                    cwd: None,
                },
            )
            .await
            .expect("Exec must succeed after granting peer remote_terminal");
        assert_eq!(record.status, OperationStatus::Succeeded);
        assert_eq!(record.execution_count, 1);
        assert!(allowed_marker.exists(), "allowed Exec must run the command");
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-allowed-exec-peer-acl"),
            1
        );

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(30), run)
        .await
        .expect("NET-05 peer ACL denied Exec test timed out");
}

#[tokio::test]
async fn net05_unregistered_peer_denied_at_stream_gate_with_audit() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let (audit_tx, mut audit_rx) = mpsc::unbounded_channel();
        let caps = Arc::new(RwLock::new(TunnelCapabilities::default()));
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        let ctx = host_context_with("net05-unregistered-peer-host", caps, Some(audit_tx), acl);
        let host = spawn_host_with_peers(host_secret, &[client_id], ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery =
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), test_policy(), false)
                .await
                .expect("connect route recovery client");
        let dir = unique_temp_dir("net05-unregistered-peer");
        let file = dir.join("must-not-exist.log");
        let peer = client_id.to_string();
        let err = recovery
            .client()
            .expect("session client")
            .submit_operation(OperationSubmitRequest {
                operation_id: "op-unregistered".to_string(),
                action: OperationAction::AppendFile {
                    path: file.to_string_lossy().into_owned(),
                    contents: "must-not-write\n".into(),
                },
            })
            .await
            .expect_err("unregistered peer must be denied at stream gate");
        assert!(
            matches!(err, CoreError::Tunnel(_)),
            "unexpected error: {err}"
        );
        assert!(!file.exists(), "denied stream must not write a file");
        assert!(ctx
            .operation_ledger()
            .query(&peer, "op-unregistered")
            .is_none());
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-unregistered"),
            0
        );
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
                    && line.contains("operation_submit: peer is not in the authorized peer list")
            }),
            "missing stream gate denial audit record: {seen:?}"
        );

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(30), run)
        .await
        .expect("NET-05 unregistered peer gate test timed out");
}

#[tokio::test]
async fn net05_operation_submit_append_file_denied_by_capability_or_peer_permission() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let (audit_tx, mut audit_rx) = mpsc::unbounded_channel();
        let caps = Arc::new(RwLock::new(TunnelCapabilities::default()));
        let peer = client_id.to_string();
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        acl.write().unwrap_or_else(|e| e.into_inner()).insert(
            &peer,
            PeerPermissions::default(),
            None,
        );
        let ctx = host_context_with(
            "net05-deny-append-host",
            Arc::clone(&caps),
            Some(audit_tx),
            Arc::clone(&acl),
        );
        let host = spawn_host_with_peers(host_secret, &[client_id], ctx.clone()).await;
        let client_ep = bind_client(client_secret).await;
        let recovery =
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), test_policy(), false)
                .await
                .expect("connect route recovery client");

        let dir = unique_temp_dir("net05-deny-append");
        let file = dir.join("denied.log");
        let action = OperationAction::AppendFile {
            path: file.to_string_lossy().into_owned(),
            contents: "must-not-write\n".into(),
        };

        // (a) Host capability allow_file_transfer=false rejects AppendFile.
        caps.write()
            .unwrap_or_else(|e| e.into_inner())
            .allow_file_transfer = false;
        let err = recovery
            .run_operation("op-denied-append-caps", action.clone())
            .await
            .expect_err("AppendFile must be denied when allow_file_transfer=false");
        assert!(
            matches!(err, CoreError::PermissionDenied(_)),
            "unexpected error: {err}"
        );
        assert!(!file.exists(), "denied AppendFile must not create a file");
        assert!(ctx
            .operation_ledger()
            .query(&peer, "op-denied-append-caps")
            .is_none());
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-denied-append-caps"),
            0
        );
        let seen = wait_for_audit_line(
            &mut audit_rx,
            "op-denied-append-caps append_file denied",
            Duration::from_secs(2),
        )
        .await;
        assert!(
            seen.iter().any(|line| {
                line.contains("[DENY]")
                    && line.contains("operation_submit")
                    && line.contains("op-denied-append-caps append_file denied")
            }),
            "missing DENY audit record: {seen:?}"
        );

        // (b) Capability allowed but per-peer file_transfer=false rejects AppendFile.
        caps.write()
            .unwrap_or_else(|e| e.into_inner())
            .allow_file_transfer = true;
        assert!(acl
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .update_permissions(
                &peer,
                PeerPermissions {
                    file_transfer: false,
                    ..Default::default()
                },
            ));
        let err = recovery
            .run_operation("op-denied-append-perms", action.clone())
            .await
            .expect_err("AppendFile must be denied when peer file_transfer=false");
        assert!(
            matches!(err, CoreError::PermissionDenied(_)),
            "unexpected error: {err}"
        );
        assert!(!file.exists(), "denied AppendFile must not create a file");
        assert!(ctx
            .operation_ledger()
            .query(&peer, "op-denied-append-perms")
            .is_none());
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-denied-append-perms"),
            0
        );
        let seen = wait_for_audit_line(
            &mut audit_rx,
            "op-denied-append-perms append_file denied",
            Duration::from_secs(2),
        )
        .await;
        assert!(
            seen.iter().any(|line| {
                line.contains("[DENY]")
                    && line.contains("operation_submit")
                    && line.contains("op-denied-append-perms append_file denied")
            }),
            "missing DENY audit record: {seen:?}"
        );

        // (c) Positive control: restoring peer permission allows AppendFile exactly once.
        assert!(acl
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .update_permissions(&peer, PeerPermissions::default()));
        let record = recovery
            .run_operation("op-allowed-append", action)
            .await
            .expect("allowed AppendFile succeeds");
        assert_eq!(record.status, OperationStatus::Succeeded);
        assert_eq!(record.execution_count, 1);
        assert_eq!(non_empty_line_count(&file), 1);
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&peer, "op-allowed-append"),
            1
        );

        recovery.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(30), run)
        .await
        .expect("NET-05 denied AppendFile test timed out");
}

#[tokio::test]
async fn net05_operation_ledger_is_scoped_per_peer_for_query_and_replay() {
    let run = async {
        let host_secret = SecretKey::generate();
        let secret_a = SecretKey::generate();
        let secret_b = SecretKey::generate();
        let id_a = secret_a.public();
        let id_b = secret_b.public();
        let ctx = host_context("net05-peer-isolation-host");
        register_peer(&ctx, &id_a, PeerPermissions::default());
        register_peer(&ctx, &id_b, PeerPermissions::default());
        let host = spawn_host_with_peers(host_secret, &[id_a, id_b], ctx.clone()).await;
        let ep_a = bind_client(secret_a).await;
        let ep_b = bind_client(secret_b).await;
        let recovery_a =
            RouteRecoveryClient::connect_with_direct(ep_a, host.addr(), test_policy(), false)
                .await
                .expect("connect peer A");
        let recovery_b =
            RouteRecoveryClient::connect_with_direct(ep_b, host.addr(), test_policy(), false)
                .await
                .expect("connect peer B");

        let dir = unique_temp_dir("net05-peer-isolation");
        let file_a = dir.join("a.log");
        let file_b = dir.join("b.log");
        let action_a = OperationAction::AppendFile {
            path: file_a.to_string_lossy().into_owned(),
            contents: "from-a\n".into(),
        };
        let action_b = OperationAction::AppendFile {
            path: file_b.to_string_lossy().into_owned(),
            contents: "from-b\n".into(),
        };
        let op_id = "op-shared-id";

        let record_a = recovery_a
            .run_operation(op_id, action_a)
            .await
            .expect("peer A operation");
        assert_eq!(record_a.status, OperationStatus::Succeeded);
        assert_eq!(record_a.execution_count, 1);
        assert_eq!(non_empty_line_count(&file_a), 1);
        assert_eq!(non_empty_line_count(&file_b), 0);

        // Peer B querying the same operation id must not observe peer A's ledger entry.
        let query_b = recovery_b
            .client()
            .expect("peer B client")
            .query_operation(op_id)
            .await
            .expect("peer B query");
        assert!(query_b.ok);
        assert!(!query_b.found);
        assert!(query_b.record.is_none());

        // Peer B can execute the same operation id for its own peer scope.
        let record_b = recovery_b
            .run_operation(op_id, action_b.clone())
            .await
            .expect("peer B operation");
        assert_eq!(record_b.status, OperationStatus::Succeeded);
        assert_eq!(record_b.execution_count, 1);
        assert_eq!(non_empty_line_count(&file_a), 1);
        assert_eq!(non_empty_line_count(&file_b), 1);

        // Peer A still reads its own record; peer B's duplicate replays only peer B's entry.
        let query_a = recovery_a
            .client()
            .expect("peer A client")
            .query_operation(op_id)
            .await
            .expect("peer A query");
        assert!(query_a.ok && query_a.found);
        assert_eq!(query_a.record.expect("peer A record").execution_count, 1);
        let replay_b = recovery_b
            .client()
            .expect("peer B client")
            .submit_operation(OperationSubmitRequest {
                operation_id: op_id.to_string(),
                action: action_b,
            })
            .await
            .expect("peer B duplicate replay");
        assert!(replay_b.ok && replay_b.found && replay_b.replayed);
        assert_eq!(non_empty_line_count(&file_a), 1);
        assert_eq!(non_empty_line_count(&file_b), 1);
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&id_a.to_string(), op_id),
            1
        );
        assert_eq!(
            ctx.operation_ledger()
                .submit_attempts(&id_b.to_string(), op_id),
            2
        );

        recovery_a.shutdown().await;
        recovery_b.shutdown().await;
        host.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    };
    timeout(Duration::from_secs(30), run)
        .await
        .expect("NET-05 peer isolation test timed out");
}

#[tokio::test]
async fn net05_cancel_bounds_in_flight_operation_rpc() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let host = spawn_blackhole_host(host_secret, client_id).await;
        let client_ep = bind_client(client_secret).await;
        let mut policy = test_policy();
        policy.probe_timeout_ms = 5_000;
        policy.operation_timeout_ms = 10_000;
        policy.max_operation_recovery_rounds = 2;
        let recovery = Arc::new(
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), policy, false)
                .await
                .expect("connect blackhole host"),
        );
        assert_eq!(recovery.route_status().phase, RoutePhase::RelayActive);

        let operation_recovery = Arc::clone(&recovery);
        let operation = tokio::spawn(async move {
            operation_recovery
                .run_operation(
                    "op-blackhole-cancel",
                    OperationAction::Exec {
                        command: "echo never".into(),
                        args: Vec::new(),
                        cwd: None,
                    },
                )
                .await
        });
        sleep(Duration::from_millis(100)).await;
        let started = Instant::now();
        recovery.cancel();
        let result = timeout(Duration::from_secs(1), operation)
            .await
            .expect("cancel must bound the in-flight RPC")
            .expect("operation task join");
        let err = result.expect_err("cancelled operation must not succeed");
        assert!(
            err.to_string().contains("cancelled"),
            "unexpected error: {err}"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        let status = recovery.route_status();
        assert_eq!(status.phase, RoutePhase::Unavailable);
        assert!(status.cancelled);

        recovery.shutdown().await;
        host.stop().await;
    };
    timeout(Duration::from_secs(20), run)
        .await
        .expect("NET-05 cancel RPC test timed out");
}

#[tokio::test]
async fn net05_operation_query_timeout_is_bounded_on_silent_peer() {
    let run = async {
        let host_secret = SecretKey::generate();
        let client_secret = SecretKey::generate();
        let client_id = client_secret.public();
        let host = spawn_blackhole_host(host_secret, client_id).await;
        let client_ep = bind_client(client_secret).await;
        let mut policy = test_policy();
        policy.probe_timeout_ms = 150;
        policy.operation_timeout_ms = 500;
        policy.max_operation_recovery_rounds = 1;
        let recovery =
            RouteRecoveryClient::connect_with_direct(client_ep, host.addr(), policy, false)
                .await
                .expect("connect blackhole host");

        let started = Instant::now();
        let err = recovery
            .run_operation(
                "op-blackhole-timeout",
                OperationAction::Exec {
                    command: "echo never".into(),
                    args: Vec::new(),
                    cwd: None,
                },
            )
            .await
            .expect_err("silent query must time out");
        let elapsed = started.elapsed();
        assert!(
            err.to_string().contains("timed out"),
            "unexpected error: {err}"
        );
        assert!(
            elapsed >= Duration::from_millis(100),
            "query timeout returned too early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "query timeout was not bounded: {elapsed:?}"
        );

        recovery.shutdown().await;
        host.stop().await;
    };
    timeout(Duration::from_secs(15), run)
        .await
        .expect("NET-05 query timeout test timed out");
}
