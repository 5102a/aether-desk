//! HUB-01..05 integration evidence for the offline protocol/core harness onboarding slice.
//!
//! Scope: loopback-only (`127.0.0.1` dynamic ports), temp HOME/XDG, fake CLI scripts, and a
//! loopback mock A2A upstream. Never touches real user HOME, real logins/accounts, real
//! `aether-host`/`aether-viewer` binaries, the GUI, or external networks.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aether_core::agent_hub::access::{AccessGrant, AccessTier, CallerAccess, ALL_AGENTS};
use aether_core::agent_hub::dispatch::{
    DispatchReceipt, DispatchRequest, DispatchTarget, RecipientStatus, MAX_DISPATCH_RECEIPTS,
};
use aether_core::agent_hub::harness_discovery::{
    discover_harness, discover_harnesses, DiscoveryOptions, HarnessKind, HarnessProbeStatus,
    FORBIDDEN_HARNESS_COMMANDS, HARNESS_VERSION_FLAG,
};
use aether_core::agent_hub::interop::{
    bridge_method_allowed, capability_matrix_for_adapter, capability_matrix_for_harness,
    classify_jsonrpc_response, CapabilityMatrix, CapabilitySupport, InteropFramework,
    InteropOutcome, UNSUPPORTED_CAPABILITY_CODE,
};
use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{now_unix_secs, DeskAppConfig, LocalAgentAdapter, LocalAgentConfig};
use aether_core::audit::{read_recent_audit_entries, AuditLogger};
use aether_core::peer_acl::PeerAcl;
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

/// POSIX-sh snippet that resolves the script directory into `$d` without external commands.
/// Harness probes run with an isolated PATH that may contain only the fake CLI directories.
const SHELL_SCRIPT_DIR: &str = "d=${0%/*}; if [ \"$d\" = \"$0\" ]; then d=.; fi";

