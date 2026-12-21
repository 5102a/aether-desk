//! HUB-01..05 integration evidence for the offline protocol/core harness onboarding slice.
//!
//! Scope: loopback-only (`127.0.0.1` dynamic ports), temp HOME/XDG, fake CLI scripts, and a
//! loopback mock A2A upstream. Never touches real user HOME, real logins/accounts, real
//! `aether-host`/`aether-viewer` binaries, the GUI, or external networks.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use aether_core::agent_hub::access::AccessTier;
use aether_core::agent_hub::dispatch::{
    DispatchReceipt, DispatchRequest, DispatchTarget, RecipientStatus,
};
use aether_core::agent_hub::harness_discovery::{
    discover_harness, discover_harnesses, DiscoveryOptions, HarnessKind, HarnessProbeStatus,
    FORBIDDEN_HARNESS_COMMANDS, HARNESS_VERSION_FLAG,
};
use aether_core::agent_hub::interop::{
    capability_matrix_for_adapter, capability_matrix_for_harness, classify_jsonrpc_response,
    InteropFramework, InteropOutcome, UNSUPPORTED_CAPABILITY_CODE,
};
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{now_unix_secs, DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::audit::{read_recent_audit_entries, AuditLogger};
use aether_core::protocol::approval::{
    AgentRpcRequestV2, AgentRpcResponseV2, ApprovalChallenge, ApprovalDecisionPayload,
    ApprovalMode, ApprovalState, ApprovalStatusQuery, ApprovalTicket, CallerKind,
    ConfirmationChannel, HitlErrorCode, AGENT_RPC_V2_VERSION,
};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::transport::SecretKey;
use aether_core::tunnel::{serve_tunnel_connection, TunnelClient, TunnelHostContext};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ───────────────────────────── helpers ─────────────────────────────

struct TestEnv {
    root: PathBuf,
}

impl TestEnv {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "aether-hub0105-{tag}-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.root.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn log_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|raw| {
            raw.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn exec_count(path: &Path) -> usize {
    log_lines(path).len()
}

/// Create a fake CLI harness that logs every invocation argv into `invoked.log` and prints a
/// deterministic version string. Only ever expected to be invoked with `--version`.
fn write_fake_version_cli(dir: &Path, base: &str, version: &str) -> PathBuf {
    let path = if cfg!(windows) {
        let p = dir.join(format!("{base}.cmd"));
        let script = format!(
            "@echo off\r\n>>\"%~dp0invoked.log\" echo %*\r\necho fake-{base} {version}\r\n"
        );
        std::fs::write(&p, script).unwrap();
        p
    } else {
        let p = dir.join(base);
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/invoked.log\"\necho \"fake-{base} {version}\"\n"
        );
        std::fs::write(&p, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };
    path
}

fn list_files_recursive(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if let Ok(rel) = path.strip_prefix(base) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// Create a fake custom CLI agent script (cross-platform) that logs every execution and echoes the
/// first argument as `ECHO:<prompt>`.
fn write_fake_exec_cli(scripts_dir: &Path, id: &str) -> (LocalAgentConfig, PathBuf) {
    let log_path = scripts_dir.join(format!("{id}.log"));
    let script_path = if cfg!(windows) {
        let p = scripts_dir.join(format!("{id}.cmd"));
        let script = format!("@echo off\r\n>>\"%~dp0{id}.log\" echo %*\r\necho ECHO:%~1\r\n");
        std::fs::write(&p, script).unwrap();
        p
    } else {
        let p = scripts_dir.join(id);
        let script =
            format!("#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/{id}.log\"\necho \"ECHO:$1\"\n");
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

fn make_hub(
    env: &TestEnv,
    endpoint_id: Option<String>,
    agents: Vec<LocalAgentConfig>,
) -> (Arc<AgentHubService>, PathBuf, String) {
    let endpoint_id = endpoint_id.unwrap_or_else(|| SecretKey::generate().public().to_string());
    let mut cfg = DeskAppConfig {
        device_name: "HubTestHost".to_string(),
        ..Default::default()
    };
    cfg.agent_hub.enabled = true;
    cfg.agent_hub.expose_to_peers = true;
    cfg.agent_hub.auto_wake_agents = true;
    cfg.agent_hub.agents = agents;
    let audit_path = env.root.join("audit.jsonl");
    let logger = AuditLogger::new(audit_path.clone());
    let hub = AgentHubService::new(
        endpoint_id.clone(),
        &cfg,
        None,
        env.root.join("artifacts"),
        Some(logger),
    );
    (hub, audit_path, endpoint_id)
}

fn message_body(task_id: Option<&str>, text: &str, metadata: Option<Value>) -> String {
    let mut message = json!({
        "role": "user",
        "parts": [{ "kind": "text", "text": text }]
    });
    if let Some(tid) = task_id {
        message["taskId"] = Value::String(tid.to_string());
    }
    if let Some(meta) = metadata {
        message["metadata"] = meta;
    }
    let mut params = json!({ "message": message });
    if let Some(tid) = task_id {
        params["taskId"] = Value::String(tid.to_string());
    }
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": format!("rpc-{}", task_id.unwrap_or("anon")),
        "method": "message/send",
        "params": params
    }))
    .unwrap()
}

fn base_rpc(
    caller_peer: &str,
    caller_kind: CallerKind,
    agent_id: &str,
    request_id: &str,
    trace_id: &str,
    body: String,
    ticket: Option<ApprovalTicket>,
) -> AgentRpcRequestV2 {
    AgentRpcRequestV2 {
        protocol_version: AGENT_RPC_V2_VERSION,
        request_id: request_id.to_string(),
        agent_id: agent_id.to_string(),
        jsonrpc_body: body,
        caller_peer: caller_peer.to_string(),
        caller_agent: Some("hub01-05-test".to_string()),
        caller_kind,
        trace_id: trace_id.to_string(),
        hop_count: 0,
        approval_ticket: ticket,
        peer_supports_v2: true,
    }
}

fn local_rpc(
    agent_id: &str,
    request_id: &str,
    trace_id: &str,
    body: String,
    ticket: Option<ApprovalTicket>,
) -> AgentRpcRequestV2 {
    base_rpc(
        "local",
        CallerKind::LocalUser,
        agent_id,
        request_id,
        trace_id,
        body,
        ticket,
    )
}

fn peer_rpc(
    peer_id: &str,
    agent_id: &str,
    request_id: &str,
    trace_id: &str,
    body: String,
    ticket: Option<ApprovalTicket>,
) -> AgentRpcRequestV2 {
    base_rpc(
        peer_id,
        CallerKind::RemotePeer,
        agent_id,
        request_id,
        trace_id,
        body,
        ticket,
    )
}

fn approve_locally(hub: &Arc<AgentHubService>, challenge: &ApprovalChallenge) -> ApprovalTicket {
    let ev = hub.on_approval_decision(ApprovalDecisionPayload {
        challenge_id: challenge.challenge_id.clone(),
        request_id: challenge.request_id.clone(),
        mode: ApprovalMode::ApproveOnce,
        channel: ConfirmationChannel::PhysicalConfirm,
        approver_id: "host-local-user".to_string(),
        decided_at_unix_ms: now_unix_secs() * 1000,
        reason: None,
    });
    assert_eq!(
        ev.state,
        ApprovalState::Approved,
        "local physical approval should succeed: {ev:?}"
    );
    ev.ticket.expect("approval ticket minted")
}

async fn call_local_with_approval(
    hub: &Arc<AgentHubService>,
    build: impl Fn(Option<ApprovalTicket>) -> AgentRpcRequestV2,
) -> AgentRpcResponseV2 {
    let first = hub.on_agent_rpc_v2(build(None)).await;
    assert_eq!(
        first.error_code,
        Some(HitlErrorCode::ApprovalRequired.code()),
        "expected HITL approval challenge, got: {first:?}"
    );
    let challenge = first.challenge.as_ref().expect("challenge payload");
    let ticket = approve_locally(hub, challenge);
    hub.on_agent_rpc_v2(build(Some(ticket))).await
}

async fn call_peer_with_approval(
    hub: &Arc<AgentHubService>,
    peer_id: &str,
    agent_id: &str,
    request_id: &str,
    trace_id: &str,
    body: String,
) -> AgentRpcResponseV2 {
    let first = hub
        .on_agent_rpc_v2(peer_rpc(
            peer_id,
            agent_id,
            request_id,
            trace_id,
            body.clone(),
            None,
        ))
        .await;
    assert_eq!(
        first.error_code,
        Some(HitlErrorCode::ApprovalRequired.code()),
        "expected remote HITL challenge, got: {first:?}"
    );
    let challenge = first.challenge.as_ref().expect("challenge payload");
    let ticket = approve_locally(hub, challenge);
    hub.on_agent_rpc_v2(peer_rpc(
        peer_id,
        agent_id,
        request_id,
        trace_id,
        body,
        Some(ticket),
    ))
    .await
}

// ───────────────────────────── HUB-01 ─────────────────────────────

#[test]
fn hub01_discovery_multi_path_status_uninstall_readonly() {
    let env = TestEnv::new("hub01");
    let home = env.dir("home");
    // Read-only login markers under the isolated temp HOME.
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(home.join(".omp")).unwrap();
    std::fs::write(
        home.join(".claude/.credentials.json"),
        r#"{"token":"test"}"#,
    )
    .unwrap();
    std::fs::write(home.join(".omp/auth.json"), "{}").unwrap();

    let d_codex_a = env.dir("bin/codex-a");
    let d_codex_b = env.dir("bin/codex-b");
    let d_claude = env.dir("bin/claude");
    let d_agy = env.dir("bin/agy");
    let d_omp = env.dir("bin/omp");
    write_fake_version_cli(&d_codex_a, "codex", "1.0.0");
    write_fake_version_cli(&d_codex_b, "codex", "1.0.0");
    write_fake_version_cli(&d_claude, "claude", "2.0.0");
    write_fake_version_cli(&d_agy, "agy", "3.0.0");
    write_fake_version_cli(&d_omp, "omp", "4.0.0");

    let path_var = std::env::join_paths([&d_codex_a, &d_codex_b, &d_claude, &d_agy, &d_omp])
        .unwrap()
        .to_string_lossy()
        .to_string();
    let opts = DiscoveryOptions::isolated(&home)
        .with_env("PATH", path_var)
        .with_env("OPENAI_API_KEY", "test-isolated-key");

    let home_before = list_files_recursive(&home);
    let probes = discover_harnesses(&opts);
    let home_after = list_files_recursive(&home);
    assert_eq!(
        home_before, home_after,
        "discovery must not create/modify files in HOME"
    );
    assert_eq!(probes.len(), 5, "all five harness kinds reported");

    let get = |kind: HarnessKind| -> &aether_core::agent_hub::harness_discovery::HarnessProbe {
        probes.iter().find(|p| p.kind == kind).expect("probe kind")
    };

    // Codex: multi-path candidate list, env login marker, --version only.
    let codex = get(HarnessKind::Codex);
    assert_eq!(codex.status, HarnessProbeStatus::Available);
    assert!(codex.installed && codex.logged_in);
    assert_eq!(codex.login_source.as_deref(), Some("env:OPENAI_API_KEY"));
    assert_eq!(codex.version.as_deref(), Some("fake-codex 1.0.0"));
    assert_eq!(codex.candidate_paths.len(), 2, "multi-path candidates");
    assert_eq!(
        codex.resolved_path.as_deref(),
        Some(d_codex_a.join("codex.cmd").to_string_lossy().as_ref())
    );

    // Claude Code: file login marker.
    let claude = get(HarnessKind::ClaudeCode);
    assert_eq!(claude.status, HarnessProbeStatus::Available);
    assert_eq!(
        claude.login_source.as_deref(),
        Some("file:~/.claude/.credentials.json")
    );

    // Antigravity: installed, version probed, but no login marker.
    let agy = get(HarnessKind::Antigravity);
    assert_eq!(agy.status, HarnessProbeStatus::NotLoggedIn);
    assert!(agy.installed && !agy.logged_in);
    assert_eq!(agy.version.as_deref(), Some("fake-agy 3.0.0"));
    assert!(agy.detail.contains("never runs login"));

    // Pi: not installed.
    let pi = get(HarnessKind::Pi);
    assert_eq!(pi.status, HarnessProbeStatus::NotInstalled);
    assert!(!pi.installed && pi.resolved_path.is_none());
    assert!(pi.candidate_paths.is_empty());
    assert!(pi.probed_commands.is_empty());

    // OMP: binary present but empty `{}` credential file is NOT a logged-in marker.
    let omp = get(HarnessKind::Omp);
    assert_eq!(omp.status, HarnessProbeStatus::NotLoggedIn);
    assert!(omp.installed && !omp.logged_in);
    assert!(omp.login_source.is_none());

    // Every probed command only ever used --version and no forbidden login/account subcommand.
    for probe in &probes {
        for argv in &probe.probed_commands {
            assert!(
                argv.iter().any(|a| a == HARNESS_VERSION_FLAG),
                "probe command must use {HARNESS_VERSION_FLAG}: {argv:?}"
            );
            for arg in argv {
                let lower = arg.to_ascii_lowercase();
                for forbidden in FORBIDDEN_HARNESS_COMMANDS {
                    assert_ne!(
                        lower, *forbidden,
                        "forbidden command '{forbidden}' must never be invoked"
                    );
                }
            }
        }
    }

    // Invocation logs confirm exactly one `--version` call per installed binary and no other argv.
    for dir in [&d_codex_a, &d_claude, &d_agy, &d_omp] {
        let lines = log_lines(&dir.join("invoked.log"));
        assert_eq!(
            lines,
            vec![HARNESS_VERSION_FLAG.to_string()],
            "unexpected invocation log in {}: {lines:?}",
            dir.display()
        );
    }
    assert!(
        !d_codex_b.join("invoked.log").exists(),
        "second PATH candidate must not be executed when first resolves"
    );

    // Uninstall handling: removing a binary flips the status to NotInstalled.
    let agy_bin = if cfg!(windows) {
        d_agy.join("agy.cmd")
    } else {
        d_agy.join("agy")
    };
    std::fs::remove_file(&agy_bin).unwrap();
    let agy_after = discover_harness(HarnessKind::Antigravity, &opts);
    assert_eq!(agy_after.status, HarnessProbeStatus::NotInstalled);
    assert!(!agy_after.installed);
    assert!(agy_after.candidate_paths.is_empty());

    // Multi-path fallback: removing the first Codex candidate resolves the second.
    let codex_a_bin = if cfg!(windows) {
        d_codex_a.join("codex.cmd")
    } else {
        d_codex_a.join("codex")
    };
    std::fs::remove_file(&codex_a_bin).unwrap();
    let codex_after = discover_harness(HarnessKind::Codex, &opts);
    assert_eq!(codex_after.status, HarnessProbeStatus::Available);
    assert_eq!(codex_after.candidate_paths.len(), 1);
    assert_eq!(
        codex_after.resolved_path.as_deref(),
        Some(d_codex_b.join("codex.cmd").to_string_lossy().as_ref())
    );
}

// ───────────────────────────── HUB-02 ─────────────────────────────

#[tokio::test]
async fn hub02_selection_catalog_rejection_and_selective_revocation() {
    let env = TestEnv::new("hub02");
    let scripts = env.dir("scripts");
    let (alpha_cfg, alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (beta_cfg, beta_log) = write_fake_exec_cli(&scripts, "beta");
    let (hub, audit_path, _) = make_hub(&env, None, vec![alpha_cfg, beta_cfg]);

    assert_eq!(
        hub.set_agent_selection(&["alpha"]).unwrap(),
        vec!["alpha".to_string()]
    );
    assert_eq!(hub.selected_agent_ids(), vec!["alpha".to_string()]);

    let catalog = hub.build_exposed_catalog(None);
    let ids: Vec<String> = catalog.agents.iter().map(|a| a.id.clone()).collect();
    assert_eq!(
        ids,
        vec!["alpha".to_string()],
        "only selected agents discoverable"
    );
    assert!(
        hub.build_local_agent_card("beta", "http://127.0.0.1:1")
            .is_none(),
        "unselected beta card must not be served"
    );
    assert!(hub
        .build_local_agent_card("alpha", "http://127.0.0.1:1")
        .is_some());

    // Known unselected agent id is rejected by the server with zero execution (-32006).
    let denied = hub
        .on_agent_rpc_v2(local_rpc(
            "beta",
            "req-unselected-beta",
            "trace-unselected-beta",
            message_body(Some("task-unselected-beta"), "ping", None),
            None,
        ))
        .await;
    assert!(!denied.ok);
    assert_eq!(
        denied.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(
        denied
            .error
            .as_deref()
            .unwrap_or("")
            .contains("not selected"),
        "expected selection denial, got: {denied:?}"
    );
    assert_eq!(exec_count(&beta_log), 0, "unselected beta must not execute");

    // Revoking one selected agent leaves the other callable.
    assert!(hub.deselect_agent("alpha"));
    assert!(hub.selected_agent_ids().is_empty());
    assert!(hub.build_exposed_catalog(None).agents.is_empty());
    assert!(hub.select_agent("beta"));
    assert_eq!(hub.selected_agent_ids(), vec!["beta".to_string()]);

    let denied_alpha = hub
        .on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-deselected-alpha",
            "trace-deselected-alpha",
            message_body(Some("task-deselected-alpha"), "ping", None),
            None,
        ))
        .await;
    assert_eq!(
        denied_alpha.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert_eq!(
        exec_count(&alpha_log),
        0,
        "deselected alpha must not execute"
    );

    let beta_ok = call_local_with_approval(&hub, |ticket| {
        local_rpc(
            "beta",
            "req-beta-ok",
            "trace-beta-ok",
            message_body(Some("task-beta-ok"), "ping", None),
            ticket,
        )
    })
    .await;
    assert!(beta_ok.ok, "selected beta must execute: {beta_ok:?}");
    assert_eq!(exec_count(&beta_log), 1);

    let audit = read_recent_audit_entries(&audit_path, 200);
    assert!(
        audit
            .iter()
            .any(|e| e.action == "agent_hub_selection_denied" && !e.allowed),
        "selection denial must be audited"
    );
}

// ───────────────────────────── HUB-03 ─────────────────────────────

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn content_length(headers: &str) -> usize {
    headers
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
        })
        .unwrap_or(0)
}

async fn spawn_mock_bridge(
    request_count: Arc<AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let count = Arc::clone(&request_count);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                loop {
                    if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                        if expected_total.is_none() {
                            let headers = String::from_utf8_lossy(&buf[..pos]).to_string();
                            expected_total = Some(pos + 4 + content_length(&headers));
                        }
                        if buf.len() >= expected_total.unwrap_or(0) {
                            break;
                        }
                    }
                    let Ok(n) = stream.read(&mut tmp).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.len() > 1_000_000 {
                        break;
                    }
                }
                let Some(pos) = find_subslice(&buf, b"\r\n\r\n") else {
                    return;
                };
                let headers = String::from_utf8_lossy(&buf[..pos]).to_string();
                let len = content_length(&headers);
                let end = (pos + 4 + len).min(buf.len());
                let req: Value = serde_json::from_slice(&buf[pos + 4..end]).unwrap_or(Value::Null);
                count.fetch_add(1, Ordering::SeqCst);

                let rpc_id = req.get("id").cloned().unwrap_or(Value::Null);
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
                let text = params
                    .get("message")
                    .and_then(|m| m.get("parts"))
                    .and_then(|p| p.get(0))
                    .and_then(|p| p.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let task_id = params
                    .get("message")
                    .and_then(|m| m.get("taskId"))
                    .and_then(Value::as_str)
                    .or_else(|| params.get("taskId").and_then(Value::as_str))
                    .unwrap_or("bridge-task")
                    .to_string();

                let response = if text.contains("chat-only") {
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {
                            "role": "agent",
                            "parts": [{ "kind": "text", "text": "just chatting, no takeover" }]
                        }
                    })
                } else if text.contains("bridge-error") {
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "error": { "code": -32000, "message": "upstream exploded" }
                    })
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": {
                            "id": task_id,
                            "contextId": "ctx-bridge",
                            "status": {
                                "state": "completed",
                                "message": {
                                    "role": "agent",
                                    "parts": [{ "kind": "text", "text": format!("BRIDGE:{text}") }]
                                },
                                "timestamp": "2026-12-21T00:00:00Z"
                            },
                            "artifacts": [{
                                "artifactId": "art-bridge",
                                "name": "bridge.md",
                                "parts": [{ "kind": "text", "text": format!("BRIDGE:{text}") }]
                            }],
                            "history": []
                        }
                    })
                };
                let payload = serde_json::to_string(&response).unwrap();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(payload.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/rpc"), handle)
}

