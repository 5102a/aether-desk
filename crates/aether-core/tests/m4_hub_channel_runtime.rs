//! M4 runtime channel loopback evidence: local gateway auth/Origin rejection, remote discovery
//! over the E2EE QUIC tunnel, single-chat and scoped broadcast dispatch with per-receiver
//! receipts, HITL approval closed strictly through the loopback gateways (no direct hub calls),
//! idempotent replay/conflict and cross-device denial.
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
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::SecretKey;
use aether_core::tunnel::{serve_tunnel_connection, TunnelHostContext};
use serde_json::{json, Value};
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

async fn gateway_get(addr: &str, token: &str, path: &str) -> (u16, String) {
    let auth = format!("Bearer {token}");
    raw_http(addr, http_get(addr, path, &[("Authorization", &auth)]))
        .await
        .expect("gateway GET")
}

async fn gateway_post(addr: &str, token: &str, path: &str, body: &str) -> (u16, String) {
    let auth = format!("Bearer {token}");
    raw_http(
        addr,
        http_post(
            addr,
            path,
            &[
                ("Authorization", &auth),
                ("Content-Type", "application/json"),
            ],
            body,
        ),
    )
    .await
    .expect("gateway POST")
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

    // Missing / wrong / prefix-extended bearer token is rejected.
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
    let extended = format!("Bearer {token}00");
    let (status, _) = raw_http(
        &addr,
        http_get(&addr, "/hub/v1/status", &[("Authorization", &extended)]),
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

    // Browser Origin is rejected on POST/SSE routes too, even with a valid bearer token.
    let sse_body = r#"{"jsonrpc":"2.0","id":"sse-1","method":"message/stream","params":{"message":{"role":"user","parts":[{"kind":"text","text":"hi"}]}}}"#;
    for (path, body) in [
        ("/hub/v1/dispatch", "{}"),
        ("/hub/v1/approvals/decision", "{}"),
        ("/a2a/local/echo/rpc", sse_body),
    ] {
        let req = http_post(
            &addr,
            path,
            &[
                ("Authorization", &auth),
                ("Origin", "http://localhost:3000"),
                ("Content-Type", "application/json"),
            ],
            body,
        );
        let (status, _) = raw_http(&addr, req).await.unwrap();
        assert_eq!(
            status, 403,
            "POST {path} with browser Origin must be rejected"
        );
    }
    let (status, _) = raw_http(
        &addr,
        http_get(
            &addr,
            "/hub/v1/approvals/pending",
            &[("Authorization", &auth), ("Origin", "https://evil.example")],
        ),
    )
    .await
    .unwrap();
    assert_eq!(status, 403);

    // Approval routes require bearer auth and validate their payload.
    let (status, _) = raw_http(&addr, http_get(&addr, "/hub/v1/approvals/pending", &[]))
        .await
        .unwrap();
    assert_eq!(status, 401);
    let (status, body) = gateway_get(&addr, &token, "/hub/v1/approvals/pending").await;
    assert_eq!(status, 200);
    assert_eq!(body.trim(), "[]");
    let (status, body) = gateway_post(&addr, &token, "/hub/v1/approvals/decision", "nope").await;
    assert_eq!(status, 400);
    assert!(body.contains("invalid ApprovalDecisionPayload"));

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
    host_cfg.agent_hub.local_http_port = 0;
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

    // Host-local owner gateway: the only surface this test uses to inspect and approve pending
    // HITL challenges (never `host_hub.on_approval_decision` directly).
    let host_gw = host_hub
        .start_local_gateway(tmp.path.join("host-agent-hub.json"))
        .await
        .expect("start host gateway");
    let host_addr = host_gw.descriptor.bind_addr.clone();
    let host_token = host_gw.descriptor.auth_token.clone();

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
    let client_addr = desc.bind_addr.clone();
    let client_token = desc.auth_token.clone();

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

    // 2. Single-chat to remote `alpha` through the client gateway: HITL parks the dispatch on
    //    `ApprovalRequired` (retryable, never cached as a terminal `Duplicate`).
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
    let single_body = serde_json::to_string(&single).unwrap();
    let (status, pending_raw) = gateway_post(
        &client_addr,
        &client_token,
        "/hub/v1/dispatch",
        &single_body,
    )
    .await;
    assert_eq!(status, 200);
    let pending: DispatchReceipt = serde_json::from_str(&pending_raw).expect("parse pending");
    assert!(!pending.duplicate && !pending.conflict);
    assert_eq!(pending.executed_count, 0);
    assert_eq!(pending.results.len(), 1);
    assert_eq!(pending.results[0].status, RecipientStatus::Denied);
    assert!(!pending.results[0].executed);
    assert!(pending.results[0].approval_required);
    let challenge_id = pending.results[0]
        .challenge_id
        .clone()
        .expect("challenge id surfaced on approval-required receipt");
    assert_eq!(exec_count(&alpha_log), 0, "no execution before approval");

    // 2b. Retrying the same request before host approval stays parked (not Duplicate, no exec).
    let (status, still_pending_raw) = gateway_post(
        &client_addr,
        &client_token,
        "/hub/v1/dispatch",
        &single_body,
    )
    .await;
    assert_eq!(status, 200);
    let still_pending: DispatchReceipt = serde_json::from_str(&still_pending_raw).unwrap();
    assert!(!still_pending.duplicate && !still_pending.conflict);
    assert_eq!(still_pending.executed_count, 0);
    assert!(still_pending.results[0].approval_required);
    assert_eq!(exec_count(&alpha_log), 0);

    // 2c. Host owner inspects pending challenges through the host gateway and approves.
    let (status, pending_list) =
        gateway_get(&host_addr, &host_token, "/hub/v1/approvals/pending").await;
    assert_eq!(status, 200);
    let challenges: Value = serde_json::from_str(&pending_list).expect("pending list");
    let challenge = challenges
        .as_array()
        .expect("pending array")
        .iter()
        .find(|c| c["challenge_id"].as_str() == Some(challenge_id.as_str()))
        .unwrap_or_else(|| panic!("pending challenge {challenge_id} not listed: {pending_list}"));
    assert_eq!(challenge["caller_peer"].as_str(), Some(client_id.as_str()));
    assert_eq!(
        challenge["requires_physical_confirm"].as_bool(),
        Some(true),
        "remote message/send must require physical confirmation: {challenge}"
    );
    let decision = json!({
        "challenge_id": challenge_id,
        "request_id": challenge["request_id"],
        "mode": "approve_once",
        "channel": "physical_confirm",
        "approver_id": "host-owner",
        "decided_at_unix_ms": now_unix_secs() * 1000,
        "reason": "m4 loopback host approval",
    });
    let (status, decision_raw) = gateway_post(
        &host_addr,
        &host_token,
        "/hub/v1/approvals/decision",
        &decision.to_string(),
    )
    .await;
    assert_eq!(status, 200);
    let decision_val: Value = serde_json::from_str(&decision_raw).expect("decision status");
    assert_eq!(
        decision_val["state"].as_str(),
        Some("approved"),
        "host approval status: {decision_raw}"
    );
    // Host-held ticket stays on the host: the remote caller never receives it.
    assert!(decision_val["ticket"]["signature_hex"].is_string());
    let (status, pending_after) =
        gateway_get(&host_addr, &host_token, "/hub/v1/approvals/pending").await;
    assert_eq!(status, 200);
    assert_eq!(pending_after.trim(), "[]");

    // 3. Retrying the same dispatch request after host approval consumes the host-held ticket
    //    bound to the original request and delivers exactly once.
    let (status, delivered_raw) = gateway_post(
        &client_addr,
        &client_token,
        "/hub/v1/dispatch",
        &single_body,
    )
    .await;
    assert_eq!(status, 200);
    let delivered: DispatchReceipt = serde_json::from_str(&delivered_raw).expect("parse receipt");
    assert!(!delivered.duplicate && !delivered.conflict);
    assert_eq!(delivered.executed_count, 1);
    assert_eq!(delivered.results.len(), 1);
    assert_eq!(delivered.results[0].status, RecipientStatus::Delivered);
    assert!(delivered.results[0].executed);
    assert!(!delivered.results[0].approval_required);
    assert_eq!(exec_count(&alpha_log), 1);

    // 3b. Byte-identical replay after delivery is idempotent: Duplicate, zero re-execution.
    let (status, replay_raw) = gateway_post(
        &client_addr,
        &client_token,
        "/hub/v1/dispatch",
        &single_body,
    )
    .await;
    assert_eq!(status, 200);
    let replay: DispatchReceipt = serde_json::from_str(&replay_raw).expect("parse replay");
    assert!(replay.duplicate);
    assert_eq!(replay.executed_count, 0);
    assert!(replay
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Duplicate && !r.executed));
    assert_eq!(exec_count(&alpha_log), 1);

    // 3c. Same key with different content is an explicit conflict and does not execute again.
    let mut conflicting = single.clone();
    conflicting.rpc_body = build_message_rpc_request(
        "m4-rpc-single",
        "message/send",
        "different content same key",
        vec![],
        None,
        None,
    );
    let (status, conflict_raw) = gateway_post(
        &client_addr,
        &client_token,
        "/hub/v1/dispatch",
        &serde_json::to_string(&conflicting).unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    let conflict: DispatchReceipt = serde_json::from_str(&conflict_raw).expect("parse conflict");
    assert!(conflict.conflict);
    assert_eq!(conflict.executed_count, 0);
    assert!(conflict
        .results
        .iter()
        .all(|r| !r.executed && r.task_id.is_none()));
    assert_eq!(exec_count(&alpha_log), 1);

    // 4. Cross-device unauthorized agent `beta` is denied on the remote Host (no execution, not
    //    parked on approval).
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
    let (status, denied_raw) = gateway_post(
        &client_addr,
        &client_token,
        "/hub/v1/dispatch",
        &serde_json::to_string(&denied_req).unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    let denied: DispatchReceipt = serde_json::from_str(&denied_raw).expect("parse denied");
    assert_eq!(denied.executed_count, 0);
    assert_eq!(denied.results[0].status, RecipientStatus::Denied);
    assert!(!denied.results[0].executed);
    assert!(!denied.results[0].approval_required);
    assert_eq!(
        exec_count(&beta_log),
        0,
        "out-of-scope beta must not execute"
    );
    assert_eq!(exec_count(&alpha_log), 1);

    // 5. Scoped broadcast: remote approval-required + remote Denied + unpaired Offline in one
    //    request; after host approval, retrying the same key delivers only the pending recipient.
    let broadcast = DispatchRequest {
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
            DispatchTarget {
                instance_id: "inst-remote-alpha-bcast".into(),
                peer_id: host_id.clone(),
                agent_id: "alpha".into(),
            },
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
    let bcast_body = serde_json::to_string(&broadcast).unwrap();
    let (status, bcast_pending_raw) =
        gateway_post(&client_addr, &client_token, "/hub/v1/dispatch", &bcast_body).await;
    assert_eq!(status, 200);
    let bcast_pending: DispatchReceipt =
        serde_json::from_str(&bcast_pending_raw).expect("parse bcast pending");
    assert!(bcast_pending.broadcast);
    assert_eq!(bcast_pending.executed_count, 0);
    let by_inst = |receipt: &DispatchReceipt, id: &str| {
        receipt
            .results
            .iter()
            .find(|r| r.instance_id == id)
            .unwrap_or_else(|| panic!("missing receipt for {id}"))
            .clone()
    };
    let alpha_pending = by_inst(&bcast_pending, "inst-remote-alpha-bcast");
    assert!(alpha_pending.approval_required);
    assert_eq!(alpha_pending.status, RecipientStatus::Denied);
    let bcast_challenge = alpha_pending.challenge_id.expect("bcast challenge id");
    assert_eq!(
        by_inst(&bcast_pending, "inst-remote-beta-bcast").status,
        RecipientStatus::Denied
    );
    assert!(!by_inst(&bcast_pending, "inst-remote-beta-bcast").approval_required);
    assert_eq!(
        by_inst(&bcast_pending, "inst-unpaired").status,
        RecipientStatus::Offline
    );

    // Approve the broadcast's pending host challenge through the host gateway.
    let (status, pending_list) =
        gateway_get(&host_addr, &host_token, "/hub/v1/approvals/pending").await;
    assert_eq!(status, 200);
    let challenges: Value = serde_json::from_str(&pending_list).expect("pending list");
    let challenge = challenges
        .as_array()
        .expect("pending array")
        .iter()
        .find(|c| c["challenge_id"].as_str() == Some(bcast_challenge.as_str()))
        .unwrap_or_else(|| panic!("broadcast challenge not listed: {pending_list}"));
    let decision = json!({
        "challenge_id": bcast_challenge,
        "request_id": challenge["request_id"],
        "mode": "approve_once",
        "channel": "physical_confirm",
        "approver_id": "host-owner",
        "decided_at_unix_ms": now_unix_secs() * 1000,
        "reason": "m4 broadcast approval",
    });
    let (status, decision_raw) = gateway_post(
        &host_addr,
        &host_token,
        "/hub/v1/approvals/decision",
        &decision.to_string(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&decision_raw).unwrap()["state"].as_str(),
        Some("approved")
    );

    let (status, bcast_receipt_raw) =
        gateway_post(&client_addr, &client_token, "/hub/v1/dispatch", &bcast_body).await;
    assert_eq!(status, 200);
    let bcast_receipt: DispatchReceipt =
        serde_json::from_str(&bcast_receipt_raw).expect("parse bcast receipt");
    assert!(bcast_receipt.broadcast);
    assert!(!bcast_receipt.duplicate && !bcast_receipt.conflict);
    assert_eq!(bcast_receipt.executed_count, 1);
    let alpha_done = by_inst(&bcast_receipt, "inst-remote-alpha-bcast");
    assert_eq!(alpha_done.status, RecipientStatus::Delivered);
    assert!(alpha_done.executed);
    assert_eq!(
        by_inst(&bcast_receipt, "inst-remote-beta-bcast").status,
        RecipientStatus::Denied
    );
    assert!(!by_inst(&bcast_receipt, "inst-remote-beta-bcast").executed);
    assert_eq!(
        by_inst(&bcast_receipt, "inst-unpaired").status,
        RecipientStatus::Offline
    );
    assert_eq!(exec_count(&alpha_log), 2);
    assert_eq!(exec_count(&beta_log), 0);

    // Replaying the finalized broadcast is Duplicate with zero re-execution.
    let (status, bcast_replay_raw) =
        gateway_post(&client_addr, &client_token, "/hub/v1/dispatch", &bcast_body).await;
    assert_eq!(status, 200);
    let bcast_replay: DispatchReceipt =
        serde_json::from_str(&bcast_replay_raw).expect("parse bcast replay");
    assert!(bcast_replay.duplicate);
    assert_eq!(bcast_replay.executed_count, 0);
    assert!(bcast_replay
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Duplicate && !r.executed));
    assert_eq!(exec_count(&alpha_log), 2);

    drop(host_gw);
    drop(gw);
    host_task.abort();
    client_ep.close().await;
    host_ep.close().await;
}