/// Expected on-disk path for a fake CLI script: `.cmd` on Windows, extensionless on Unix.
fn cli_path(dir: &Path, base: &str) -> PathBuf {
    if cfg!(windows) {
        dir.join(format!("{base}.cmd"))
    } else {
        dir.join(base)
    }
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
            "#!/bin/sh\n{SHELL_SCRIPT_DIR}\necho \"$@\" >> \"$d/invoked.log\"\necho \"fake-{base} {version}\"\n"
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

fn write_exec_script(dir: &Path, base: &str, win_script: &str, unix_script: &str) -> PathBuf {
    if cfg!(windows) {
        let p = dir.join(format!("{base}.cmd"));
        std::fs::write(&p, win_script).unwrap();
        p
    } else {
        let p = dir.join(base);
        std::fs::write(&p, unix_script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }
}

/// Fake CLI that logs its child environment (HOME/AppData/XDG/TEMP + a leak sentinel) and argv.
fn write_fake_env_version_cli(dir: &Path, base: &str, version: &str) -> PathBuf {
    let win = format!(
        "@echo off\r\n>>\"%~dp0invoked.log\" echo %*\r\n>>\"%~dp0env.log\" echo HOME=%HOME%\r\n>>\"%~dp0env.log\" echo USERPROFILE=%USERPROFILE%\r\n>>\"%~dp0env.log\" echo APPDATA=%APPDATA%\r\n>>\"%~dp0env.log\" echo LOCALAPPDATA=%LOCALAPPDATA%\r\n>>\"%~dp0env.log\" echo XDG_CONFIG_HOME=%XDG_CONFIG_HOME%\r\n>>\"%~dp0env.log\" echo XDG_DATA_HOME=%XDG_DATA_HOME%\r\n>>\"%~dp0env.log\" echo TEMP=%TEMP%\r\n>>\"%~dp0env.log\" echo LEAK=%AETHER_PROBE_LEAK_SENTINEL%\r\necho fake-{base} {version}\r\n"
    );
    let unix = format!(
        "#!/bin/sh\n{SHELL_SCRIPT_DIR}\necho \"$@\" >> \"$d/invoked.log\"\n{{\necho \"HOME=$HOME\"\necho \"USERPROFILE=$USERPROFILE\"\necho \"APPDATA=$APPDATA\"\necho \"LOCALAPPDATA=$LOCALAPPDATA\"\necho \"XDG_CONFIG_HOME=$XDG_CONFIG_HOME\"\necho \"XDG_DATA_HOME=$XDG_DATA_HOME\"\necho \"TEMP=$TEMP\"\necho \"LEAK=$AETHER_PROBE_LEAK_SENTINEL\"\n}} >> \"$d/env.log\"\necho \"fake-{base} {version}\"\n"
    );
    write_exec_script(dir, base, &win, &unix)
}

struct EnvVarGuard {
    key: &'static str,
    old: Option<OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let old = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, old }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match &self.old {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

/// Fake custom CLI that takes about a second before replying, used to hold an in-progress task.
fn write_fake_slow_exec_cli(scripts_dir: &Path, id: &str) -> (LocalAgentConfig, PathBuf) {
    let log_path = scripts_dir.join(format!("{id}.log"));
    let win = format!(
        "@echo off\r\n>>\"%~dp0{id}.log\" echo %*\r\nping -n 2 127.0.0.1 >nul\r\necho ECHO:%~1\r\n"
    );
    let unix = format!(
        "#!/bin/sh\n{SHELL_SCRIPT_DIR}\necho \"$@\" >> \"$d/{id}.log\"\nsleep 1\necho \"ECHO:$1\"\n"
    );
    let script_path = write_exec_script(scripts_dir, id, &win, &unix);
    let cfg = LocalAgentConfig {
        id: id.to_string(),
        name: format!("Fake slow {id}"),
        description: format!("Fake slow custom CLI agent {id}"),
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
        Some(cli_path(&d_codex_a, "codex").to_string_lossy().as_ref())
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
    let agy_bin = cli_path(&d_agy, "agy");
    std::fs::remove_file(&agy_bin).unwrap();
    let agy_after = discover_harness(HarnessKind::Antigravity, &opts);
    assert_eq!(agy_after.status, HarnessProbeStatus::NotInstalled);
    assert!(!agy_after.installed);
    assert!(agy_after.candidate_paths.is_empty());

    // Multi-path fallback: removing the first Codex candidate resolves the second.
    let codex_a_bin = cli_path(&d_codex_a, "codex");
    std::fs::remove_file(&codex_a_bin).unwrap();
    let codex_after = discover_harness(HarnessKind::Codex, &opts);
    assert_eq!(codex_after.status, HarnessProbeStatus::Available);
    assert_eq!(codex_after.candidate_paths.len(), 1);
    assert_eq!(
        codex_after.resolved_path.as_deref(),
        Some(cli_path(&d_codex_b, "codex").to_string_lossy().as_ref())
    );
}

#[test]
fn hub01_probe_failures_fallback_and_child_env_isolation() {
    // F7: non-zero exit and timeout produce ProbeFailed, and a failed first candidate falls
    // through to the next candidate in order.
    let env = TestEnv::new("hub01-probe");
    let home = env.dir("home");
    let d_fail = env.dir("bin/fail");
    write_exec_script(
        &d_fail,
        "codex",
        "@echo off\r\necho fail-version 1>&2\r\nexit /b 7\r\n",
        "#!/bin/sh\necho fail-version >&2\nexit 7\n",
    );
    let fail_opts =
        DiscoveryOptions::isolated(&home).with_env("PATH", d_fail.to_string_lossy().to_string());
    let failed = discover_harness(HarnessKind::Codex, &fail_opts);
    assert_eq!(failed.status, HarnessProbeStatus::ProbeFailed);
    assert!(
        failed.installed,
        "candidate exists even when version probe fails"
    );
    assert!(failed.version.is_none());
    assert!(
        failed.detail.to_ascii_lowercase().contains("7")
            || failed.detail.to_ascii_lowercase().contains("exit"),
        "ProbeFailed detail should describe non-zero exit: {failed:?}"
    );
    assert_eq!(failed.probed_commands.len(), 1);
    assert!(
        failed.probed_commands[0]
            .iter()
            .any(|a| a == HARNESS_VERSION_FLAG),
        "probed command should include --version: {:?}",
        failed.probed_commands
    );

    let d_timeout = env.dir("bin/timeout");
    let timeout_unix = format!(
        "#!/bin/sh\n{SHELL_SCRIPT_DIR}\nwhile [ ! -f \"$d/stop\" ]; do :; done\necho done\n"
    );
    write_exec_script(
        &d_timeout,
        "codex",
        "@echo off\r\n:loop\r\nif exist \"%~dp0stop\" goto done\r\ngoto loop\r\n:done\r\necho done\r\n",
        &timeout_unix,
    );
    let mut timeout_opts =
        DiscoveryOptions::isolated(&home).with_env("PATH", d_timeout.to_string_lossy().to_string());
    timeout_opts.version_timeout = Duration::from_millis(200);
    let started = std::time::Instant::now();
    let timed_out = discover_harness(HarnessKind::Codex, &timeout_opts);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "timeout probe should return promptly, took {:?}",
        started.elapsed()
    );
    assert_eq!(timed_out.status, HarnessProbeStatus::ProbeFailed);
    assert!(timed_out.version.is_none());
    assert!(
        timed_out.detail.to_ascii_lowercase().contains("timed out")
            || timed_out.detail.to_ascii_lowercase().contains("timeout"),
        "ProbeFailed detail should describe timeout: {timed_out:?}"
    );

    let d_first = env.dir("bin/first");
    let d_second = env.dir("bin/second");
    let first_unix = format!(
        "#!/bin/sh\n{SHELL_SCRIPT_DIR}\necho \"$@\" >> \"$d/invoked.log\"\necho first-broken >&2\nexit 3\n"
    );
    write_exec_script(
        &d_first,
        "codex",
        "@echo off\r\n>>\"%~dp0invoked.log\" echo %*\r\necho first-broken 1>&2\r\nexit /b 3\r\n",
        &first_unix,
    );
    write_fake_version_cli(&d_second, "codex", "9.9.9");
    let path_var = std::env::join_paths([&d_first, &d_second])
        .unwrap()
        .to_string_lossy()
        .to_string();
    let fallback_opts = DiscoveryOptions::isolated(&home)
        .with_env("PATH", path_var)
        .with_env("OPENAI_API_KEY", "test-isolated-key");
    let fallback = discover_harness(HarnessKind::Codex, &fallback_opts);
    assert_eq!(fallback.status, HarnessProbeStatus::Available);
    assert_eq!(fallback.version.as_deref(), Some("fake-codex 9.9.9"));
    assert_eq!(
        fallback.resolved_path.as_deref(),
        Some(cli_path(&d_second, "codex").to_string_lossy().as_ref())
    );
    assert_eq!(
        fallback.probed_commands.len(),
        2,
        "failed first candidate then successful second candidate should both be recorded"
    );
    assert_eq!(log_lines(&d_first.join("invoked.log")), vec!["--version"]);
    assert_eq!(log_lines(&d_second.join("invoked.log")), vec!["--version"]);

    // F4: from_process_env uses the real HOME only read-only; the probe child gets a temporary
    // isolated HOME/AppData/XDG/TEMP and does not inherit a sentinel process env var.
    let bin_dir = env.dir("bin/env");
    let fake_pi = write_fake_env_version_cli(&bin_dir, "pi", "1.2.3");
    let temp_home = env.dir("env-home");
    std::fs::create_dir_all(temp_home.join(".pi")).unwrap();
    std::fs::write(temp_home.join(".pi/auth.json"), r#"{"token":"test"}"#).unwrap();

    let mut opts = DiscoveryOptions::from_process_env();
    let real_home = opts.home_dir.clone();
    let real_home_str = real_home.to_string_lossy().to_string();
    opts.home_dir = temp_home.clone();
    opts.extra_search_dirs = vec![bin_dir.clone()];
    opts.env = None;
    opts.version_timeout = Duration::from_secs(5);

    let _pi_bin_guard = EnvVarGuard::set("AETHER_HARNESS_PI_BIN", &fake_pi);
    let _leak_guard = EnvVarGuard::set("AETHER_PROBE_LEAK_SENTINEL", "do-not-leak");
    let env_home_before = (std::env::var_os("HOME"), std::env::var_os("USERPROFILE"));
    let temp_home_before = list_files_recursive(&temp_home);

    let pi = discover_harness(HarnessKind::Pi, &opts);
    assert_eq!(pi.status, HarnessProbeStatus::Available, "pi probe: {pi:?}");
    assert_eq!(pi.version.as_deref(), Some("fake-pi 1.2.3"));
    assert_eq!(
        pi.resolved_path.as_deref(),
        Some(fake_pi.to_string_lossy().as_ref())
    );
    assert_eq!(
        std::env::var_os("HOME"),
        env_home_before.0,
        "probe must not mutate process HOME"
    );
    assert_eq!(
        std::env::var_os("USERPROFILE"),
        env_home_before.1,
        "probe must not mutate process USERPROFILE"
    );
    assert_eq!(
        list_files_recursive(&temp_home),
        temp_home_before,
        "discovery must not write into the real/temp HOME used only read-only"
    );
    assert_eq!(log_lines(&bin_dir.join("invoked.log")), vec!["--version"]);

    let env_log = std::fs::read_to_string(bin_dir.join("env.log")).expect("env.log written");
    let env_map: HashMap<String, String> = env_log
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    let temp_root = std::env::temp_dir().to_string_lossy().to_ascii_lowercase();
    let temp_home_str = temp_home.to_string_lossy().to_string();
    let probe_home = PathBuf::from(
        env_map
            .get("HOME")
            .unwrap_or_else(|| panic!("missing HOME in probe child env log: {env_map:?}")),
    );
    let probe_home_lower = probe_home.to_string_lossy().to_ascii_lowercase();
    assert!(
        probe_home_lower.starts_with(&temp_root)
            && probe_home_lower.contains("aether-harness-probe-"),
        "probe child HOME should be a dedicated temp dir, got {}",
        probe_home.display()
    );
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "TEMP",
    ] {
        let val = env_map
            .get(key)
            .unwrap_or_else(|| panic!("missing {key} in probe child env log: {env_map:?}"));
        assert!(
            !val.is_empty(),
            "probe child {key} should be pinned to a temp dir, got empty"
        );
        let val_lower = val.to_ascii_lowercase();
        assert!(
            val_lower.starts_with(&probe_home_lower),
            "probe child {key}={val} should live under dedicated probe HOME {}",
            probe_home.display()
        );
        assert_ne!(
            val, &real_home_str,
            "probe child {key} must not equal real HOME"
        );
        assert_ne!(
            val, &temp_home_str,
            "probe child {key} must not equal the caller's read-only temp HOME"
        );
    }
    assert_eq!(
        env_map.get("LEAK").map(String::as_str),
        Some(""),
        "probe child must not inherit arbitrary process env variables"
    );
    assert!(
        !probe_home.exists(),
        "probe temp HOME should be removed after the probe: {}",
        probe_home.display()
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

/// Mock A2A bridge that holds the first request until `release` is notified, used to prove
/// in-flight cancellation cleanup deterministically.
async fn spawn_slow_mock_bridge() -> (
    String,
    Arc<AtomicUsize>,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let request_count = Arc::new(AtomicUsize::new(0));
    let first_seen = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let count = Arc::clone(&request_count);
    let first_seen_task = Arc::clone(&first_seen);
    let release_task = Arc::clone(&release);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let count = Arc::clone(&count);
            let first_seen = Arc::clone(&first_seen_task);
            let release = Arc::clone(&release_task);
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
                let seq = count.fetch_add(1, Ordering::SeqCst);
                if seq == 0 {
                    first_seen.notify_one();
                    release.notified().await;
                }
                let rpc_id = req.get("id").cloned().unwrap_or(Value::Null);
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
                let task_id = params
                    .get("message")
                    .and_then(|m| m.get("taskId"))
                    .and_then(Value::as_str)
                    .or_else(|| params.get("taskId").and_then(Value::as_str))
                    .unwrap_or("slow-task")
                    .to_string();
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": {
                        "id": task_id,
                        "contextId": "ctx-slow",
                        "status": {
                            "state": "completed",
                            "message": {
                                "role": "agent",
                                "parts": [{ "kind": "text", "text": "SLOW:done" }]
                            },
                            "timestamp": "2026-12-21T00:00:00Z"
                        },
                        "artifacts": [],
                        "history": []
                    }
                });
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
    (
        format!("http://{addr}/rpc"),
        request_count,
        first_seen,
        release,
        handle,
    )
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
    // F1: local CLI adapters do not claim dialogue-only detection; HTTP bridge normalizes it
    // natively and exposes task operations only as proxy passthrough.
    let codex_matrix = capability_matrix_for_adapter(LocalAgentAdapter::CodexCli);
    assert!(!codex_matrix.dialogue_only_detection);
    assert_eq!(
        codex_matrix.support.dialogue_only_detection,
        CapabilitySupport::Unsupported
    );
    assert_eq!(
        codex_matrix.support.model_override,
        CapabilitySupport::Native
    );
    assert!(codex_matrix.model_override);
    assert!(!codex_matrix.all_supported());
    assert!(codex_matrix
        .missing_capabilities()
        .contains(&"dialogue_only_detection"));
    assert!(!native_matrix.dialogue_only_detection);
    assert_eq!(
        native_matrix.support.dialogue_only_detection,
        CapabilitySupport::Unsupported
    );
    assert_eq!(
        bridge_matrix.support.dialogue_only_detection,
        CapabilitySupport::Native
    );
    assert_eq!(
        bridge_matrix.support.task_submit,
        CapabilitySupport::ProxyPassthrough
    );
    assert_eq!(
        bridge_matrix.support.model_override,
        CapabilitySupport::Unsupported
    );
    let check_consistency = |m: &CapabilityMatrix| {
        let supported = |s: CapabilitySupport| s != CapabilitySupport::Unsupported;
        assert_eq!(m.task_submit, supported(m.support.task_submit));
        assert_eq!(m.task_query, supported(m.support.task_query));
        assert_eq!(m.task_cancel, supported(m.support.task_cancel));
        assert_eq!(m.streaming, supported(m.support.streaming));
        assert_eq!(m.auto_wake, supported(m.support.auto_wake));
        assert_eq!(m.model_override, supported(m.support.model_override));
        assert_eq!(m.file_parts, supported(m.support.file_parts));
        assert_eq!(m.hitl_approval, supported(m.support.hitl_approval));
        assert_eq!(m.task_takeover, supported(m.support.task_takeover));
        assert_eq!(
            m.dialogue_only_detection,
            supported(m.support.dialogue_only_detection)
        );
    };
    for adapter in [
        LocalAgentAdapter::CodexCli,
        LocalAgentAdapter::ClaudeCli,
        LocalAgentAdapter::AgyCli,
        LocalAgentAdapter::CustomCli,
        LocalAgentAdapter::A2aHttp,
    ] {
        check_consistency(&capability_matrix_for_adapter(adapter));
    }
    for kind in [
        HarnessKind::Codex,
        HarnessKind::ClaudeCode,
        HarnessKind::Antigravity,
        HarnessKind::Pi,
        HarnessKind::Omp,
    ] {
        check_consistency(&capability_matrix_for_harness(kind));
    }
    let pi_matrix = capability_matrix_for_harness(HarnessKind::Pi);
    assert!(!pi_matrix.all_supported());
    assert!(pi_matrix.missing_capabilities().contains(&"task_submit"));
    assert_eq!(
        pi_matrix.support.task_submit,
        CapabilitySupport::Unsupported
    );
    assert!(bridge_method_allowed("message/send"));
    assert!(bridge_method_allowed("message/stream"));
    assert!(bridge_method_allowed("tasks/get"));
    assert!(bridge_method_allowed("tasks/cancel"));
    assert!(bridge_method_allowed("tasks/resubscribe"));
    assert!(!bridge_method_allowed("admin/delete"));
    assert!(!bridge_method_allowed("message/sendX"));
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

    // F9: A2aHttp proxy method whitelist rejects unknown methods before any upstream call.
    let bridge_unknown_method = hub
        .on_agent_rpc_v2(local_rpc(
            "bridge-a",
            "req-unknown-method",
            "trace-unknown-method",
            serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": "unknown-1",
                "method": "admin/delete",
                "params": {}
            }))
            .unwrap(),
            None,
        ))
        .await;
    assert!(!bridge_unknown_method.ok);
    assert_eq!(
        bridge_unknown_method.error_code,
        Some(UNSUPPORTED_CAPABILITY_CODE)
    );
    assert!(bridge_unknown_method
        .error
        .as_deref()
        .unwrap_or("")
        .contains("unsupported capability 'method'"));
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        3,
        "non-whitelisted proxy method must not call upstream"
    );

    let audit = read_recent_audit_entries(&audit_path, 200);
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_unsupported_capability" && !e.allowed));

    mock_handle.abort();
}