#[tokio::test]
async fn hub03_interop_native_vs_http_bridge_unsupported_and_chat_only() {
    let env = TestEnv::new("hub03");
    let scripts = env.dir("scripts");
    let (native_cfg, native_log) = write_fake_exec_cli(&scripts, "native-a");
    let request_count = Arc::new(AtomicUsize::new(0));
    let (bridge_url, mock_handle) = spawn_mock_bridge(Arc::clone(&request_count)).await;

    let bridge_cfg = LocalAgentConfig {
        id: "bridge-a".to_string(),
        name: "Bridge A".to_string(),
        description: "Loopback mock HTTP A2A upstream".to_string(),
        adapter: LocalAgentAdapter::A2aHttp,
        enabled: true,
        expose_to_peers: true,
        endpoint_url: bridge_url,
        skills: vec!["echo".to_string()],
        auto_approve: false,
        ..Default::default()
    };
    let (hub, audit_path, _) = make_hub(&env, None, vec![native_cfg, bridge_cfg]);

    // Capability matrix: explicit false capabilities and framework classification.
    let native_matrix = capability_matrix_for_adapter(LocalAgentAdapter::CustomCli);
    let bridge_matrix = capability_matrix_for_adapter(LocalAgentAdapter::A2aHttp);
    assert!(!native_matrix.model_override);
    assert!(!bridge_matrix.model_override);
    assert!(native_matrix
        .missing_capabilities()
        .contains(&"model_override"));
    assert!(bridge_matrix
        .missing_capabilities()
        .contains(&"model_override"));
    assert!(capability_matrix_for_adapter(LocalAgentAdapter::CodexCli).all_supported());
    let pi_matrix = capability_matrix_for_harness(HarnessKind::Pi);
    assert!(!pi_matrix.all_supported());
    assert!(pi_matrix.missing_capabilities().contains(&"task_submit"));
    assert_eq!(
        InteropFramework::for_adapter(LocalAgentAdapter::CustomCli),
        InteropFramework::NativeA2aAdapter
    );
    assert_eq!(
        InteropFramework::for_adapter(LocalAgentAdapter::A2aHttp),
        InteropFramework::HttpA2aBridge
    );

    // Case 1: native adapter completes the task.
    let native_resp = call_local_with_approval(&hub, |ticket| {
        local_rpc(
            "native-a",
            "req-native-1",
            "trace-native-1",
            message_body(Some("task-native-1"), "probe-one", None),
            ticket,
        )
    })
    .await;
    assert!(native_resp.ok, "native call failed: {native_resp:?}");
    let native_outcome = classify_jsonrpc_response(&native_resp.jsonrpc_body);
    assert_eq!(
        native_outcome,
        InteropOutcome::Task {
            state: aether_core::agent_hub::a2a::TaskState::Completed,
            task_id: Some("task-native-1".to_string()),
        }
    );
    assert_eq!(exec_count(&native_log), 1);

    // Case 2: HTTP bridge with the same case set yields the same normalized semantics.
    let bridge_resp = call_local_with_approval(&hub, |ticket| {
        local_rpc(
            "bridge-a",
            "req-bridge-1",
            "trace-bridge-1",
            message_body(Some("task-bridge-1"), "probe-one", None),
            ticket,
        )
    })
    .await;
    assert!(bridge_resp.ok, "bridge call failed: {bridge_resp:?}");
    let bridge_outcome = classify_jsonrpc_response(&bridge_resp.jsonrpc_body);
    assert_eq!(
        bridge_outcome,
        InteropOutcome::Task {
            state: aether_core::agent_hub::a2a::TaskState::Completed,
            task_id: Some("task-bridge-1".to_string()),
        },
        "bridge must produce the same normalized Task semantics as native (state Completed)"
    );
    assert_eq!(request_count.load(Ordering::SeqCst), 1);

    // Case 3: dialogue-only (chat) reply from bridge is recognized/flagged, NOT takeover.
    let chat_resp = call_local_with_approval(&hub, |ticket| {
        local_rpc(
            "bridge-a",
            "req-bridge-chat",
            "trace-bridge-chat",
            message_body(Some("task-bridge-chat"), "chat-only", None),
            ticket,
        )
    })
    .await;
    assert!(
        chat_resp.ok,
        "dialogue-only normalization returns a task shape"
    );
    let chat_json: Value = serde_json::from_str(&chat_resp.jsonrpc_body).unwrap();
    let chat_result = &chat_json["result"];
    assert_eq!(chat_result["status"]["state"].as_str(), Some("failed"));
    assert_eq!(
        chat_result["metadata"]["dialogueOnly"].as_bool(),
        Some(true)
    );
    assert_eq!(chat_result["metadata"]["takeover"].as_bool(), Some(false));
    assert_eq!(
        chat_result["metadata"]["failedReason"].as_str(),
        Some("dialogue_only_not_task_takeover")
    );
    let chat_outcome = classify_jsonrpc_response(&chat_resp.jsonrpc_body);
    assert!(
        matches!(
            chat_outcome,
            InteropOutcome::Task {
                state: aether_core::agent_hub::a2a::TaskState::Failed,
                ..
            }
        ),
        "chat-only reply must not be classified as completed takeover: {chat_outcome:?}"
    );
    assert_eq!(request_count.load(Ordering::SeqCst), 2);

    // Case 4: upstream error propagates as an explicit error (never fake success).
    let bridge_err = call_local_with_approval(&hub, |ticket| {
        local_rpc(
            "bridge-a",
            "req-bridge-error",
            "trace-bridge-error",
            message_body(Some("task-bridge-error"), "bridge-error", None),
            ticket,
        )
    })
    .await;
    assert!(!bridge_err.ok);
    assert_eq!(bridge_err.error_code, Some(-32000));
    assert!(bridge_err
        .error
        .as_deref()
        .unwrap_or("")
        .contains("upstream exploded"));
    assert_eq!(request_count.load(Ordering::SeqCst), 3);

    // Case 5: unsupported capability is explicit (-32601) before gate/execution for both frameworks.
    let native_unsupported = hub
        .on_agent_rpc_v2(local_rpc(
            "native-a",
            "req-unsupported-native",
            "trace-unsupported-native",
            message_body(
                Some("task-unsupported-native"),
                "probe",
                Some(json!({ "model": "gpt-x" })),
            ),
            None,
        ))
        .await;
    assert!(!native_unsupported.ok);
    assert_eq!(
        native_unsupported.error_code,
        Some(UNSUPPORTED_CAPABILITY_CODE)
    );
    assert!(native_unsupported
        .error
        .as_deref()
        .unwrap_or("")
        .contains("unsupported capability 'model_override'"));
    let unsupported_json: Value = serde_json::from_str(&native_unsupported.jsonrpc_body).unwrap();
    assert_eq!(
        unsupported_json["error"]["data"]["unsupported"],
        "model_override"
    );
    assert_eq!(
        exec_count(&native_log),
        1,
        "unsupported must not execute native CLI"
    );

    let bridge_unsupported = hub
        .on_agent_rpc_v2(local_rpc(
            "bridge-a",
            "req-unsupported-bridge",
            "trace-unsupported-bridge",
            message_body(
                Some("task-unsupported-bridge"),
                "probe",
                Some(json!({ "reasoningEffort": "high" })),
            ),
            None,
        ))
        .await;
    assert!(!bridge_unsupported.ok);
    assert_eq!(
        bridge_unsupported.error_code,
        Some(UNSUPPORTED_CAPABILITY_CODE)
    );
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        3,
        "unsupported must not call upstream"
    );

    let audit = read_recent_audit_entries(&audit_path, 200);
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_unsupported_capability" && !e.allowed));

    mock_handle.abort();
}

