//! SDK-01 third-party sample loopback integration test.
//!
//! Spawns an in-process loopback peer (no `aether-host` binary, no relay, no public DNS) with
//! an Agent Hub and a mock upstream A2A HTTP echo agent, then runs the SDK-only sample binary
//! against it and asserts both the client-visible JSON report and the peer-side receipts
//! (audit chain, tunnel audit lines, upstream HTTP request headers, and received file bytes).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::agent_hub::access::AccessTier;
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::audit::{read_recent_audit_entries, AuditLogger, PairInvite};
use aether_core::peer_acl::PeerAcl;
use aether_core::protocol::approval::{
    ApprovalDecisionPayload, ApprovalMode, ApprovalState, ApprovalStatusEvent, ConfirmationChannel,
    RiskTier,
};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::SecretKey;
use aether_core::tunnel::{serve_tunnel_connection, TunnelHostContext};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const AGENT_ID: &str = "sdk01-echo";
const AGENT_TOKEN: &str = "sdk01-loopback-token";
const SAMPLE_CALLER_AGENT: &str = "sdk01-thirdparty-sample";
const SAMPLE_REQUEST_ID: &str = "sdk01-req-1";
const SAMPLE_TRACE_ID: &str = "sdk01-trace-1";
const PEER_DEVICE_NAME: &str = "SDK01-Loopback-Peer";
const SAMPLE_TEXT: &str = "hello sdk01 loopback peer";

#[derive(Debug, Clone)]
struct CapturedAgentRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Value,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn parse_http_request(
    raw: &[u8],
    header_end: usize,
) -> Option<(String, String, HashMap<String, String>, String)> {
    let head = String::from_utf8_lossy(&raw[..header_end.saturating_sub(4)]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let body = String::from_utf8_lossy(&raw[header_end..]).to_string();
    Some((method, path, headers, body))
}

fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn content_length_of(head_bytes: &[u8]) -> usize {
    let head = String::from_utf8_lossy(head_bytes);
    for line in head.split("\r\n") {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                return value.trim().parse().unwrap_or(0);
            }
        }
    }
    0
}

async fn read_full_http_request(stream: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;
    loop {
        let n = match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => n,
        };
        raw.extend_from_slice(&buf[..n]);
        if header_end.is_none() {
            if let Some(end) = find_header_end(&raw) {
                content_length = content_length_of(&raw[..end]);
                header_end = Some(end);
            }
        }
        if let Some(end) = header_end {
            if raw.len() >= end + content_length {
                return Some(raw);
            }
        }
    }
}