#[tokio::test]
async fn hub03_dispatch_fingerprint_conflict_concurrency_and_cancel_cleanup() {
    let env = TestEnv::new("hub03-f3");
    let build_req =
        |agent_id: &str, request_id: &str, task_id: &str, text: &str| -> DispatchRequest {
            DispatchRequest {
                request_id: request_id.to_string(),
                task_id: Some(task_id.to_string()),
                caller_peer: "local".to_string(),
                broadcast: false,
                method: "message/send".to_string(),
                rpc_body: message_body(None, text, None),
                targets: vec![DispatchTarget::local(
                    format!("inst-{agent_id}"),
                    agent_id.to_string(),
                )],
                approval_tickets: BTreeMap::new(),
            }
        };

    // Fast bridge for concurrent identical-key and conflicting-content probes.
    let request_count = Arc::new(AtomicUsize::new(0));
    let (bridge_url, mock_handle) = spawn_mock_bridge(Arc::clone(&request_count)).await;
    let bridge_cfg = LocalAgentConfig {
        id: "bridge-f3".to_string(),
        name: "Bridge F3".to_string(),
        description: "Loopback mock HTTP A2A upstream".to_string(),
        adapter: LocalAgentAdapter::A2aHttp,
        enabled: true,
        expose_to_peers: true,
        endpoint_url: bridge_url,
        skills: vec!["echo".to_string()],
        auto_approve: false,
        ..Default::default()
    };
    let (hub, _audit_path, _) = make_hub(&env, None, vec![bridge_cfg]);

    // F3 concurrency: two identical requests with the same key overlap; exactly one executes and
    // the other receives a Duplicate receipt with zero additional upstream calls.
    let mut identical = build_req("bridge-f3", "conc-same-1", "task-conc-same-1", "hello");
    let ticket = mint_dispatch_ticket(&hub, &identical, "inst-bridge-f3").await;
    identical
        .approval_tickets
        .insert("inst-bridge-f3".to_string(), ticket);
    let (first, second) = tokio::join!(
        hub.dispatch_targets(identical.clone()),
        hub.dispatch_targets(identical.clone())
    );
    let delivered = [&first, &second]
        .iter()
        .filter(|r| !r.duplicate && !r.conflict && r.executed_count == 1)
        .count();
    let duplicates = [&first, &second]
        .iter()
        .filter(|r| r.duplicate && !r.conflict && r.executed_count == 0)
        .count();
    assert_eq!(
        delivered, 1,
        "exactly one concurrent request must execute: first={first:?} second={second:?}"
    );
    assert_eq!(
        duplicates, 1,
        "the other concurrent request must be Duplicate"
    );
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        1,
        "duplicate in-flight request must not call upstream"
    );

    // F3 conflict: same key with different content while the first is in flight must return an
    // explicit Conflict, execute nothing, and not return the other request's receipt.
    let mut first_req = build_req(
        "bridge-f3",
        "conc-conflict-1",
        "task-conc-conflict-1",
        "one",
    );
    let ticket = mint_dispatch_ticket(&hub, &first_req, "inst-bridge-f3").await;
    first_req
        .approval_tickets
        .insert("inst-bridge-f3".to_string(), ticket);
    let mut conflicting = first_req.clone();
    conflicting.rpc_body = message_body(None, "two", None);
    let (executed, rejected) = tokio::join!(
        hub.dispatch_targets(first_req.clone()),
        hub.dispatch_targets(conflicting.clone())
    );
    assert!(
        !executed.duplicate && !executed.conflict && executed.executed_count == 1,
        "first request should execute: {executed:?}"
    );
    assert!(
        rejected.conflict && !rejected.duplicate && rejected.executed_count == 0,
        "in-flight conflicting request must be Conflict with zero execution: {rejected:?}"
    );
    assert!(rejected
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Conflict && !r.executed && r.task_id.is_none()));
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        2,
        "conflict must not call upstream"
    );

    // Same-key/different-content against a cached receipt: explicit conflict, no stale receipt,
    // and no execution.
    let cached_conflict = hub.dispatch_targets(conflicting).await;
    assert!(cached_conflict.conflict && !cached_conflict.duplicate);
    assert_eq!(cached_conflict.executed_count, 0);
    assert!(cached_conflict
        .results
        .iter()
        .all(|r| r.status == RecipientStatus::Conflict && r.task_id.is_none()));
    assert_eq!(request_count.load(Ordering::SeqCst), 2);

    // F3 cancellation cleanup: aborting a dispatch future while the upstream request is in flight
    // must clear the in-flight registration so the same key is not permanently stuck as Duplicate.
    let (slow_url, slow_count, first_seen, release, slow_handle) = spawn_slow_mock_bridge().await;
    let slow_cfg = LocalAgentConfig {
        id: "bridge-slow".to_string(),
        name: "Bridge Slow".to_string(),
        description: "Loopback slow mock HTTP A2A upstream".to_string(),
        adapter: LocalAgentAdapter::A2aHttp,
        enabled: true,
        expose_to_peers: true,
        endpoint_url: slow_url,
        skills: vec!["echo".to_string()],
        auto_approve: false,
        ..Default::default()
    };
    let (slow_hub, _slow_audit, _) = make_hub(&env, None, vec![slow_cfg]);
    let mut cancel_req = build_req("bridge-slow", "cancel-1", "task-cancel-1", "slow");
    let ticket = mint_dispatch_ticket(&slow_hub, &cancel_req, "inst-bridge-slow").await;
    cancel_req
        .approval_tickets
        .insert("inst-bridge-slow".to_string(), ticket);
    let slow_hub_task = Arc::clone(&slow_hub);
    let cancel_req_task = cancel_req.clone();
    let cancel_task =
        tokio::spawn(async move { slow_hub_task.dispatch_targets(cancel_req_task).await });
    tokio::time::timeout(Duration::from_secs(5), first_seen.notified())
        .await
        .expect("slow mock bridge did not receive first request");
    cancel_task.abort();
    let _ = cancel_task.await;

    let replay_after_cancel = slow_hub.dispatch_targets(cancel_req).await;
    assert!(
        !replay_after_cancel.duplicate,
        "cancelled in-flight key must not remain registered: {replay_after_cancel:?}"
    );
    assert!(!replay_after_cancel.conflict);
    assert_eq!(replay_after_cancel.executed_count, 0);
    assert_eq!(replay_after_cancel.results.len(), 1);
    assert!(
        matches!(
            replay_after_cancel.results[0].status,
            RecipientStatus::Denied | RecipientStatus::Failed
        ),
        "consumed approval ticket should reject the replay, not Duplicate/Delivered: {replay_after_cancel:?}"
    );
    assert!(!replay_after_cancel.results[0].executed);
    assert!(
        replay_after_cancel.results[0]
            .detail
            .to_ascii_lowercase()
            .contains("ticket"),
        "rejection should explain the ticket state: {replay_after_cancel:?}"
    );
    assert_eq!(slow_count.load(Ordering::SeqCst), 1);

    // A fresh request key with a fresh approval still executes after the cancellation.
    let mut retry_req = build_req("bridge-slow", "cancel-2", "task-cancel-2", "slow");
    let retry_ticket = mint_dispatch_ticket(&slow_hub, &retry_req, "inst-bridge-slow").await;
    retry_req
        .approval_tickets
        .insert("inst-bridge-slow".to_string(), retry_ticket);
    let retry = slow_hub.dispatch_targets(retry_req).await;
    assert!(!retry.duplicate && !retry.conflict && retry.executed_count == 1);
    assert_eq!(slow_count.load(Ordering::SeqCst), 2);

    release.notify_one();
    tokio::time::sleep(Duration::from_millis(20)).await;
    slow_handle.abort();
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