// ───────────────────────────── HUB-04 ─────────────────────────────

async fn mint_dispatch_ticket(
    hub: &Arc<AgentHubService>,
    req: &DispatchRequest,
    instance_id: &str,
) -> ApprovalTicket {
    let target = req
        .targets
        .iter()
        .find(|t| t.instance_id == instance_id)
        .expect("target instance");
    let mut probe_req = req.clone();
    probe_req.approval_tickets.clear();
    let call = hub
        .build_dispatch_agent_request(&probe_req, target)
        .expect("build dispatch request");
    let first = hub.on_agent_rpc_v2(call).await;
    assert_eq!(
        first.error_code,
        Some(HitlErrorCode::ApprovalRequired.code()),
        "expected HITL challenge while minting dispatch ticket for {instance_id}: {first:?}"
    );
    let challenge = first.challenge.expect("challenge");
    approve_locally(hub, &challenge)
}

#[tokio::test]
async fn hub04_single_chat_broadcast_receipts_and_idempotent_replay() {
    let env = TestEnv::new("hub04");
    let scripts = env.dir("scripts");
    let (alpha_cfg, alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (beta_cfg, beta_log) = write_fake_exec_cli(&scripts, "beta");
    let (secret_cfg, secret_log) = write_fake_exec_cli(&scripts, "secret");
    let (hub, audit_path, _) = make_hub(&env, None, vec![alpha_cfg, beta_cfg, secret_cfg]);
    hub.set_agent_selection(&["alpha", "beta", "secret"])
        .unwrap();

    // Single-chat to one specified instance.
    let mut single = DispatchRequest {
        request_id: "single-1".to_string(),
        task_id: Some("task-single-1".to_string()),
        caller_peer: "local".to_string(),
        broadcast: false,
        method: "message/send".to_string(),
        rpc_body: message_body(None, "single-one", None),
        targets: vec![DispatchTarget::local("inst-alpha", "alpha")],
        approval_tickets: BTreeMap::new(),
    };
    let ticket = mint_dispatch_ticket(&hub, &single, "inst-alpha").await;
    single
        .approval_tickets
        .insert("inst-alpha".to_string(), ticket);
    let single_receipt = hub.dispatch_targets(single).await;
    assert!(!single_receipt.duplicate);
    assert!(!single_receipt.broadcast);
    assert_eq!(single_receipt.executed_count, 1);
    assert_eq!(single_receipt.results.len(), 1);
    let r = &single_receipt.results[0];
    assert_eq!(r.status, RecipientStatus::Delivered);
    assert!(r.executed);
    assert_eq!(
        r.task_state,
        Some(aether_core::agent_hub::a2a::TaskState::Completed)
    );
    assert_eq!(exec_count(&alpha_log), 1);
    assert_eq!(exec_count(&beta_log), 0);

    // Single-chat with multiple targets is rejected without executing anyone.
    let invalid_single = DispatchRequest {
        request_id: "single-invalid".to_string(),
        task_id: None,
        caller_peer: "local".to_string(),
        broadcast: false,
        method: "message/send".to_string(),
        rpc_body: message_body(None, "two", None),
        targets: vec![
            DispatchTarget::local("inst-alpha", "alpha"),
            DispatchTarget::local("inst-beta", "beta"),
        ],
        approval_tickets: BTreeMap::new(),
    };
    let invalid_receipt = hub.dispatch_targets(invalid_single).await;
    assert_eq!(invalid_receipt.executed_count, 0);
    assert!(invalid_receipt
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Denied && !r.executed));
    assert_eq!(exec_count(&alpha_log), 1);
    assert_eq!(exec_count(&beta_log), 0);

    // Broadcast within granted scope: offline/unauthorized recipients do not block others.
    hub.grant_access("peer-broadcaster", AccessTier::Dispatch, &["alpha", "beta"]);
    let mut broadcast = DispatchRequest {
        request_id: "bcast-1".to_string(),
        task_id: Some("task-bcast".to_string()),
        caller_peer: "peer-broadcaster".to_string(),
        broadcast: true,
        method: "message/send".to_string(),
        rpc_body: message_body(None, "bcast", None),
        targets: vec![
            DispatchTarget {
                instance_id: "inst-remote".to_string(),
                peer_id: "peer-offline".to_string(),
                agent_id: "alpha".to_string(),
            },
            DispatchTarget::local("inst-missing", "gamma-missing"),
            DispatchTarget::local("inst-secret", "secret"),
            DispatchTarget::local("inst-alpha", "alpha"),
            DispatchTarget::local("inst-beta", "beta"),
        ],
        approval_tickets: BTreeMap::new(),
    };
    let alpha_ticket = mint_dispatch_ticket(&hub, &broadcast, "inst-alpha").await;
    let beta_ticket = mint_dispatch_ticket(&hub, &broadcast, "inst-beta").await;
    broadcast
        .approval_tickets
        .insert("inst-alpha".to_string(), alpha_ticket);
    broadcast
        .approval_tickets
        .insert("inst-beta".to_string(), beta_ticket);

    let receipt: DispatchReceipt = hub.dispatch_targets(broadcast.clone()).await;
    assert!(!receipt.duplicate);
    assert!(receipt.broadcast);
    assert_eq!(receipt.executed_count, 2);
    let by_inst = |id: &str| {
        receipt
            .results
            .iter()
            .find(|r| r.instance_id == id)
            .unwrap_or_else(|| panic!("missing receipt for {id}"))
    };
    assert_eq!(by_inst("inst-remote").status, RecipientStatus::Offline);
    assert!(!by_inst("inst-remote").executed);
    assert_eq!(by_inst("inst-missing").status, RecipientStatus::Denied);
    assert!(!by_inst("inst-missing").executed);
    assert_eq!(by_inst("inst-secret").status, RecipientStatus::Denied);
    assert!(!by_inst("inst-secret").executed);
    assert_eq!(by_inst("inst-alpha").status, RecipientStatus::Delivered);
    assert!(by_inst("inst-alpha").executed);
    assert_eq!(by_inst("inst-beta").status, RecipientStatus::Delivered);
    assert!(by_inst("inst-beta").executed);
    // Multi-target broadcasts derive distinct per-instance task ids.
    assert_ne!(by_inst("inst-alpha").task_id, by_inst("inst-beta").task_id);
    assert_eq!(exec_count(&alpha_log), 2);
    assert_eq!(exec_count(&beta_log), 1);
    assert_eq!(
        exec_count(&secret_log),
        0,
        "unauthorized scope must not execute"
    );

    // Replaying the identical dispatch is idempotent: cached Duplicate receipts, zero re-execution.
    let replay = hub.dispatch_targets(broadcast).await;
    assert!(replay.duplicate);
    assert_eq!(replay.executed_count, 0);
    assert_eq!(replay.results.len(), 5);
    assert!(replay
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Duplicate && !r.executed));
    assert_eq!(
        exec_count(&alpha_log),
        2,
        "replay must not re-execute alpha"
    );
    assert_eq!(exec_count(&beta_log), 1, "replay must not re-execute beta");
    assert_eq!(exec_count(&secret_log), 0);

    // Peer-side audit evidence: per-receiver allow/deny entries recorded.
    let audit = read_recent_audit_entries(&audit_path, 500);
    let dispatch_entries: Vec<_> = audit
        .iter()
        .filter(|e| e.action == "agent_hub_dispatch")
        .collect();
    assert_eq!(
        dispatch_entries.len(),
        8,
        "2 invalid single + 1 single + 5 broadcast receiver entries"
    );
    assert!(dispatch_entries
        .iter()
        .any(|e| e.allowed && e.detail.contains("instance=inst-alpha")));
    assert!(dispatch_entries
        .iter()
        .any(|e| !e.allowed && e.detail.contains("instance=inst-secret")));
    assert!(dispatch_entries
        .iter()
        .any(|e| !e.allowed && e.detail.contains("instance=inst-remote")));
    assert!(dispatch_entries
        .iter()
        .all(|e| e.peer_id == "peer-broadcaster" || e.peer_id == "local"));
}

