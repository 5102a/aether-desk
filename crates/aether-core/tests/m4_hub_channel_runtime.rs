//! M4 runtime channel loopback evidence: local gateway auth/Origin rejection, remote discovery
//! over the E2EE QUIC tunnel, single-chat and scoped broadcast dispatch with per-receiver
//! receipts, idempotent replay/conflict, cross-device denial, and HITL ticket binding.
//!
//! All networking is loopback (`127.0.0.1`) with temporary directories and fake CLI scripts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aether_core::agent_hub::a2a::build_message_rpc_request;
use aether_core::agent_hub::access::AccessTier;
use aether_core::agent_hub::dispatch::{
    DispatchReceipt, DispatchRequest, DispatchTarget, RecipientStatus,
};
use aether_core::agent_hub::gateway::load_live_gateway_descriptor;
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{now_unix_secs, DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::audit::AuditLogger;
use aether_core::peer_acl::PeerAcl;
use aether_core::protocol::approval::{
    ApprovalDecisionPayload, ApprovalMode, ApprovalState, ConfirmationChannel, HitlErrorCode,
};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::SecretKey;
use aether_core::tunnel::{serve_tunnel_connection, TunnelHostContext};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SHELL_SCRIPT_DIR: &str = "d=${0%/*}; if [ \"$d\" = \"$0\" ]; then d=.; fi";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "aether-m4-channel-{tag}-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write_fake_exec_cli(scripts_dir: &Path, id: &str) -> (LocalAgentConfig, PathBuf) {
    let log_path = scripts_dir.join(format!("{id}.log"));
    let script_path = if cfg!(windows) {
        let p = scripts_dir.join(format!("{id}.cmd"));
        let script = format!("@echo off\r\n>>\"%~dp0{id}.log\" echo %*\r\necho ECHO:%~1\r\n");
        std::fs::write(&p, script).unwrap();
        p
    } else {
        let p = scripts_dir.join(id);
        let script = format!(
            "#!/bin/sh\n{SHELL_SCRIPT_DIR}\necho \"$@\" >> \"$d/{id}.log\"\necho \"ECHO:$1\"\n"
        );
        std::fs::write(&p, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    let cfg = LocalAgentConfig {
        id: id.to_string(),
        name: format!("Fake {id}"),
        description: format!("Fake custom CLI agent {id}"),
        adapter: LocalAgentAdapter::CustomCli,
        enabled: true,
        expose_to_peers: true,
        executable: script_path.to_string_lossy().to_string(),
        extra_args: vec!["{prompt}".to_string()],
        skills: vec!["echo".to_string()],
        auto_approve: false,
        ..Default::default()
    };
    (cfg, log_path)
}

fn exec_count(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|raw| raw.lines().map(str::trim).filter(|l| !l.is_empty()).count())
        .unwrap_or(0)
}

async fn raw_http(
    addr: &str,
    request: String,
) -> Result<(u16, String), Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await?;
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((status, body))
}

fn http_get(addr: &str, path: &str, headers: &[(&str, &str)]) -> String {
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("Content-Length: 0\r\n\r\n");
    req
}

fn http_post(addr: &str, path: &str, headers: &[(&str, &str)], body: &str) -> String {
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    req
}