#[tokio::test]
async fn hub04_dispatch_receipt_cache_evicts_oldest_entry() {
    let env = TestEnv::new("hub04-evict");
    let (hub, _audit_path, _) = make_hub(&env, None, vec![]);
    let evict_req = |i: usize| DispatchRequest {
        request_id: format!("evict-{i}"),
        task_id: None,
        caller_peer: "local".to_string(),
        broadcast: true,
        method: "message/send".to_string(),
        rpc_body: message_body(None, "cache", None),
        targets: vec![],
        approval_tickets: BTreeMap::new(),
    };

    for i in 0..MAX_DISPATCH_RECEIPTS {
        let receipt = hub.dispatch_targets(evict_req(i)).await;
        assert!(!receipt.duplicate, "fresh key {i} must not be duplicate");
        assert!(!receipt.conflict);
    }
    // The oldest key is still cached before overflow.
    let still_cached = hub.dispatch_targets(evict_req(0)).await;
    assert!(
        still_cached.duplicate,
        "oldest key should be cached before eviction"
    );
    assert_eq!(still_cached.executed_count, 0);

    // Inserting one more entry evicts the oldest key (evict-0).
    let extra = hub.dispatch_targets(evict_req(MAX_DISPATCH_RECEIPTS)).await;
    assert!(!extra.duplicate && !extra.conflict);

    // Replaying the evicted key is a cache miss and executes as a new dispatch.
    let evicted_replay = hub.dispatch_targets(evict_req(0)).await;
    assert!(
        !evicted_replay.duplicate,
        "evicted oldest key must be treated as a new dispatch"
    );
    assert!(!evicted_replay.conflict);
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
async fn hub05_default_remote_is_read_only_and_local_legacy() {
    let env = TestEnv::new("hub05-default");
    let scripts = env.dir("scripts");
    let (alpha_cfg, alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (hub, audit_path, _) = make_hub(&env, None, vec![alpha_cfg]);
    hub.set_agent_selection(&["alpha"]).unwrap();

    // Default permissions: local retains legacy approve + all selected agents; any unrecognized
    // remote peer defaults to read_only + all selected agents (fail-closed).
    match hub.caller_access("local") {
        CallerAccess::Granted(g) => {
            assert_eq!(g.tier, AccessTier::Approve);
            assert!(g.allows_agent("alpha"));
        }
        other => panic!("local caller should default to Approve, got {other:?}"),
    }
    match hub.caller_access("peer-unauth") {
        CallerAccess::Granted(g) => {
            assert_eq!(g.tier, AccessTier::ReadOnly);
            assert!(g.allows_agent("alpha"));
        }
        other => panic!("remote caller should default to ReadOnly, got {other:?}"),
    }
    let all = AccessGrant::new(AccessTier::Approve, ALL_AGENTS);
    assert!(all.allows_agent("alpha"));
    assert!(all.allows_agent("any-agent"));

    // Remote peer with no explicit grant cannot dispatch/execute.
    let denied = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-unauth",
            "alpha",
            "req-unauth-1",
            "trace-unauth-1",
            message_body(Some("task-unauth"), "ping", None),
            None,
        ))
        .await;
    assert!(!denied.ok);
    assert_eq!(
        denied.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    let denied_text = denied.error.as_deref().unwrap_or("");
    assert!(
        denied_text.contains("access denied") && denied_text.contains("read_only"),
        "unexpected default remote denial: {denied:?}"
    );
    assert_eq!(
        exec_count(&alpha_log),
        0,
        "default remote denial must not execute"
    );

    // Remote default read_only cannot submit an approval decision for a local challenge.
    let local_challenge = hub
        .on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-local-challenge",
            "trace-local-challenge",
            message_body(Some("task-local-ch"), "ping", None),
            None,
        ))
        .await;
    assert_eq!(
        local_challenge.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let ch = local_challenge.challenge.expect("challenge");
    let remote_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-unauth".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: None,
        },
        "peer-unauth",
    );
    assert_eq!(remote_decision.state, ApprovalState::Denied);
    assert_eq!(
        remote_decision.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(remote_decision
        .message
        .as_deref()
        .unwrap_or("")
        .contains("does not satisfy required tier 'approve'"));

    // Remote default read_only dispatch receipt is Denied with zero execution.
    let dispatch_denied = hub
        .dispatch_targets(DispatchRequest {
            request_id: "unauth-dispatch".to_string(),
            task_id: None,
            caller_peer: "peer-unauth".to_string(),
            broadcast: true,
            method: "message/send".to_string(),
            rpc_body: message_body(None, "ping", None),
            targets: vec![DispatchTarget::local("inst-alpha", "alpha")],
            approval_tickets: BTreeMap::new(),
        })
        .await;
    assert_eq!(dispatch_denied.executed_count, 0);
    assert_eq!(dispatch_denied.results.len(), 1);
    assert_eq!(dispatch_denied.results[0].status, RecipientStatus::Denied);
    assert!(
        dispatch_denied.results[0].detail.contains("read_only"),
        "dispatch denial should mention default read_only: {:?}",
        dispatch_denied.results[0]
    );
    assert_eq!(exec_count(&alpha_log), 0);

    let audit = read_recent_audit_entries(&audit_path, 300);
    assert!(audit.iter().any(|e| e.action == "agent_hub_access_denied"
        && !e.allowed
        && e.peer_id == "peer-unauth"));
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_approval_decision_denied"
            && !e.allowed
            && e.peer_id == "peer-unauth"));

    // Local caller keeps legacy approve-all behavior on a fresh hub/process instance.
    let env2 = TestEnv::new("hub05-default-restart");
    let scripts2 = env2.dir("scripts");
    let (alpha_cfg2, alpha_log2) = write_fake_exec_cli(&scripts2, "alpha");
    let (hub2, _audit2, _) = make_hub(&env2, None, vec![alpha_cfg2]);
    hub2.set_agent_selection(&["alpha"]).unwrap();
    let local_ok = call_local_with_approval(&hub2, |ticket| {
        local_rpc(
            "alpha",
            "req-local-ok",
            "trace-local-ok",
            message_body(Some("task-local-ok"), "ping", None),
            ticket,
        )
    })
    .await;
    assert!(
        local_ok.ok,
        "local legacy approve flow should work: {local_ok:?}"
    );
    assert_eq!(exec_count(&alpha_log2), 1);
    let remote_after_restart = hub2
        .on_agent_rpc_v2(peer_rpc(
            "peer-unauth",
            "alpha",
            "req-unauth-2",
            "trace-unauth-2",
            message_body(Some("task-unauth-2"), "ping", None),
            None,
        ))
        .await;
    assert_eq!(
        remote_after_restart.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert_eq!(exec_count(&alpha_log2), 1);
}