// ───────────────────────────── HUB-05 ─────────────────────────────

#[tokio::test]
async fn hub05_three_tiers_enforced_with_zero_peer_execution() {
    let env = TestEnv::new("hub05-tiers");
    let scripts = env.dir("scripts");
    let (alpha_cfg, alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (beta_cfg, beta_log) = write_fake_exec_cli(&scripts, "beta");
    let (hub, audit_path, _) = make_hub(&env, None, vec![alpha_cfg, beta_cfg]);
    hub.set_agent_selection(&["alpha", "beta"]).unwrap();

    // Local caller creates a completed task owned by peer-read for the read-only query test.
    let local_task = call_local_with_approval(&hub, |ticket| {
        local_rpc(
            "alpha",
            "req-local-owned",
            "trace-local-owned",
            message_body(
                Some("task-owned-read"),
                "ping",
                Some(json!({ "ownerPeerId": "peer-read" })),
            ),
            ticket,
        )
    })
    .await;
    assert!(local_task.ok, "local task creation failed: {local_task:?}");
    let alpha_baseline = exec_count(&alpha_log);
    assert_eq!(alpha_baseline, 1);

    // ── Tier 1: read_only ───────────────────────────────────────────
    hub.grant_access("peer-read", AccessTier::ReadOnly, &[]);

    let read_get = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-read",
            "alpha",
            "req-read-get",
            "trace-read-get",
            serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": "get-1",
                "method": "tasks/get",
                "params": { "id": "task-owned-read" }
            }))
            .unwrap(),
            None,
        ))
        .await;
    assert!(
        read_get.ok,
        "read_only tier must allow tasks/get: {read_get:?}"
    );
    let get_json: Value = serde_json::from_str(&read_get.jsonrpc_body).unwrap();
    assert_eq!(get_json["result"]["id"].as_str(), Some("task-owned-read"));

    // Obtain a real approval ticket while temporarily at dispatch tier, then downgrade to
    // read_only: the ticket must NOT bypass the tier check and nothing may execute.
    hub.grant_access("peer-read", AccessTier::Dispatch, &["alpha"]);
    let dispatch_body = message_body(Some("task-read-denied"), "ping", None);
    let challenge_resp = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-read",
            "alpha",
            "req-read-denied",
            "trace-read-denied",
            dispatch_body.clone(),
            None,
        ))
        .await;
    assert_eq!(
        challenge_resp.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let ticket = approve_locally(&hub, challenge_resp.challenge.as_ref().unwrap());
    hub.grant_access("peer-read", AccessTier::ReadOnly, &["alpha"]);
    let denied_dispatch = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-read",
            "alpha",
            "req-read-denied",
            "trace-read-denied",
            dispatch_body,
            Some(ticket),
        ))
        .await;
    assert!(!denied_dispatch.ok);
    assert_eq!(
        denied_dispatch.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(
        denied_dispatch
            .error
            .as_deref()
            .unwrap_or("")
            .contains("'read_only' does not satisfy required tier 'dispatch'"),
        "unexpected tier denial: {denied_dispatch:?}"
    );
    assert_eq!(
        exec_count(&alpha_log),
        alpha_baseline,
        "read_only dispatch denial must not execute peer task"
    );

    // read_only cannot submit an approval decision either.
    let read_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: "ch-x".to_string(),
            request_id: "req-x".to_string(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-read".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: None,
        },
        "peer-read",
    );
    assert_eq!(read_decision.state, ApprovalState::Denied);
    assert_eq!(
        read_decision.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(read_decision
        .message
        .as_deref()
        .unwrap_or("")
        .contains("does not satisfy required tier 'approve'"));

    // ── Tier 2: dispatch ────────────────────────────────────────────
    hub.grant_access("peer-dispatch", AccessTier::Dispatch, &["alpha"]);
    let beta_baseline = exec_count(&beta_log);
    let out_of_scope = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-dispatch",
            "beta",
            "req-dispatch-beta",
            "trace-dispatch-beta",
            message_body(Some("task-dispatch-beta"), "ping", None),
            None,
        ))
        .await;
    assert_eq!(
        out_of_scope.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(
        out_of_scope
            .error
            .as_deref()
            .unwrap_or("")
            .contains("outside the caller authorized scope"),
        "unexpected scope denial: {out_of_scope:?}"
    );
    assert_eq!(
        exec_count(&beta_log),
        beta_baseline,
        "out-of-scope agent must not execute"
    );

    let dispatch_ok = call_peer_with_approval(
        &hub,
        "peer-dispatch",
        "alpha",
        "req-dispatch-alpha",
        "trace-dispatch-alpha",
        message_body(None, "ping", None),
    )
    .await;
    assert!(
        dispatch_ok.ok,
        "dispatch tier must execute in-scope task: {dispatch_ok:?}"
    );
    assert_eq!(exec_count(&alpha_log), alpha_baseline + 1);

    let dispatch_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: "ch-y".to_string(),
            request_id: "req-y".to_string(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-dispatch".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: None,
        },
        "peer-dispatch",
    );
    assert_eq!(dispatch_decision.state, ApprovalState::Denied);
    assert_eq!(
        dispatch_decision.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(dispatch_decision
        .message
        .as_deref()
        .unwrap_or("")
        .contains("'dispatch' does not satisfy required tier 'approve'"));

    // ── Tier 3: approve ─────────────────────────────────────────────
    hub.grant_access("peer-approve", AccessTier::Approve, &[]);
    let approve_challenge_body = message_body(Some("task-approve-ch"), "ping", None);
    let challenge_resp = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-approve",
            "beta",
            "req-approve-ch",
            "trace-approve-ch",
            approve_challenge_body,
            None,
        ))
        .await;
    assert_eq!(
        challenge_resp.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let ch = challenge_resp.challenge.expect("challenge");
    let approve_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-approve".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: Some("owner deny allowed at approve tier".to_string()),
        },
        "peer-approve",
    );
    assert_eq!(approve_decision.state, ApprovalState::Denied);
    assert!(approve_decision.ticket.is_none());
    assert!(
        !approve_decision
            .message
            .as_deref()
            .unwrap_or("")
            .contains("does not satisfy required tier"),
        "approve tier must pass hub tier check into the gate: {approve_decision:?}"
    );

    // approve tier also satisfies dispatch methods (monotonic hierarchy).
    let approve_ok = call_peer_with_approval(
        &hub,
        "peer-approve",
        "beta",
        "req-approve-exec",
        "trace-approve-exec",
        message_body(None, "ping", None),
    )
    .await;
    assert!(approve_ok.ok, "approve tier must execute: {approve_ok:?}");
    assert_eq!(exec_count(&beta_log), beta_baseline + 1);

    // Access revocation: next request from the peer is denied with zero execution.
    let beta_before_revoke = exec_count(&beta_log);
    hub.revoke_access("peer-approve");
    let revoked = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-approve",
            "beta",
            "req-after-revoke",
            "trace-after-revoke",
            message_body(Some("task-after-revoke"), "ping", None),
            None,
        ))
        .await;
    assert_eq!(
        revoked.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(revoked.error.as_deref().unwrap_or("").contains("revoked"));
    assert_eq!(
        exec_count(&beta_log),
        beta_before_revoke,
        "revoked caller must not execute"
    );
    let revoked_status = hub.on_approval_status_for_peer(
        ApprovalStatusQuery {
            challenge_id: "ch-any".to_string(),
            request_id: "req-any".to_string(),
        },
        "peer-approve",
    );
    assert_eq!(revoked_status.state, ApprovalState::Denied);
    assert!(revoked_status
        .message
        .as_deref()
        .unwrap_or("")
        .contains("revoked"));

    let audit = read_recent_audit_entries(&audit_path, 300);
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_access_denied" && !e.allowed));
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_approval_decision_denied" && !e.allowed));
}

