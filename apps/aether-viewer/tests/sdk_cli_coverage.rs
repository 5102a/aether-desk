//! SDK-03 CLI background transfer coverage over an isolated loopback QUIC host.
//!
//! Spawns the real `aether-viewer` binary so process exit, separate CLI queries, idempotent
//! re-submission, persisted journal after stop, and single daemon process count are all proven
//! through the public CLI surface. Uses only loopback transport and a unique temp directory.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::mux::{mux_lock_path, mux_tasks_path};
use aether_core::peer_acl::PeerAcl;
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::session::TransportConfig;
use aether_core::tunnel::{serve_tunnel_connection, TunnelHostContext};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn run_cli(exe: &Path, sub: &str, sub_args: &[String], common: &[String]) -> Output {
    run_cli_env(exe, sub, sub_args, common, &[])
}

fn run_cli_env(
    exe: &Path,
    sub: &str,
    sub_args: &[String],
    common: &[String],
    envs: &[(&str, &str)],
) -> Output {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut args = vec![sub.to_string()];
    args.extend(sub_args.iter().cloned());
    args.extend(common.iter().cloned());
    // Capture through files rather than pipes: a detached helper spawned by the CLI must not
    // keep the test's stdout/stderr pipe handles open until the helper exits.
    let id = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let base = std::env::temp_dir().join(format!("aether-sdkcli-io-{}-{id}", std::process::id()));
    let out_path = base.with_extension("out");
    let err_path = base.with_extension("err");
    let out_file = File::create(&out_path).expect("create cli stdout capture");
    let err_file = File::create(&err_path).expect("create cli stderr capture");
    let mut cmd = Command::new(exe);
    cmd.args(&args)
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file));
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn {} {:?}: {e}", exe.display(), args));
    let stdout = std::fs::read(&out_path).unwrap_or_default();
    let stderr = std::fs::read(&err_path).unwrap_or_default();
    let _ = std::fs::remove_file(&out_path);
    let _ = std::fs::remove_file(&err_path);
    Output {
        status,
        stdout,
        stderr,
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let request_line = head.lines().next().unwrap_or("").to_string();
    let mut content_length = 0usize;
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let body_start = header_end + 4;
    while buf.len() < body_start + content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_end = buf.len().min(body_start + content_length);
    let body = String::from_utf8_lossy(&buf[body_start..body_end]).to_string();
    Some((request_line, body))
}

async fn serve_fake_gateway(listener: TcpListener, captured: Arc<std::sync::Mutex<Vec<Value>>>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let captured = captured.clone();
        tokio::spawn(async move {
            let Some((request_line, body)) = read_http_request(&mut stream).await else {
                return;
            };
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            let (status, content_type, response_body) = if method == "GET" && path == "/health" {
                ("200 OK", "text/plain", "ok".to_string())
            } else if method == "POST" && path.ends_with("/rpc") {
                let parsed = serde_json::from_str::<Value>(&body).ok();
                if let Some(value) = &parsed {
                    captured.lock().unwrap().push(value.clone());
                }
                let task_id = parsed
                    .as_ref()
                    .and_then(|value| value["params"]["taskId"].as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| "task-new".to_string());
                let response = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": "cli-1",
                    "result": {
                        "id": task_id,
                        "contextId": "ctx-1",
                        "status": {
                            "state": "completed",
                            "message": {
                                "role": "agent",
                                "parts": [{ "kind": "text", "text": "ok" }]
                            }
                        }
                    }
                });
                ("200 OK", "application/json", response.to_string())
            } else {
                ("404 Not Found", "text/plain", "not found".to_string())
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}

fn parse_json(out: &Output, label: &str) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{label}: invalid JSON output ({e}); stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn count_mux_daemons(socket_path: &Path) -> usize {
    let basename = socket_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    assert!(!basename.is_empty(), "socket basename");
    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "@(Get-CimInstance Win32_Process | Where-Object {{ $_.Name -like 'aether-viewer*' -and $_.CommandLine -like '*mux-daemon*' -and $_.CommandLine -like '*{basename}*' }}).Count"
        );
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .expect("spawn powershell process inventory");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        text.parse::<usize>().unwrap_or(0)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let script = format!(
            "ps -eo args | grep -F 'mux-daemon' | grep -F '{basename}' | grep -v grep | wc -l"
        );
        let out = Command::new("sh")
            .args(["-c", &script])
            .output()
            .expect("spawn ps process inventory");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<usize>()
            .unwrap_or(0)
    }
}