#[tokio::test]
async fn hub05_approval_decision_and_status_enforce_scope_and_selection() {
    let env = TestEnv::new("hub05-scope");
    let scripts = env.dir("scripts");
    let (alpha_cfg, _alpha_log) = write_fake_exec_cli(&scripts, "alpha");
    let (beta_cfg, _beta_log) = write_fake_exec_cli(&scripts, "beta");
    let (hub, audit_path, _) = make_hub(&env, None, vec![alpha_cfg, beta_cfg]);
    hub.set_agent_selection(&["alpha", "beta"]).unwrap();
    hub.grant_access("peer-scope", AccessTier::Approve, &["alpha", "beta"]);

    let challenge_resp = hub
        .on_agent_rpc_v2(peer_rpc(
            "peer-scope",
            "beta",
            "req-scope-ch",
            "trace-scope-ch",
            message_body(Some("task-scope-ch"), "ping", None),
            None,
        ))
        .await;
    assert_eq!(
        challenge_resp.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let ch = challenge_resp.challenge.expect("challenge");
    assert_eq!(hub.approval_gate().pending_count(), 1);

    // Narrow the caller's allowlist: both decision and status must be denied before the gate.
    hub.grant_access("peer-scope", AccessTier::Approve, &["alpha"]);
    let out_of_scope_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-scope".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: None,
        },
        "peer-scope",
    );
    assert_eq!(out_of_scope_decision.state, ApprovalState::Denied);
    assert_eq!(
        out_of_scope_decision.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(out_of_scope_decision
        .message
        .as_deref()
        .unwrap_or("")
        .contains("outside the caller authorized scope"));
    let out_of_scope_status = hub.on_approval_status_for_peer(
        ApprovalStatusQuery {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
        },
        "peer-scope",
    );
    assert_eq!(out_of_scope_status.state, ApprovalState::Denied);
    assert_eq!(
        out_of_scope_status.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(out_of_scope_status
        .message
        .as_deref()
        .unwrap_or("")
        .contains("outside the caller authorized scope"));
    assert_eq!(hub.approval_gate().pending_count(), 1);

    // Restore allowlist but deselect beta: decision/status must be denied as not selected.
    hub.grant_access("peer-scope", AccessTier::Approve, &["alpha", "beta"]);
    assert!(hub.deselect_agent("beta"));
    let deselected_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-scope".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: None,
        },
        "peer-scope",
    );
    assert_eq!(deselected_decision.state, ApprovalState::Denied);
    assert_eq!(
        deselected_decision.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(deselected_decision
        .message
        .as_deref()
        .unwrap_or("")
        .contains("not selected"));
    let deselected_status = hub.on_approval_status_for_peer(
        ApprovalStatusQuery {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
        },
        "peer-scope",
    );
    assert_eq!(deselected_status.state, ApprovalState::Denied);
    assert!(deselected_status
        .message
        .as_deref()
        .unwrap_or("")
        .contains("not selected"));
    assert_eq!(hub.approval_gate().pending_count(), 1);

    // Restore selection: status becomes visible and the owner's decision reaches the gate.
    assert!(hub.select_agent("beta"));
    let restored_status = hub.on_approval_status_for_peer(
        ApprovalStatusQuery {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
        },
        "peer-scope",
    );
    assert_eq!(restored_status.state, ApprovalState::Pending);
    assert!(restored_status.ticket.is_none());
    let allowed_decision = hub.on_approval_decision_for_peer(
        ApprovalDecisionPayload {
            challenge_id: ch.challenge_id.clone(),
            request_id: ch.request_id.clone(),
            mode: ApprovalMode::Deny,
            channel: ConfirmationChannel::VoiceHintOnly,
            approver_id: "peer-scope".to_string(),
            decided_at_unix_ms: now_unix_secs() * 1000,
            reason: Some("owner deny after restoring scope/selection".to_string()),
        },
        "peer-scope",
    );
    assert_eq!(allowed_decision.state, ApprovalState::Denied);
    assert!(allowed_decision.ticket.is_none());
    let allowed_text = allowed_decision.message.as_deref().unwrap_or("");
    assert!(
        !allowed_text.contains("outside the caller authorized scope")
            && !allowed_text.contains("not selected")
            && !allowed_text.contains("does not satisfy required tier"),
        "owner decision should pass scope/selection/tier checks: {allowed_decision:?}"
    );

    let audit = read_recent_audit_entries(&audit_path, 300);
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_approval_decision_denied" && !e.allowed));
    assert!(audit
        .iter()
        .any(|e| e.action == "agent_hub_approval_status_denied" && !e.allowed));
}