#[tokio::test]
async fn hub02_hub05_revocation_on_existing_tunnel_connection_next_request() {
    let env = TestEnv::new("hub05-tunnel");
    let scripts = env.dir("scripts");
    let (alpha_cfg, alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (beta_cfg, beta_log) = write_fake_exec_cli(&scripts, "beta");

    let host_key = SecretKey::generate();
    let host_id = host_key.public().to_string();
    let peer_key = SecretKey::generate();
    let peer_id = peer_key.public().to_string();
    let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(host_key))
        .await
        .unwrap();
    host_ep.set_allowed_peer_ids(vec![peer_id.clone()]);
    let peer_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(peer_key))
        .await
        .unwrap();

    let (hub, audit_path, _) = make_hub(&env, Some(host_id), vec![alpha_cfg, beta_cfg]);
    hub.set_agent_selection(&["alpha", "beta"]).unwrap();
    hub.grant_access(&peer_id, AccessTier::Dispatch, &["alpha", "beta"]);

    let mut perms = HashMap::new();
    perms.insert(
        peer_id.to_ascii_lowercase(),
        PeerPermissions {
            agent_hub: true,
            ..Default::default()
        },
    );
    let ctx = TunnelHostContext::new(
        "HubTunnelHost",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_audit_logger(AuditLogger::new(audit_path.clone()))
    .with_peer_permissions(Arc::new(RwLock::new(perms)))
    .with_agent_hub(Arc::clone(&hub));

    let host_addr = host_ep.endpoint_addr();
    let host_ep_bg = host_ep.clone();
    let host_task = tokio::spawn(async move {
        while let Ok(conn) = host_ep_bg.accept_authorized().await {
            let ctx_c = ctx.clone();
            tokio::spawn(async move { serve_tunnel_connection(conn, ctx_c).await });
        }
    });

    let client = TunnelClient::new(peer_ep.connect_tunnel(host_addr.clone()).await.unwrap());

    async fn tunnel_call_with_approval(
        client: &TunnelClient,
        hub: &Arc<AgentHubService>,
        peer_id: &str,
        agent: &str,
        request_id: &str,
        text: &str,
    ) -> (AgentRpcResponseV2, ApprovalChallenge) {
        let body = message_body(None, text, None);
        let first = client
            .call_agent_rpc_v2(peer_rpc(
                peer_id,
                agent,
                request_id,
                &format!("trace-{request_id}"),
                body.clone(),
                None,
            ))
            .await
            .expect("tunnel challenge rpc");
        assert_eq!(
            first.error_code,
            Some(HitlErrorCode::ApprovalRequired.code()),
            "expected tunnel HITL challenge: {first:?}"
        );
        let challenge = first.challenge.clone().expect("challenge");
        let ticket = approve_locally(hub, &challenge);
        let resp = client
            .call_agent_rpc_v2(peer_rpc(
                peer_id,
                agent,
                request_id,
                &format!("trace-{request_id}"),
                body,
                Some(ticket),
            ))
            .await
            .expect("tunnel ticketed rpc");
        (resp, challenge)
    }

    // Existing connection executes alpha and beta once.
    let (alpha_first, _) =
        tunnel_call_with_approval(&client, &hub, &peer_id, "alpha", "req-tun-alpha-1", "ping")
            .await;
    assert!(alpha_first.ok, "alpha tunnel call failed: {alpha_first:?}");
    assert_eq!(exec_count(&alpha_log), 1);

    let (beta_first, _) =
        tunnel_call_with_approval(&client, &hub, &peer_id, "beta", "req-tun-beta-1", "ping").await;
    assert!(beta_first.ok, "beta tunnel call failed: {beta_first:?}");
    assert_eq!(exec_count(&beta_log), 1);

    // HUB-02 revocation (deselect one of two) on the SAME open connection: beta denied next
    // request while alpha still works and the tunnel stays alive.
    assert!(hub.deselect_agent("beta"));
    let beta_denied = client
        .call_agent_rpc_v2(peer_rpc(
            &peer_id,
            "beta",
            "req-tun-beta-2",
            "trace-tun-beta-2",
            message_body(Some("task-tun-beta-2"), "ping", None),
            None,
        ))
        .await
        .expect("tunnel response");
    assert!(!beta_denied.ok);
    assert_eq!(
        beta_denied.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(beta_denied
        .error
        .as_deref()
        .unwrap_or("")
        .contains("not selected"));
    assert_eq!(exec_count(&beta_log), 1);

    let (alpha_second, alpha_challenge) =
        tunnel_call_with_approval(&client, &hub, &peer_id, "alpha", "req-tun-alpha-2", "ping")
            .await;
    assert!(
        alpha_second.ok,
        "other agent must remain callable on existing tunnel: {alpha_second:?}"
    );
    assert_eq!(exec_count(&alpha_log), 2);

    // HUB-05 revocation: revoke all access of the peer while the connection remains open; the
    // very next request on that connection is denied.
    hub.revoke_access(&peer_id);
    let revoked_resp = client
        .call_agent_rpc_v2(peer_rpc(
            &peer_id,
            "alpha",
            "req-tun-alpha-3",
            "trace-tun-alpha-3",
            message_body(Some("task-tun-alpha-3"), "ping", None),
            None,
        ))
        .await
        .expect("tunnel response after revoke");
    assert!(!revoked_resp.ok);
    assert_eq!(
        revoked_resp.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(revoked_resp
        .error
        .as_deref()
        .unwrap_or("")
        .contains("revoked"));
    assert_eq!(exec_count(&alpha_log), 2, "revoked peer must not execute");

    let status = client
        .query_approval_status(ApprovalStatusQuery {
            challenge_id: alpha_challenge.challenge_id.clone(),
            request_id: alpha_challenge.request_id.clone(),
        })
        .await
        .expect("tunnel status response");
    assert_eq!(status.state, ApprovalState::Denied);
    assert_eq!(
        status.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(status.message.as_deref().unwrap_or("").contains("revoked"));

    // Re-grant and re-select beta on the same still-open tunnel: it works again (connection
    // survived the revocation, proving per-request enforcement rather than connection teardown).
    hub.grant_access(&peer_id, AccessTier::Dispatch, &["alpha", "beta"]);
    assert!(hub.select_agent("beta"));
    let (beta_again, _) =
        tunnel_call_with_approval(&client, &hub, &peer_id, "beta", "req-tun-beta-3", "ping").await;
    assert!(
        beta_again.ok,
        "re-granted tunnel call failed: {beta_again:?}"
    );
    assert_eq!(exec_count(&beta_log), 2);

    client.close();
    host_task.abort();
    peer_ep.close().await;
    host_ep.close().await;
    let _ = std::fs::remove_dir_all(&env.root);
}