fn wait_for_state(
    exe: &Path,
    common: &[String],
    task_id: &str,
    want: &str,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let out = run_cli(
            exe,
            "mux-task",
            &[task_id.to_string(), "--json".to_string()],
            common,
        );
        assert!(
            out.status.success(),
            "mux-task failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let val = parse_json(&out, "mux-task");
        let last_state = val["task"]["state"].as_str().unwrap_or("").to_string();
        if last_state == want {
            return val;
        }
        if matches!(last_state.as_str(), "failed" | "canceled" | "interrupted") {
            panic!("task reached terminal failure state {last_state}: {val}");
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for task state {want}, last={last_state}: {val}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct MuxStopGuard {
    exe: PathBuf,
    common: Vec<String>,
}

impl Drop for MuxStopGuard {
    fn drop(&mut self) {
        let _ = run_cli(&self.exe, "mux-stop", &[], &self.common);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sdk03_background_push_exits_cross_entry_query_dedupes_and_survives_stop() {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aether-viewer"));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = std::env::temp_dir().join(format!("aether-sdkcli-it-{}-{nonce}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let key_file = tmp.join("client.key");
    let id_out = Command::new(&exe)
        .arg("--key-file")
        .arg(&key_file)
        .arg("--print-id")
        .output()
        .expect("print-id");
    assert!(
        id_out.status.success(),
        "print-id failed: {}",
        String::from_utf8_lossy(&id_out.stderr)
    );
    let client_id = String::from_utf8_lossy(&id_out.stdout).trim().to_string();
    assert!(!client_id.is_empty(), "client endpoint id");

    // Bind an isolated loopback host that accepts the CLI client identity.
    let mut host_cfg = TransportConfig::loopback();
    host_cfg.allowed_peer_ids = vec![client_id.clone()];
    let host_ep = AetherEndpoint::bind(host_cfg, None)
        .await
        .expect("bind loopback host");
    let host_id = host_ep.endpoint_id().to_string();
    let host_sock = host_ep
        .endpoint_addr()
        .ip_addrs()
        .next()
        .expect("host loopback socket addr")
        .to_string();

    let mut peer_acl = PeerAcl::default();
    peer_acl.insert(
        &client_id.to_ascii_lowercase(),
        PeerPermissions::default(),
        None,
    );
    let host_ctx = TunnelHostContext::new(
        "SDK03-Loopback-Host",
        Arc::new(RwLock::new(TunnelCapabilities::default())),
        None,
    )
    .with_peer_acl(Arc::new(RwLock::new(peer_acl)));
    let host_ep_accept = host_ep.clone();
    let host_task = tokio::spawn(async move {
        while let Ok(conn) = host_ep_accept.accept_authorized().await {
            let ctx = host_ctx.clone();
            tokio::spawn(async move {
                serve_tunnel_connection(conn, ctx).await;
            });
        }
    });

    let src = tmp.join("upload.bin");
    let remote_dir = tmp.join("host-received");
    std::fs::create_dir_all(&remote_dir).unwrap();
    let remote = remote_dir.join("upload.bin");
    let bytes: Vec<u8> = (0..(3 * 1024 * 1024))
        .map(|i| ((i * 29) % 251) as u8)
        .collect();
    std::fs::write(&src, &bytes).unwrap();

    let common = vec![
        "--target".to_string(),
        host_id.clone(),
        "--key-file".to_string(),
        key_file.to_string_lossy().to_string(),
        "--direct-addr".to_string(),
        host_sock.clone(),
        "--loopback".to_string(),
        "--no-auto-config".to_string(),
        "--timeout".to_string(),
        "15".to_string(),
    ];
    let mut guard = MuxStopGuard {
        exe: exe.clone(),
        common: common.clone(),
    };

    // 1. CLI starts a background transfer and returns immediately after acceptance.
    let started = Instant::now();
    let push_out = run_cli(
        &exe,
        "push",
        &[
            "--background".to_string(),
            "--request-key".to_string(),
            "sdk03-proof".to_string(),
            "--json".to_string(),
            src.to_string_lossy().to_string(),
            remote.to_string_lossy().to_string(),
        ],
        &common,
    );
    let start_elapsed = started.elapsed();
    assert!(
        push_out.status.success(),
        "background push failed: stdout={} stderr={}",
        String::from_utf8_lossy(&push_out.stdout),
        String::from_utf8_lossy(&push_out.stderr)
    );
    let accepted = parse_json(&push_out, "background push");
    let service_id = accepted["service_id"]
        .as_str()
        .expect("service_id")
        .to_string();
    let task_id = accepted["task"]["task_id"]
        .as_str()
        .expect("task_id")
        .to_string();
    assert_eq!(accepted["task"]["kind"].as_str(), Some("push"));
    assert_eq!(accepted["task"]["attempts"].as_u64(), Some(1));
    assert!(accepted["task"]["service_pid"].as_u64().unwrap_or(0) > 0);
    assert!(
        start_elapsed < Duration::from_secs(15),
        "background push should return quickly, took {start_elapsed:?}"
    );

    // 2. A second CLI process queries the same service/task; wait for completion and verify
    //    the target file bytes and digest.
    let tasks_out = run_cli(&exe, "mux-tasks", &["--json".to_string()], &common);
    assert!(
        tasks_out.status.success(),
        "mux-tasks failed: {}",
        String::from_utf8_lossy(&tasks_out.stderr)
    );
    let tasks_val = parse_json(&tasks_out, "mux-tasks");
    assert_eq!(tasks_val["service_running"].as_bool(), Some(true));
    assert_eq!(tasks_val["service_id"].as_str(), Some(service_id.as_str()));
    assert_eq!(tasks_val["tasks"].as_array().map(Vec::len), Some(1));
    let socket_path = PathBuf::from(tasks_val["socket"].as_str().expect("socket path"));

    let completed = wait_for_state(
        &exe,
        &common,
        &task_id,
        "completed",
        Duration::from_secs(20),
    );
    assert_eq!(completed["service_running"].as_bool(), Some(true));
    assert_eq!(
        completed["task"]["task_id"].as_str(),
        Some(task_id.as_str())
    );
    assert_eq!(completed["task"]["attempts"].as_u64(), Some(1));
    assert_eq!(
        completed["task"]["service_id"].as_str(),
        Some(service_id.as_str())
    );
    let digest = completed["task"]["digest_hex"]
        .as_str()
        .expect("digest_hex");
    assert_eq!(digest.len(), 64, "blake3 hex digest expected: {digest}");
    assert_eq!(std::fs::read(&remote).expect("host target file"), bytes);
    assert_eq!(
        count_mux_daemons(&socket_path),
        1,
        "one mux daemon expected"
    );

    // 3. Re-submitting the same request key is idempotent: same service/task, attempts stay 1,
    //    no second daemon or duplicate transfer is created.
    let dup_out = run_cli(
        &exe,
        "push",
        &[
            "--background".to_string(),
            "--request-key".to_string(),
            "sdk03-proof".to_string(),
            "--json".to_string(),
            src.to_string_lossy().to_string(),
            remote.to_string_lossy().to_string(),
        ],
        &common,
    );
    assert!(
        dup_out.status.success(),
        "duplicate background push failed: {}",
        String::from_utf8_lossy(&dup_out.stderr)
    );
    let dup_val = parse_json(&dup_out, "duplicate push");
    assert_eq!(dup_val["service_id"].as_str(), Some(service_id.as_str()));
    assert_eq!(dup_val["task"]["task_id"].as_str(), Some(task_id.as_str()));
    assert_eq!(dup_val["task"]["attempts"].as_u64(), Some(1));
    assert_eq!(count_mux_daemons(&socket_path), 1, "still one mux daemon");

    // A direct duplicate daemon launch must exit without replacing the live service.
    let daemon_out = run_cli(
        &exe,
        "mux-daemon",
        &["--idle-secs".to_string(), "1".to_string()],
        &common,
    );
    assert!(
        daemon_out.status.success(),
        "duplicate mux-daemon should exit cleanly: {}",
        String::from_utf8_lossy(&daemon_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&daemon_out.stdout).contains("already running"),
        "expected already-running notice, got: {}",
        String::from_utf8_lossy(&daemon_out.stdout)
    );
    assert_eq!(
        count_mux_daemons(&socket_path),
        1,
        "duplicate daemon did not start"
    );

    let tasks_after_dup = run_cli(&exe, "mux-tasks", &["--json".to_string()], &common);
    let tasks_after_dup_val = parse_json(&tasks_after_dup, "mux-tasks after duplicate");
    assert_eq!(
        tasks_after_dup_val["tasks"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        tasks_after_dup_val["service_id"].as_str(),
        Some(service_id.as_str())
    );
    assert_eq!(
        std::fs::read(&remote).expect("host target after duplicate"),
        bytes
    );

    // 4. Explicit stop reports the service identity and affected tasks; the completed task is
    //    not affected and the daemon process exits.
    let stop_out = run_cli(&exe, "mux-stop", &["--json".to_string()], &common);
    assert!(
        stop_out.status.success(),
        "mux-stop failed: stdout={} stderr={}",
        String::from_utf8_lossy(&stop_out.stdout),
        String::from_utf8_lossy(&stop_out.stderr)
    );
    let stop_val = parse_json(&stop_out, "mux-stop");
    assert_eq!(stop_val["stopped"].as_bool(), Some(true));
    assert_eq!(stop_val["service_id"].as_str(), Some(service_id.as_str()));
    assert_eq!(
        stop_val["affected_tasks"].as_array().map(Vec::len),
        Some(0),
        "completed transfer must not be reported as affected"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && count_mux_daemons(&socket_path) != 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        count_mux_daemons(&socket_path),
        0,
        "daemon process exited after stop"
    );
    guard.common.clear(); // prevent redundant stop in Drop from racing assertions

    // 5. After full exit, CLI queries still read the persisted task journal and target file.
    let post_tasks = run_cli(&exe, "mux-tasks", &["--json".to_string()], &common);
    assert!(
        post_tasks.status.success(),
        "mux-tasks after stop failed: {}",
        String::from_utf8_lossy(&post_tasks.stderr)
    );
    let post_tasks_val = parse_json(&post_tasks, "mux-tasks after stop");
    assert_eq!(post_tasks_val["service_running"].as_bool(), Some(false));
    assert_eq!(
        post_tasks_val["service_id"].as_str(),
        Some(service_id.as_str())
    );
    assert_eq!(post_tasks_val["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        post_tasks_val["tasks"][0]["state"].as_str(),
        Some("completed")
    );
    assert_eq!(
        post_tasks_val["tasks"][0]["task_id"].as_str(),
        Some(task_id.as_str())
    );

    let post_task = run_cli(
        &exe,
        "mux-task",
        &[task_id.clone(), "--json".to_string()],
        &common,
    );
    assert!(
        post_task.status.success(),
        "mux-task after stop failed: stdout={} stderr={}",
        String::from_utf8_lossy(&post_task.stdout),
        String::from_utf8_lossy(&post_task.stderr)
    );
    let post_task_val = parse_json(&post_task, "mux-task after stop");
    assert_eq!(post_task_val["service_running"].as_bool(), Some(false));
    assert_eq!(
        post_task_val["task"]["task_id"].as_str(),
        Some(task_id.as_str())
    );
    assert_eq!(post_task_val["task"]["state"].as_str(), Some("completed"));
    assert_eq!(
        post_task_val["task"]["service_id"].as_str(),
        Some(service_id.as_str())
    );
    assert_eq!(
        std::fs::read(&remote).expect("host target after stop"),
        bytes
    );

    // Cleanup daemon journal/lock/socket and loopback host.
    host_task.abort();
    host_ep.close().await;
    let _ = std::fs::remove_file(&socket_path);
    let _ = std::fs::remove_file(mux_tasks_path(&socket_path));
    let _ = std::fs::remove_file(mux_lock_path(&socket_path));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sdk04_cli_send_preserves_task_id_and_omits_context_id() {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aether-viewer"));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = std::env::temp_dir().join(format!("aether-sdkcli-gw-{}-{nonce}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let config_dir = tmp.join("config");
    std::fs::create_dir_all(&config_dir).unwrap();

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server_task = tokio::spawn(serve_fake_gateway(listener, captured.clone()));
    let descriptor = serde_json::json!({
        "pid": std::process::id(),
        "bind_addr": addr.to_string(),
        "base_url": format!("http://{addr}"),
        "auth_token": "test-token",
        "endpoint_id": "fake-host",
        "device_name": "fake-gateway",
        "app_version": "0.8.5"
    });
    std::fs::write(config_dir.join("agent-hub.json"), descriptor.to_string()).unwrap();
    let config_dir_str = config_dir.to_string_lossy().to_string();

    for attempt in 0..2 {
        let out = run_cli_env(
            &exe,
            "agent",
            &[
                "send".to_string(),
                "echo".to_string(),
                "hello".to_string(),
                "--task-id".to_string(),
                "task-cli-1".to_string(),
                "--json".to_string(),
            ],
            &[],
            &[("AETHER_CONFIG_DIR", &config_dir_str)],
        );
        assert!(
            out.status.success(),
            "agent send attempt {attempt} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let value = parse_json(&out, "agent send");
        assert_eq!(value["result"]["id"].as_str(), Some("task-cli-1"));
    }

    server_task.abort();
    let requests = captured.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "both CLI sends must reach the gateway");
    for request in &requests {
        assert_eq!(
            request["params"]["taskId"].as_str(),
            Some("task-cli-1"),
            "taskId must be mapped to params.taskId: {request}"
        );
        assert!(
            request["params"].get("contextId").is_none(),
            "taskId must not be placed in params.contextId: {request}"
        );
        assert_eq!(
            request["params"]["message"]["taskId"].as_str(),
            Some("task-cli-1"),
            "message.taskId must match params.taskId: {request}"
        );
        assert!(
            request["params"]["message"].get("contextId").is_none(),
            "message.contextId must remain absent: {request}"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn peer_cli_requires_consent_and_never_falls_back_to_permanent_for_retired_flags() {
    use aether_core::app_config::DeskAppConfig;
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aether-viewer"));
    let id = aether_core::transport::SecretKey::generate()
        .public()
        .to_string();
    let dir = std::env::temp_dir().join(format!("pair-cli-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("app-config.json");
    let local = DeskAppConfig::load_or_create_device_key(&dir.join("device.key"))
        .unwrap()
        .public()
        .to_string();
    let run = |args: &[&str]| {
        Command::new(&exe)
            .env("AETHER_CONFIG_DIR", &dir)
            .arg("peer")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    for args in [
        vec!["add", &id],
        vec!["add", &id, "--confirm-pairing", "--ttl", "1h"],
        vec!["add", &id, "--confirm-pairing", "--view-only"],
        vec!["add", "invalid", "--confirm-pairing"],
        vec!["add", &local, "--confirm-pairing"],
    ] {
        assert!(!run(&args).status.success());
        assert!(!path.exists());
    }
    let guard = DeskAppConfig::pairing_guard(&path).unwrap();
    assert!(!run(&["add", &id, "--confirm-pairing"]).status.success());
    drop(guard);
    assert!(run(&["add", &id, "viewer", "--confirm-pairing"])
        .status
        .success());
    let cfg = DeskAppConfig::load_or_default(&path);
    assert_eq!(
        cfg.allowed_peers[0].permissions,
        aether_core::app_config::pairing_default_permissions()
    );
    assert!(cfg.allowed_peers[0].expires_at_unix.is_none());
    assert!(cfg.saved_hosts.is_empty());
    assert!(run(&["remove", &id]).status.success());
    assert!(DeskAppConfig::load_or_default(&path)
        .allowed_peers
        .is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn peer_cli_online_and_offline_share_screen_view_only_scope_and_message() {
    use aether_core::app_config::pairing_default_permissions;
    use aether_core::daemon_ipc::{DaemonIpcGuard, DaemonMode, DaemonRequest, DaemonResponse};
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_aether-viewer"));
    let id = aether_core::transport::SecretKey::generate()
        .public()
        .to_string();
    let base = std::env::temp_dir().join(format!("pair-cli-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let offline_dir = base.join("offline");
    let online_dir = base.join("online");
    std::fs::create_dir_all(&offline_dir).unwrap();
    std::fs::create_dir_all(&online_dir).unwrap();
    let run = |dir: &Path| {
        Command::new(&exe)
            .env("AETHER_CONFIG_DIR", dir)
            .args(["peer", "add", &id, "viewer", "--confirm-pairing"])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };

    // Offline: persisted locally with the minimal screen-view-only scope.
    let offline = run(&offline_dir);
    assert!(
        offline.status.success(),
        "offline pair failed: {}",
        String::from_utf8_lossy(&offline.stderr)
    );
    let offline_msg = String::from_utf8_lossy(&offline.stdout).trim().to_string();
    assert_eq!(
        offline_msg,
        "Paired (screen view only; grant more capabilities explicitly)"
    );
    let cfg = aether_core::app_config::DeskAppConfig::load_or_default(
        &offline_dir.join("app-config.json"),
    );
    assert_eq!(
        cfg.allowed_peers[0].permissions,
        pairing_default_permissions()
    );

    // Online: the running host confirms and returns the same minimal-scope message.
    let ipc_path = online_dir.join("daemon.ipc");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let guard = DaemonIpcGuard::bind(ipc_path, DaemonMode::Headless)
                .await
                .unwrap();
            ready_tx.send(()).unwrap();
            let _ = tokio::time::timeout(
                Duration::from_secs(10),
                guard.serve(|req| async move {
                    match req {
                        DaemonRequest::ConfirmPairing { .. } => DaemonResponse::Ok(
                            "Paired (screen view only; grant more capabilities explicitly)".into(),
                        ),
                        _ => DaemonResponse::Error("unexpected request".into()),
                    }
                }),
            )
            .await;
        });
    });
    ready_rx.recv().unwrap();
    let online = run(&online_dir);
    assert!(
        online.status.success(),
        "online pair failed: {}",
        String::from_utf8_lossy(&online.stderr)
    );
    let online_msg = String::from_utf8_lossy(&online.stdout).trim().to_string();
    assert_eq!(online_msg, offline_msg);
    assert!(online_msg.contains("screen view only"));
    drop(server);
    let _ = std::fs::remove_dir_all(&base);
}