#[tokio::test]
async fn hub05_task_claim_atomic_concurrency_and_owner_spoof() {
    let env = TestEnv::new("hub05-task");
    let scripts = env.dir("scripts");
    let (alpha_cfg, alpha_log) = write_fake_slow_exec_cli(&scripts, "alpha");
    let (hub, audit_path, _) = make_hub(&env, None, vec![alpha_cfg]);
    hub.set_agent_selection(&["alpha"]).unwrap();
    hub.grant_access("peer-spoof", AccessTier::Approve, &["alpha"]);

    // Two separately approved requests target the same taskId concurrently: exactly one claims
    // and executes the task; the other is rejected as already in progress with zero execution.
    let task_id = "task-conc-claim";
    let body1 = message_body(Some(task_id), "one", None);
    let body2 = message_body(Some(task_id), "two", None);
    let first_challenge = hub
        .on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-conc-1",
            "trace-conc-1",
            body1.clone(),
            None,
        ))
        .await;
    assert_eq!(
        first_challenge.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let ticket1 = approve_locally(&hub, first_challenge.challenge.as_ref().unwrap());
    let second_challenge = hub
        .on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-conc-2",
            "trace-conc-2",
            body2.clone(),
            None,
        ))
        .await;
    assert_eq!(
        second_challenge.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let ticket2 = approve_locally(&hub, second_challenge.challenge.as_ref().unwrap());
    let (resp1, resp2) = tokio::join!(
        hub.on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-conc-1",
            "trace-conc-1",
            body1,
            Some(ticket1),
        )),
        hub.on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-conc-2",
            "trace-conc-2",
            body2,
            Some(ticket2),
        ))
    );
    let ok_count = [&resp1, &resp2].iter().filter(|r| r.ok).count();
    assert_eq!(ok_count, 1, "exactly one concurrent claim may execute");
    let denied = if resp1.ok { &resp2 } else { &resp1 };
    assert_eq!(
        denied.error_code,
        Some(HitlErrorCode::ApprovalDenied.code())
    );
    assert!(
        denied
            .error
            .as_deref()
            .unwrap_or("")
            .contains("already in progress"),
        "second concurrent claim should be rejected atomically: {denied:?}"
    );
    assert_eq!(exec_count(&alpha_log), 1);

    // Equivalent duplicate submission: a second request with the same taskId and identical
    // request content/params converges on the existing task (idempotent snapshot, no second
    // execution), even when both requests are approved separately and run concurrently.
    let equiv_task = "task-equiv-claim";
    let equiv_body = message_body(Some(equiv_task), "same", None);
    let equiv_first = hub
        .on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-equiv-1",
            "trace-equiv-1",
            equiv_body.clone(),
            None,
        ))
        .await;
    assert_eq!(
        equiv_first.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let equiv_ticket1 = approve_locally(&hub, equiv_first.challenge.as_ref().unwrap());
    let equiv_second = hub
        .on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-equiv-2",
            "trace-equiv-2",
            equiv_body.clone(),
            None,
        ))
        .await;
    assert_eq!(
        equiv_second.error_code,
        Some(HitlErrorCode::ApprovalRequired.code())
    );
    let equiv_ticket2 = approve_locally(&hub, equiv_second.challenge.as_ref().unwrap());
    let before_equiv = exec_count(&alpha_log);
    let (equiv_resp1, equiv_resp2) = tokio::join!(
        hub.on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-equiv-1",
            "trace-equiv-1",
            equiv_body.clone(),
            Some(equiv_ticket1),
        )),
        hub.on_agent_rpc_v2(local_rpc(
            "alpha",
            "req-equiv-2",
            "trace-equiv-2",
            equiv_body,
            Some(equiv_ticket2),
        ))
    );
    assert!(
        equiv_resp1.ok,
        "first equivalent request failed: {equiv_resp1:?}"
    );
    assert!(
        equiv_resp2.ok,
        "duplicate equivalent request must be idempotent: {equiv_resp2:?}"
    );
    for resp in [&equiv_resp1, &equiv_resp2] {
        let val: Value = serde_json::from_str(&resp.jsonrpc_body).unwrap();
        assert_eq!(val["result"]["id"].as_str(), Some(equiv_task));
    }
    assert_eq!(
        exec_count(&alpha_log),
        before_equiv + 1,
        "equivalent duplicate must not execute the agent twice"
    );
    let equiv_audit = read_recent_audit_entries(&audit_path, 400);
    assert!(
        equiv_audit.iter().any(|e| {
            e.action == "agent_hub_task_deduplicated" && e.allowed && e.detail.contains(equiv_task)
        }),
        "equivalent duplicate must be audited: {equiv_audit:?}"
    );

    // Remote owner spoofing: ownerPeerId="local" or another peer must be rejected without
    // creating/executing a task, while the caller's own peer id is accepted.
    let baseline_exec = exec_count(&alpha_log);
    for (idx, spoof_owner) in ["local", "other-peer"].iter().enumerate() {
        let task_id = format!("task-spoof-{idx}");
        let spoof = call_peer_with_approval(
            &hub,
            "peer-spoof",
            "alpha",
            &format!("req-spoof-{idx}"),
            &format!("trace-spoof-{idx}"),
            message_body(
                Some(&task_id),
                "ping",
                Some(json!({ "ownerPeerId": spoof_owner })),
            ),
        )
        .await;
        assert!(!spoof.ok, "spoofed owner must be rejected: {spoof:?}");
        assert_eq!(spoof.error_code, Some(HitlErrorCode::ApprovalDenied.code()));
        assert!(
            spoof.error.as_deref().unwrap_or("").contains("ownerPeerId"),
            "owner spoof denial should name ownerPeerId: {spoof:?}"
        );
        assert!(
            hub.get_task(&task_id).is_none(),
            "spoofed task must not be persisted"
        );
    }
    assert_eq!(
        exec_count(&alpha_log),
        baseline_exec,
        "owner spoof attempts must not execute"
    );
    let spoof_audit = read_recent_audit_entries(&audit_path, 400);
    assert!(
        spoof_audit.iter().any(|e| {
            e.action == "agent_hub_task_denied"
                && !e.allowed
                && e.peer_id == "peer-spoof"
                && e.detail.contains("method=message/send")
                && e.detail.contains("ownerPeerId")
        }),
        "owner spoof denial must be audited: {spoof_audit:?}"
    );

    let valid_task = "task-spoof-valid";
    let valid = call_peer_with_approval(
        &hub,
        "peer-spoof",
        "alpha",
        "req-spoof-valid",
        "trace-spoof-valid",
        message_body(
            Some(valid_task),
            "ping",
            Some(json!({ "ownerPeerId": "peer-spoof" })),
        ),
    )
    .await;
    assert!(
        valid.ok,
        "caller's own ownerPeerId should be accepted: {valid:?}"
    );
    assert_eq!(exec_count(&alpha_log), baseline_exec + 1);
    assert!(hub.get_task(valid_task).is_some());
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

    let mut acl = PeerAcl::default();
    acl.insert(
        &peer_id.to_ascii_lowercase(),
        PeerPermissions {
            agent_hub: true,
            ..Default::default()
        },
        None,
    );
    let ctx = TunnelHostContext::new(
        "HubTunnelHost",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_audit_logger(AuditLogger::new(audit_path.clone()))
    .with_peer_acl(Arc::new(RwLock::new(acl)))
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