fn spawn_a2a_echo_server(
    listener: TcpListener,
    captured: Arc<Mutex<Vec<CapturedAgentRequest>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let captured = Arc::clone(&captured);
            tokio::spawn(async move {
                let Some(raw) = read_full_http_request(&mut stream).await else {
                    return;
                };
                let Some(end) = find_header_end(&raw) else {
                    return;
                };
                let Some((method, path, headers, body)) = parse_http_request(&raw, end) else {
                    return;
                };
                let body_json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let id = body_json
                    .get("id")
                    .cloned()
                    .unwrap_or_else(|| Value::String("1".to_string()));
                let text = body_json
                    .pointer("/params/message/parts/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                captured
                    .lock()
                    .expect("capture lock")
                    .push(CapturedAgentRequest {
                        method,
                        path,
                        headers,
                        body: body_json,
                    });
                let response_body = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "id": "task-sdk01-echo-1",
                        "contextId": "ctx-sdk01-echo",
                        "status": {
                            "state": "completed",
                            "message": {
                                "role": "agent",
                                "parts": [{"kind": "text", "text": format!("sdk01-echo:{text}")}]
                            }
                        }
                    }
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            });
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sdk01_thirdparty_sample_roundtrip_with_loopback_peer() {
    let tmp_root = std::env::temp_dir().join(format!(
        "aether-sdk01-thirdparty-{}-{}",
        std::process::id(),
        now_unix_ms()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    std::fs::create_dir_all(&tmp_root).expect("create temp root");

    let client_work = tmp_root.join("client-work");
    let client_data_dir = client_work.join("client-data");
    std::fs::create_dir_all(&client_data_dir).expect("create client data dir");
    let host_remote_dir = tmp_root.join("host-remote");
    std::fs::create_dir_all(&host_remote_dir).expect("create host remote dir");
    let host_audit_dir = tmp_root.join("host-audit");
    std::fs::create_dir_all(&host_audit_dir).expect("create host audit dir");

    // Deterministic client identity: the sample loads this key and the peer allowlists its ID.
    let client_key = SecretKey::generate();
    let client_id = client_key.public().to_string();
    std::fs::write(
        client_data_dir.join("device.key"),
        format!("{}\n", hex_lower(&client_key.to_bytes())),
    )
    .expect("write client device key");

    // Loopback peer endpoint: strict loopback transport, client allowlisted, no relay/DNS.
    let host_key = SecretKey::generate();
    let host_id = host_key.public().to_string();
    let mut host_transport = TransportConfig::loopback();
    host_transport.allowed_peer_ids = vec![client_id.clone()];
    let host_ep = AetherEndpoint::bind(host_transport, Some(host_key.clone()))
        .await
        .expect("bind loopback peer endpoint");
    let host_addr: SocketAddr = host_ep
        .endpoint_addr()
        .ip_addrs()
        .next()
        .copied()
        .expect("peer loopback addr");
    assert!(host_addr.ip().is_loopback());
    let host_addr_s = host_addr.to_string();

    // Mock upstream A2A HTTP agent (host-side peer service, never contacted by the sample).
    let agent_listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind loopback A2A echo server");
    let agent_addr = agent_listener.local_addr().expect("agent addr");
    let agent_requests: Arc<Mutex<Vec<CapturedAgentRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let agent_task = spawn_a2a_echo_server(agent_listener, Arc::clone(&agent_requests));

    // Peer-side Agent Hub + structured audit logger.
    let audit_path = host_audit_dir.join("audit.jsonl");
    let audit_logger = AuditLogger::new(audit_path.clone());
    let mut host_cfg = DeskAppConfig {
        device_name: PEER_DEVICE_NAME.to_string(),
        ..Default::default()
    };
    host_cfg.agent_hub.enabled = true;
    host_cfg.agent_hub.expose_to_peers = true;
    host_cfg.agent_hub.auto_wake_agents = true;
    host_cfg.agent_hub.local_http_port = 0;
    host_cfg.agent_hub.agents = vec![LocalAgentConfig {
        id: AGENT_ID.to_string(),
        name: "SDK01 Echo Agent".to_string(),
        description: "Loopback A2A echo agent for the SDK-01 third-party sample".to_string(),
        adapter: LocalAgentAdapter::A2aHttp,
        enabled: true,
        expose_to_peers: true,
        endpoint_url: format!("http://{agent_addr}/a2a/{AGENT_ID}/rpc"),
        auth_token: AGENT_TOKEN.to_string(),
        skills: vec!["echo".to_string(), "sdk01".to_string()],
        auto_approve: false,
        ..Default::default()
    }];
    let host_hub = AgentHubService::new(
        host_id.clone(),
        &host_cfg,
        Some(host_key.clone()),
        tmp_root.join("host-artifacts"),
        Some(audit_logger.clone()),
    );
    // HUB-05 fail-closed default makes remote callers read-only until granted; this paired
    // loopback client gets the minimal dispatch tier scoped to the sample's single agent.
    host_hub.grant_access(&client_id, AccessTier::Dispatch, &[AGENT_ID]);
    host_hub.set_shared_endpoint(Some(host_ep.clone()));

    let mut peer_acl = PeerAcl::default();
    peer_acl.insert(
        &client_id.to_ascii_lowercase(),
        PeerPermissions {
            file_transfer: true,
            agent_hub: true,
            ..Default::default()
        },
        None,
    );
    let (audit_tx, mut audit_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let tunnel_audit_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let audit_collector = {
        let lines = Arc::clone(&tunnel_audit_lines);
        tokio::spawn(async move {
            while let Some(line) = audit_rx.recv().await {
                lines.lock().expect("tunnel audit lock").push(line);
            }
        })
    };
    let host_ctx = TunnelHostContext::new(
        PEER_DEVICE_NAME,
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        Some(audit_tx),
    )
    .with_audit_logger(audit_logger.clone())
    .with_peer_acl(Arc::new(RwLock::new(peer_acl)))
    .with_agent_hub(Arc::clone(&host_hub));
    let host_accept_ep = host_ep.clone();
    let host_task = tokio::spawn(async move {
        while let Ok(conn) = host_accept_ep.accept_authorized().await {
            let ctx = host_ctx.clone();
            tokio::spawn(async move {
                serve_tunnel_connection(conn, ctx).await;
            });
        }
    });

    // Peer-side physical-confirm approval simulator (host device human approving the challenge).
    let approval_hub = Arc::clone(&host_hub);
    let approval_event: Arc<Mutex<Option<ApprovalStatusEvent>>> = Arc::new(Mutex::new(None));
    let approval_event_slot = Arc::clone(&approval_event);
    let approval_handled = Arc::new(AtomicBool::new(false));
    let approval_flag = Arc::clone(&approval_handled);
    let approval_thread = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let pending = approval_hub.approval_gate().pending_fifo();
            if let Some(challenge) = pending.first() {
                let event = approval_hub.on_approval_decision(ApprovalDecisionPayload {
                    challenge_id: challenge.challenge_id.clone(),
                    request_id: challenge.request_id.clone(),
                    mode: ApprovalMode::ApproveOnce,
                    channel: ConfirmationChannel::PhysicalConfirm,
                    approver_id: "sdk01-peer-human".to_string(),
                    decided_at_unix_ms: now_unix_ms(),
                    reason: Some("SDK-01 loopback peer physical confirm".to_string()),
                });
                *approval_event_slot.lock().expect("approval slot") = Some(event);
                approval_flag.store(true, Ordering::SeqCst);
                return;
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });

    let invite = PairInvite {
        endpoint_id: host_id.clone(),
        device_name: PEER_DEVICE_NAME.to_string(),
        direct_addr: host_addr_s.clone(),
        auto_connect: true,
        ..Default::default()
    };
    let invite_uri = invite.to_share_uri();
    assert!(
        invite_uri.starts_with("aether://connect?"),
        "invite uri: {invite_uri}"
    );
    assert!(
        invite_uri.contains("direct="),
        "invite uri missing direct addr: {invite_uri}"
    );

    let remote_file = host_remote_dir.join("sdk01-roundtrip.txt");
    let sample_bin = env!("CARGO_BIN_EXE_aether-sdk01-thirdparty");
    let mut command = Command::new(sample_bin);
    command
        .arg("--invite")
        .arg(&invite_uri)
        .arg("--work-dir")
        .arg(&client_work)
        .arg("--remote-file")
        .arg(&remote_file)
        .arg("--agent-id")
        .arg(AGENT_ID)
        .arg("--text")
        .arg(SAMPLE_TEXT)
        .arg("--approval-timeout-ms")
        .arg("20000")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command
        .spawn()
        .expect("spawn aether-sdk01-thirdparty sample");
    let output = tokio::task::spawn_blocking(move || child.wait_with_output())
        .await
        .expect("join sample waiter")
        .expect("wait for sample process");
    let _ = approval_thread.join();

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "sample exited with {:?}\nstdout={stdout}\nstderr={stderr}",
        output.status.code()
    );
    let report: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("sample stdout is not a single JSON document: {e}\nstdout={stdout}\nstderr={stderr}")
    });

    // ---- Client-visible structured report ----
    assert_eq!(report["ok"], Value::Bool(true), "report: {stdout}");
    assert_eq!(report["sample"].as_str(), Some("aether-sdk01-thirdparty"));
    assert_eq!(
        report["client_endpoint_id"].as_str(),
        Some(client_id.as_str())
    );
    assert!(report["sdk_version"]
        .as_str()
        .is_some_and(|v| !v.is_empty()));
    assert!(report["protocol_version"].as_u64().is_some());

    let steps = &report["steps"];
    let discovery = &steps["discovery"];
    assert_eq!(discovery["ok"], Value::Bool(true));
    assert_eq!(discovery["source"].as_str(), Some("pair_invite_uri"));
    assert_eq!(discovery["transport_mode"].as_str(), Some("loopback"));
    assert_eq!(discovery["endpoint_id"].as_str(), Some(host_id.as_str()));
    assert_eq!(
        discovery["direct_addr"].as_str(),
        Some(host_addr_s.as_str())
    );
    assert_eq!(discovery["probe"]["online"], Value::Bool(true));
    assert_eq!(
        discovery["probe"]["device_name"].as_str(),
        Some(PEER_DEVICE_NAME)
    );
    assert_eq!(discovery["probe"]["path_mode"].as_str(), Some("p2p"));

    let pairing = &steps["pairing_connect"];
    assert_eq!(pairing["ok"], Value::Bool(true));
    assert_eq!(pairing["connected"], Value::Bool(true));
    assert_eq!(pairing["endpoint_id"].as_str(), Some(host_id.as_str()));
    assert_eq!(pairing["device_name"].as_str(), Some(PEER_DEVICE_NAME));
    assert_eq!(pairing["path_mode"].as_str(), Some("p2p"));
    assert_eq!(pairing["home_dir_present"], Value::Bool(true));
    assert_eq!(pairing["allow_file_transfer"], Value::Bool(true));
    assert_eq!(pairing["allow_remote_terminal"], Value::Bool(true));

    let status = &steps["status"];
    assert_eq!(status["ok"], Value::Bool(true));
    assert_eq!(status["path_mode"].as_str(), Some("p2p"));
    assert_eq!(status["hub_enabled"], Value::Bool(true));
    assert_eq!(status["device_name"].as_str(), Some(PEER_DEVICE_NAME));
    assert_eq!(status["endpoint_id"].as_str(), Some(host_id.as_str()));
    let agents = status["agents"].as_array().expect("agents array");
    assert_eq!(agents.len(), 1, "status: {status}");
    assert_eq!(agents[0]["id"].as_str(), Some(AGENT_ID));
    assert_eq!(agents[0]["adapter"].as_str(), Some("a2a-http"));
    assert_eq!(agents[0]["available"], Value::Bool(true));

    // File round-trip: sample file + pulled file + peer-side stored file all agree on SHA-256.
    let expected_file_bytes =
        format!("AetherDesk SDK-01 third-party sample file round-trip\ntext={SAMPLE_TEXT}\n")
            .into_bytes();
    let expected_sha256 = sha256_hex(&expected_file_bytes);
    let peer_file_bytes = std::fs::read(&remote_file).expect("peer received file");
    assert_eq!(peer_file_bytes, expected_file_bytes);
    let peer_sha256 = sha256_hex(&peer_file_bytes);
    let pulled_path = client_work.join("inbox").join("sdk01-roundtrip.pulled.txt");
    let pulled_bytes = std::fs::read(&pulled_path).expect("client pulled file");
    let pulled_sha256 = sha256_hex(&pulled_bytes);

    let file_step = &steps["file_roundtrip"];
    assert_eq!(file_step["ok"], Value::Bool(true));
    assert_eq!(
        file_step["bytes"].as_u64(),
        Some(expected_file_bytes.len() as u64)
    );
    assert_eq!(
        file_step["local_sha256"].as_str(),
        Some(expected_sha256.as_str())
    );
    assert_eq!(
        file_step["pulled_sha256"].as_str(),
        Some(expected_sha256.as_str())
    );
    assert_eq!(file_step["sha256_match"], Value::Bool(true));
    assert_eq!(peer_sha256, expected_sha256);
    assert_eq!(pulled_sha256, expected_sha256);
    assert_eq!(file_step["sdk_digest_match"], Value::Bool(true));
    assert_eq!(
        file_step["sdk_digest_push"].as_str(),
        file_step["sdk_digest_pull"].as_str()
    );
    assert_eq!(file_step["remote_listed"], Value::Bool(true));
    assert_eq!(
        file_step["remote_listed_size_bytes"].as_u64(),
        Some(expected_file_bytes.len() as u64)
    );

    // Agent A2A call: T2 challenge -> host physical approval (ticket stays on the Host) ->
    // identical ticket-less retry -> completed result.
    let a2a = &steps["agent_a2a"];
    assert_eq!(a2a["ok"], Value::Bool(true));
    assert_eq!(a2a["agent_id"].as_str(), Some(AGENT_ID));
    assert_eq!(a2a["request_id"].as_str(), Some(SAMPLE_REQUEST_ID));
    assert_eq!(a2a["trace_id"].as_str(), Some(SAMPLE_TRACE_ID));
    assert_eq!(a2a["challenge_required"], Value::Bool(true));
    assert_eq!(a2a["risk_tier"].as_str(), Some("T2"));
    assert_eq!(a2a["requires_physical_confirm"], Value::Bool(true));
    assert_eq!(a2a["approval_state"].as_str(), Some("approved"));
    // OKR6: 0x1D never hands a signed ticket to a remote peer; the sample reports the withheld
    // state and retries the identical request without any ticket.
    assert_eq!(a2a["remote_ticket_withheld"], Value::Bool(true));
    assert_eq!(a2a["retry_without_ticket"], Value::Bool(true));
    assert!(
        a2a.get("ticket_id").is_none(),
        "client must not report a ticket id"
    );
    assert!(a2a.get("ticket_mode").is_none());
    assert!(a2a.get("ticket_channel").is_none());
    assert_eq!(a2a["response_ok"], Value::Bool(true));
    assert_eq!(a2a["task_state"].as_str(), Some("completed"));
    let expected_reply = format!("sdk01-echo:{SAMPLE_TEXT}");
    assert_eq!(a2a["result_text"].as_str(), Some(expected_reply.as_str()));
    assert!(a2a["challenge_id"].as_str().is_some_and(|v| !v.is_empty()));
    let audit_anchor = a2a["audit_anchor_hash"]
        .as_str()
        .expect("audit_anchor_hash string");
    assert!(!audit_anchor.is_empty());

    // ---- Peer-side receipts ----
    assert!(
        approval_handled.load(Ordering::SeqCst),
        "peer approval simulator never saw a pending challenge"
    );
    let approval_state = approval_event
        .lock()
        .expect("approval event lock")
        .clone()
        .expect("approval event recorded");
    assert_eq!(approval_state.state, ApprovalState::Approved);
    // The Host-local approval event still mints the signed ticket; only the local Host can see
    // it, and the ticket attributes are verified through this Host-side receipt.
    let issued_ticket = approval_state
        .ticket
        .expect("peer issued ticket for the Host");
    assert!(!issued_ticket.ticket_id.is_empty());
    assert_eq!(
        issued_ticket.challenge_id,
        a2a["challenge_id"].as_str().unwrap_or_default()
    );
    assert_eq!(issued_ticket.request_id, SAMPLE_REQUEST_ID);
    assert_eq!(issued_ticket.task_id, SAMPLE_REQUEST_ID);
    assert_eq!(issued_ticket.caller_peer, client_id);
    assert_eq!(issued_ticket.method, "message/send");
    assert_eq!(issued_ticket.risk_tier, RiskTier::T2RemoteControl);
    assert_eq!(issued_ticket.channel, ConfirmationChannel::PhysicalConfirm);
    assert_eq!(issued_ticket.mode, ApprovalMode::ApproveOnce);

    // Upstream A2A HTTP request: exactly one approved call, with caller/trace/risk headers.
    let captured = agent_requests.lock().expect("agent requests lock").clone();
    assert_eq!(
        captured.len(),
        1,
        "upstream A2A agent must be called once (after approval): {captured:?}"
    );
    let upstream = &captured[0];
    assert_eq!(upstream.method, "POST");
    assert_eq!(upstream.path, format!("/a2a/{AGENT_ID}/rpc"));
    assert_eq!(
        upstream.headers.get("authorization").map(String::as_str),
        Some(format!("Bearer {AGENT_TOKEN}").as_str())
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-caller-peer")
            .map(String::as_str),
        Some(client_id.as_str())
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-caller-agent")
            .map(String::as_str),
        Some(SAMPLE_CALLER_AGENT)
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-caller-kind")
            .map(String::as_str),
        Some("remote_peer")
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-risk-tier")
            .map(String::as_str),
        Some("T2")
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-request-id")
            .map(String::as_str),
        Some(SAMPLE_REQUEST_ID)
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-trace-id")
            .map(String::as_str),
        Some(SAMPLE_TRACE_ID)
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-audit-anchor")
            .map(String::as_str),
        Some(audit_anchor)
    );
    assert_eq!(
        upstream
            .headers
            .get("x-aether-canonical-args-sha256")
            .map(|v| v.len()),
        Some(64)
    );
    assert_eq!(
        upstream.body.pointer("/method").and_then(Value::as_str),
        Some("message/send")
    );
    assert_eq!(
        upstream
            .body
            .pointer("/params/message/parts/0/text")
            .and_then(Value::as_str),
        Some(SAMPLE_TEXT)
    );

    // Tunnel audit channel strings (raw or direct-tcp transport variants are both acceptable).
    let tunnel_lines = tunnel_audit_lines
        .lock()
        .expect("tunnel audit lock")
        .clone();
    let joined = tunnel_lines.join("\n");
    assert!(
        tunnel_lines
            .iter()
            .any(|line| line.starts_with("已接入无画面隧道客户端 ")),
        "missing tunnel connect audit line: {joined}"
    );
    assert!(
        tunnel_lines
            .iter()
            .any(|line| line.starts_with("AgentCatalog(") && line.contains("exposed_agents=1")),
        "missing AgentCatalog audit line: {joined}"
    );
    assert!(
        tunnel_lines
            .iter()
            .any(|line| line.starts_with("ApprovalRequest(")
                && line.contains(&format!("agent={AGENT_ID}"))),
        "missing ApprovalRequest audit line: {joined}"
    );
    assert!(
        tunnel_lines
            .iter()
            .any(|line| line.contains("已接收文件(") && line.contains("sdk01-roundtrip.txt")),
        "missing file receive audit line: {joined}"
    );
    assert!(
        tunnel_lines
            .iter()
            .any(|line| line.contains("已发送文件(") && line.contains("sdk01-roundtrip.txt")),
        "missing file send audit line: {joined}"
    );

    // Structured audit log: chain valid + proxy/approval/ticket/fs actions recorded.
    let chain = audit_logger
        .verify_chain()
        .expect("audit chain verification");
    assert!(chain.valid, "audit chain invalid: {:?}", chain.error);
    assert!(chain.checked_entries > 0);
    let entries = read_recent_audit_entries(&audit_path, 200);
    assert!(
        entries
            .iter()
            .any(|e| e.action == "agent_hub_proxy_http" && e.allowed),
        "missing agent_hub_proxy_http audit entry: {entries:?}"
    );
    assert!(
        entries.iter().any(|e| e.action == "approval_challenge"),
        "missing approval_challenge audit entry: {entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.action == "approval_decision" && e.allowed),
        "missing approval_decision audit entry: {entries:?}"
    );
    // The Host consumed exactly its own held ticket for the sample's single execution.
    let consumes: Vec<_> = entries
        .iter()
        .filter(|e| e.action == "ticket_consume")
        .collect();
    assert_eq!(
        consumes.len(),
        1,
        "exactly one ticket_consume entry: {entries:?}"
    );
    let consume = consumes[0];
    assert!(
        consume.allowed,
        "consume entry must be allowed: {consume:?}"
    );
    assert_eq!(consume.peer_id, client_id);
    assert_eq!(
        consume.detail,
        format!("ticket={}", issued_ticket.ticket_id),
        "Host consumed the ticket it minted for this peer"
    );
    // Remote 0x1D never leaked the ticket; the withheld release is audited on the Host.
    assert!(
        entries.iter().any(|e| {
            e.action == "approval_ticket_withheld"
                && !e.allowed
                && e.peer_id == client_id
                && e.detail
                    .contains(&format!("challenge={}", issued_ticket.challenge_id))
        }),
        "missing approval_ticket_withheld audit entry: {entries:?}"
    );
    assert!(
        entries
            .iter()
            .all(|e| !(e.action == "approval_decision_rejected"
                || e.action == "ticket_bypass_rejected")),
        "no rejected decision or bypass expected on the happy path: {entries:?}"
    );
    assert!(
        tunnel_lines
            .iter()
            .any(|line| line.starts_with("ApprovalStatus(") && line.contains("challenge=")),
        "missing ApprovalStatus audit line: {joined}"
    );

    // Cleanup.
    host_task.abort();
    agent_task.abort();
    audit_collector.abort();
    host_ep.close().await;
    let _ = std::fs::remove_dir_all(&tmp_root);
}