#[tokio::test]
async fn m4_gateway_auth_origin_rejection_and_descriptor_permissions() {
    let tmp = TempDir::new("gateway-auth");
    let mut cfg = DeskAppConfig {
        device_name: "Loopback-Gateway".into(),
        ..Default::default()
    };
    cfg.agent_hub.local_http_port = 0;
    let hub = AgentHubService::new(
        SecretKey::generate().public().to_string(),
        &cfg,
        None,
        tmp.path.join("artifacts"),
        Some(AuditLogger::new(tmp.path.join("audit.jsonl"))),
    );
    let desc_path = tmp.path.join("agent-hub.json");
    let gw = hub
        .start_local_gateway(desc_path.clone())
        .await
        .expect("start gateway");
    let addr = gw.descriptor.bind_addr.clone();
    let token = gw.descriptor.auth_token.clone();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&desc_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "agent-hub.json must be owner-only (0600)");
    }
    let _live = load_live_gateway_descriptor(&desc_path)
        .await
        .expect("descriptor readable");

    // Missing / wrong bearer token is rejected.
    let (status, _) = raw_http(&addr, http_get(&addr, "/hub/v1/status", &[]))
        .await
        .unwrap();
    assert_eq!(status, 401);
    let (status, _) = raw_http(
        &addr,
        http_get(
            &addr,
            "/hub/v1/status",
            &[("Authorization", "Bearer wrong")],
        ),
    )
    .await
    .unwrap();
    assert_eq!(status, 401);

    // `/health` is an unauthenticated probe, but any browser Origin is still rejected.
    let (status, body) = raw_http(&addr, http_get(&addr, "/health", &[]))
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("\"ok\":true"));
    for origin in [
        "http://localhost:3000",
        "http://127.0.0.1:3000",
        "https://evil.example",
    ] {
        let (status, _) = raw_http(&addr, http_get(&addr, "/health", &[("Origin", origin)]))
            .await
            .unwrap();
        assert_eq!(status, 403, "browser Origin {origin} must be rejected");
        let (status, _) = raw_http(
            &addr,
            http_get(
                &addr,
                "/hub/v1/status",
                &[("Authorization", "Bearer wrong"), ("Origin", origin)],
            ),
        )
        .await
        .unwrap();
        assert_eq!(status, 403);
    }

    // Correct bearer without Origin succeeds; dispatch route validates payload shape.
    let auth = format!("Bearer {token}");
    let (status, body) = raw_http(
        &addr,
        http_get(&addr, "/hub/v1/status", &[("Authorization", &auth)]),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    let snap: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(snap["gateway_running"].as_bool(), Some(true));

    let (status, body) = raw_http(
        &addr,
        http_post(
            &addr,
            "/hub/v1/dispatch",
            &[
                ("Authorization", &auth),
                ("Content-Type", "application/json"),
            ],
            "not-json",
        ),
    )
    .await
    .unwrap();
    assert_eq!(status, 400);
    assert!(body.contains("invalid DispatchRequest"));

    let (status, _) = raw_http(
        &addr,
        http_post(
            &addr,
            "/hub/v1/dispatch",
            &[("Content-Type", "application/json")],
            "{}",
        ),
    )
    .await
    .unwrap();
    assert_eq!(status, 401);

    drop(gw);
    assert!(!desc_path.exists(), "gateway drop removes agent-hub.json");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m4_gateway_discovery_remote_dispatch_receipts_idempotency_and_denial() {
    let tmp = TempDir::new("remote-dispatch");
    let scripts = tmp.path.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let (alpha_cfg, alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (beta_cfg, beta_log) = write_fake_exec_cli(&scripts, "beta");

    let host_key = SecretKey::generate();
    let host_id = host_key.public().to_string();
    let client_key = SecretKey::generate();
    let client_id = client_key.public().to_string();

    let mut host_cfg = DeskAppConfig {
        device_name: "Remote-B".into(),
        ..Default::default()
    };
    host_cfg.agent_hub.enabled = true;
    host_cfg.agent_hub.expose_to_peers = true;
    host_cfg.agent_hub.agents = vec![alpha_cfg, beta_cfg];
    let host_hub = AgentHubService::new(
        host_id.clone(),
        &host_cfg,
        Some(host_key.clone()),
        tmp.path.join("host-artifacts"),
        Some(AuditLogger::new(tmp.path.join("host-audit.jsonl"))),
    );
    // Fail-closed remote policy: only `alpha` is granted to the client peer; `beta` stays denied.
    host_hub.grant_access(&client_id, AccessTier::Approve, &["alpha"]);

    let mut host_transport = TransportConfig::loopback();
    host_transport.allowed_peer_ids = vec![client_id.clone()];
    let host_ep = AetherEndpoint::bind(host_transport, Some(host_key))
        .await
        .expect("bind host endpoint");
    host_hub.set_shared_endpoint(Some(host_ep.clone()));

    let mut acl = PeerAcl::default();
    acl.insert(
        &client_id.to_ascii_lowercase(),
        PeerPermissions::default(),
        None,
    );
    let host_ctx = TunnelHostContext::new(
        "Remote-B",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_peer_acl(Arc::new(RwLock::new(acl)))
    .with_agent_hub(Arc::clone(&host_hub));
    let host_ep_accept = host_ep.clone();
    let host_task = tokio::spawn(async move {
        while let Ok(conn) = host_ep_accept.accept_authorized().await {
            let ctx = host_ctx.clone();
            tokio::spawn(async move {
                serve_tunnel_connection(conn, ctx).await;
            });
        }
    });

    let host_sock = host_ep
        .endpoint_addr()
        .ip_addrs()
        .next()
        .expect("host loopback addr")
        .to_string();
    let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
        .await
        .expect("bind client endpoint");
    let mut client_cfg = DeskAppConfig {
        device_name: "Client-A".into(),
        ..Default::default()
    };
    client_cfg.agent_hub.enabled = true;
    client_cfg.agent_hub.local_http_port = 0;
    client_cfg.upsert_saved_host(&host_id, "Remote-B", &host_sock);
    let client_hub = AgentHubService::new(
        client_id.clone(),
        &client_cfg,
        Some(SecretKey::generate()),
        tmp.path.join("client-artifacts"),
        Some(AuditLogger::new(tmp.path.join("client-audit.jsonl"))),
    );
    client_hub.set_shared_endpoint(Some(client_ep.clone()));

    let desc_path = tmp.path.join("agent-hub.json");
    let gw = client_hub
        .start_local_gateway(desc_path)
        .await
        .expect("start client gateway");
    let desc = gw.descriptor.clone();

    // 1. Discovery over QUIC tunnel through the local gateway.
    let disc_raw = aether_core::agent_hub::gateway::gateway_post_raw(
        &desc,
        "/hub/v1/discover",
        "{}".into(),
        Some("m4-test"),
        Duration::from_secs(10),
    )
    .await
    .expect("discover via gateway");
    let peers: Value = serde_json::from_str(&disc_raw).expect("parse discover");
    let peer = &peers.as_array().expect("peer array")[0];
    assert_eq!(peer["online"].as_bool(), Some(true));
    assert_eq!(peer["peer_id"].as_str(), Some(host_id.as_str()));
    let agent_ids: Vec<&str> = peer["agents"]
        .as_array()
        .expect("agents")
        .iter()
        .filter_map(|a| a["id"].as_str())
        .collect();
    assert!(agent_ids.contains(&"alpha"));
    assert!(agent_ids.contains(&"beta"));

    // 2. Single-chat to remote `alpha`: mint a remote-host HITL ticket bound to the exact request.
    let alpha_target = DispatchTarget {
        instance_id: "inst-remote-alpha".into(),
        peer_id: host_id.clone(),
        agent_id: "alpha".into(),
    };
    let single = DispatchRequest {
        request_id: "m4-single-1".into(),
        task_id: Some("task-m4-single-1".into()),
        caller_peer: "local".into(),
        broadcast: false,
        method: "message/send".into(),
        rpc_body: build_message_rpc_request(
            "m4-rpc-single",
            "message/send",
            "hello remote alpha",
            vec![],
            None,
            None,
        ),
        targets: vec![alpha_target.clone()],
        approval_tickets: BTreeMap::new(),
    };
    let ticket = mint_remote_ticket(&client_hub, &host_hub, &host_id, &single, &alpha_target).await;
    let mut single_with_ticket = single.clone();
    single_with_ticket
        .approval_tickets
        .insert(alpha_target.instance_id.clone(), ticket);

    let single_body = serde_json::to_string(&single_with_ticket).unwrap();
    let receipt_raw = aether_core::agent_hub::gateway::gateway_post_raw(
        &desc,
        "/hub/v1/dispatch",
        single_body.clone(),
        Some("m4-test"),
        Duration::from_secs(20),
    )
    .await
    .expect("dispatch via gateway");
    let receipt: DispatchReceipt = serde_json::from_str(&receipt_raw).expect("parse receipt");
    assert!(!receipt.duplicate && !receipt.conflict);
    assert_eq!(receipt.executed_count, 1);
    assert_eq!(receipt.results.len(), 1);
    assert_eq!(receipt.results[0].status, RecipientStatus::Delivered);
    assert!(receipt.results[0].executed);
    assert_eq!(exec_count(&alpha_log), 1);

    // 3. Byte-identical replay through the gateway is idempotent: Duplicate, zero re-execution.
    let replay_raw = aether_core::agent_hub::gateway::gateway_post_raw(
        &desc,
        "/hub/v1/dispatch",
        single_body.clone(),
        Some("m4-test"),
        Duration::from_secs(20),
    )
    .await
    .expect("replay via gateway");
    let replay: DispatchReceipt = serde_json::from_str(&replay_raw).expect("parse replay");
    assert!(replay.duplicate);
    assert_eq!(replay.executed_count, 0);
    assert!(replay
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Duplicate && !r.executed));
    assert_eq!(exec_count(&alpha_log), 1);

    // Same key with different content is an explicit conflict and does not execute again.
    let mut conflicting = single_with_ticket.clone();
    conflicting.rpc_body = build_message_rpc_request(
        "m4-rpc-single",
        "message/send",
        "different content same key",
        vec![],
        None,
        None,
    );
    let conflict_raw = aether_core::agent_hub::gateway::gateway_post_raw(
        &desc,
        "/hub/v1/dispatch",
        serde_json::to_string(&conflicting).unwrap(),
        Some("m4-test"),
        Duration::from_secs(20),
    )
    .await
    .expect("conflict via gateway");
    let conflict: DispatchReceipt = serde_json::from_str(&conflict_raw).expect("parse conflict");
    assert!(conflict.conflict);
    assert_eq!(conflict.executed_count, 0);
    assert!(conflict
        .results
        .iter()
        .all(|r| !r.executed && r.task_id.is_none()));
    assert_eq!(exec_count(&alpha_log), 1);

    // 4. Cross-device unauthorized agent `beta` is denied on the remote Host (no execution).
    let denied_req = DispatchRequest {
        request_id: "m4-denied-beta".into(),
        task_id: Some("task-m4-beta".into()),
        caller_peer: "local".into(),
        broadcast: false,
        method: "message/send".into(),
        rpc_body: build_message_rpc_request(
            "m4-rpc-beta",
            "message/send",
            "should be denied",
            vec![],
            None,
            None,
        ),
        targets: vec![DispatchTarget {
            instance_id: "inst-remote-beta".into(),
            peer_id: host_id.clone(),
            agent_id: "beta".into(),
        }],
        approval_tickets: BTreeMap::new(),
    };
    let denied = client_hub.dispatch_targets(denied_req).await;
    assert_eq!(denied.executed_count, 0);
    assert_eq!(denied.results[0].status, RecipientStatus::Denied);
    assert!(!denied.results[0].executed);
    assert_eq!(
        exec_count(&beta_log),
        0,
        "out-of-scope beta must not execute"
    );
    assert_eq!(exec_count(&alpha_log), 1);

    // 5. Scoped broadcast: remote Delivered + remote Denied + unpaired Offline in one request.
    let bcast_target = DispatchTarget {
        instance_id: "inst-remote-alpha-bcast".into(),
        peer_id: host_id.clone(),
        agent_id: "alpha".into(),
    };
    let mut broadcast = DispatchRequest {
        request_id: "m4-bcast-1".into(),
        task_id: Some("task-m4-bcast".into()),
        caller_peer: "local".into(),
        broadcast: true,
        method: "message/send".into(),
        rpc_body: build_message_rpc_request(
            "m4-rpc-bcast",
            "message/send",
            "broadcast hello",
            vec![],
            None,
            None,
        ),
        targets: vec![
            bcast_target.clone(),
            DispatchTarget {
                instance_id: "inst-remote-beta-bcast".into(),
                peer_id: host_id.clone(),
                agent_id: "beta".into(),
            },
            DispatchTarget {
                instance_id: "inst-unpaired".into(),
                peer_id: "peer-unpaired".into(),
                agent_id: "alpha".into(),
            },
        ],
        approval_tickets: BTreeMap::new(),
    };
    let bcast_ticket =
        mint_remote_ticket(&client_hub, &host_hub, &host_id, &broadcast, &bcast_target).await;
    broadcast
        .approval_tickets
        .insert(bcast_target.instance_id.clone(), bcast_ticket);
    let bcast_receipt = client_hub.dispatch_targets(broadcast.clone()).await;
    assert!(bcast_receipt.broadcast);
    assert_eq!(bcast_receipt.executed_count, 1);
    let by_inst = |id: &str| {
        bcast_receipt
            .results
            .iter()
            .find(|r| r.instance_id == id)
            .unwrap_or_else(|| panic!("missing receipt for {id}"))
    };
    assert_eq!(
        by_inst("inst-remote-alpha-bcast").status,
        RecipientStatus::Delivered
    );
    assert!(by_inst("inst-remote-alpha-bcast").executed);
    assert_eq!(
        by_inst("inst-remote-beta-bcast").status,
        RecipientStatus::Denied
    );
    assert!(!by_inst("inst-remote-beta-bcast").executed);
    assert_eq!(by_inst("inst-unpaired").status, RecipientStatus::Offline);
    assert!(!by_inst("inst-unpaired").executed);
    assert_eq!(exec_count(&alpha_log), 2);
    assert_eq!(exec_count(&beta_log), 0);

    let bcast_replay = client_hub.dispatch_targets(broadcast).await;
    assert!(bcast_replay.duplicate);
    assert_eq!(bcast_replay.executed_count, 0);
    assert!(bcast_replay
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Duplicate && !r.executed));
    assert_eq!(exec_count(&alpha_log), 2);

    drop(gw);
    host_task.abort();
    client_ep.close().await;
    host_ep.close().await;
}

/// Obtain a host-held HITL ticket for a remote dispatch target by sending the exact request once
/// without a ticket, approving the resulting challenge locally on the remote Host, and returning
/// the one-time ticket bound to that request.
async fn mint_remote_ticket(
    client_hub: &Arc<AgentHubService>,
    host_hub: &Arc<AgentHubService>,
    host_id: &str,
    req: &DispatchRequest,
    target: &DispatchTarget,
) -> aether_core::protocol::approval::ApprovalTicket {
    let mut probe = req.clone();
    probe.approval_tickets.clear();
    let call = client_hub
        .build_dispatch_agent_request(&probe, target)
        .expect("build dispatch request");
    let first = client_hub
        .call_remote_agent_rpc_v2_with_request_id(
            host_id,
            &call.agent_id,
            call.jsonrpc_body.clone(),
            call.caller_agent.clone(),
            Some(call.trace_id.clone()),
            call.hop_count,
            None,
            true,
            Some(call.request_id.clone()),
        )
        .await
        .expect("remote challenge call");
    assert_eq!(
        first.error_code,
        Some(HitlErrorCode::ApprovalRequired.code()),
        "expected HITL approval required: {first:?}"
    );
    let challenge = first.challenge.expect("approval challenge");
    assert_eq!(challenge.request_id, call.request_id);
    let status = host_hub.on_approval_decision(ApprovalDecisionPayload {
        challenge_id: challenge.challenge_id.clone(),
        request_id: challenge.request_id.clone(),
        mode: ApprovalMode::ApproveOnce,
        channel: ConfirmationChannel::PhysicalConfirm,
        approver_id: "local-owner".to_string(),
        decided_at_unix_ms: now_unix_secs() * 1000,
        reason: Some("m4 loopback approval".to_string()),
    });
    assert_eq!(
        status.state,
        ApprovalState::Approved,
        "decision: {status:?}"
    );
    let ticket = status.ticket.expect("approved ticket");
    assert_eq!(ticket.request_id, call.request_id);
    ticket
}
