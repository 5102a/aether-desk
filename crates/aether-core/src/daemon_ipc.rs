//! Cross-platform Single-Instance Guard + Authenticated Local Control IPC (`daemon.ipc`).
//!
//! Guarantees at most ONE AetherDesk core service runs per user session across Windows, macOS,
//! and Linux — whether launched as Desktop GUI (`AetherDesk`) or Headless Daemon (`aether-host`),
//! across relaunches, CLI invocations, and in-place self-updates:
//! - Both GUI and Headless Daemon share the exact same `<config_dir>/daemon.ipc` endpoint file.
//! - Launching a second GUI instance sends `DaemonRequest::FocusWindow` and exits cleanly.
//! - Launching a newer version (or handing off headless -> GUI) sends `DaemonRequest::Shutdown`
//!   over authenticated local IPC, waits for clean release, and takes over with zero conflict.
//! - Full CLI (`aether-viewer daemon ...`, `peer ...`, `config ...`) controls the single live
//!   instance directly via this local IPC without competing on `device.key` or `iroh-relay`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tracing::debug;

use crate::app_config::DeskAppConfig;
use crate::version::{is_newer_version, APP_VERSION, GIT_SHA};
use crate::CoreError;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DaemonMode {
    Gui,
    Headless,
    /// Privileged `NT AUTHORITY\SYSTEM` (Windows) / system-level Host service running in the
    /// active console session with full Lock Screen, UAC Secure Desktop, and UIPI access.
    SystemService,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusInfo {
    pub pid: u32,
    pub mode: DaemonMode,
    pub app_version: String,
    pub git_sha: String,
    pub device_name: String,
    pub endpoint_id: String,
    pub host_running: bool,
    pub relay_online: bool,
    pub direct_addrs: Vec<String>,
    pub active_peer: Option<String>,
    pub allowed_peers_count: usize,
    pub saved_hosts_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonRequest {
    Status,
    FocusWindow,
    StartHost,
    StopHost,
    RestartHost,
    GetConfig,
    UpdateConfig(Box<DeskAppConfig>),
    ConfirmPairing {
        id: String,
        label: String,
        bound_nic_mac: Option<String>,
    },
    AddPeer {
        id: String,
        label: String,
    },
    RemovePeer {
        id_or_label: String,
    },
    AddSavedHost {
        id: String,
        label: String,
        direct_addr: String,
    },
    RemoveSavedHost {
        id_or_label: String,
    },
    GetLogs,
    Shutdown {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonResponse {
    Ok(String),
    Status(DaemonStatusInfo),
    Config(Box<DeskAppConfig>),
    Logs(Vec<String>),
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DaemonIpcDescriptor {
    pid: u32,
    mode: DaemonMode,
    app_version: String,
    git_sha: String,
    addr: String,
    auth_token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct AuthenticatedEnvelope {
    auth_token: String,
    request: DaemonRequest,
}

fn generate_auth_token() -> String {
    let mut bytes = [0u8; 24];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut bytes);
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Active local IPC listener bound exclusively by the single running core instance.
/// Automatically removes its `daemon.ipc` descriptor file on `Drop` if it still owns it.
#[derive(Debug)]
pub struct DaemonIpcGuard {
    ipc_path: PathBuf,
    auth_token: String,
    listener: TcpListener,
    pub addr: SocketAddr,
}

impl DaemonIpcGuard {
    /// Bind a fresh loopback IPC listener and atomically publish `<config_dir>/daemon.ipc`.
    pub async fn bind(ipc_path: PathBuf, mode: DaemonMode) -> Result<Self, CoreError> {
        if let Some(parent) = ipc_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let auth_token = generate_auth_token();
        let desc = DaemonIpcDescriptor {
            pid: std::process::id(),
            mode,
            app_version: APP_VERSION.to_string(),
            git_sha: GIT_SHA.to_string(),
            addr: addr.to_string(),
            auth_token: auth_token.clone(),
        };
        let body = serde_json::to_string_pretty(&desc)
            .map_err(|e| CoreError::Tunnel(format!("serialize daemon.ipc: {e}")))?;
        let tmp = ipc_path.with_extension("ipc.tmp");
        std::fs::write(&tmp, &body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(&tmp, &ipc_path).or_else(|_| std::fs::write(&ipc_path, &body));

        Ok(Self {
            ipc_path,
            auth_token,
            listener,
            addr,
        })
    }

    /// Run the IPC accept loop, invoking `handler` for each authenticated `DaemonRequest`.
    pub async fn serve<F, Fut>(self, handler: F)
    where
        F: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = DaemonResponse> + Send,
    {
        let handler = std::sync::Arc::new(handler);
        let expected_token = self.auth_token.clone();
        loop {
            let Ok((stream, _peer)) = self.listener.accept().await else {
                break;
            };
            let h = std::sync::Arc::clone(&handler);
            let token = expected_token.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_ipc_conn(stream, &token, h).await {
                    debug!(error = %e, "daemon IPC connection ended");
                }
            });
        }
    }
}

impl Drop for DaemonIpcGuard {
    fn drop(&mut self) {
        // Only remove daemon.ipc if it still points to our own PID/token (never delete a newer
        // instance's descriptor during upgrade handoff!).
        if let Ok(raw) = std::fs::read_to_string(&self.ipc_path) {
            if let Ok(desc) = serde_json::from_str::<DaemonIpcDescriptor>(&raw) {
                if desc.pid == std::process::id() && desc.auth_token == self.auth_token {
                    let _ = std::fs::remove_file(&self.ipc_path);
                }
            }
        }
    }
}

async fn handle_ipc_conn<F, Fut>(
    stream: TcpStream,
    expected_token: &str,
    handler: std::sync::Arc<F>,
) -> Result<(), CoreError>
where
    F: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = DaemonResponse> + Send,
{
    let _ = stream.set_nodelay(true);
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    if let Some(line) = lines.next_line().await? {
        let resp = match serde_json::from_str::<AuthenticatedEnvelope>(&line) {
            Ok(env) if env.auth_token == expected_token => handler(env.request).await,
            Ok(_) => DaemonResponse::Error("unauthorized daemon IPC token".to_string()),
            Err(e) => DaemonResponse::Error(format!("invalid daemon IPC request: {e}")),
        };
        let mut encoded = serde_json::to_string(&resp)
            .map_err(|e| CoreError::Tunnel(format!("encode daemon IPC response: {e}")))?;
        encoded.push('\n');
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await?;
    }
    Ok(())
}

/// Send one authenticated request to the running local single-instance Core Service.
/// Returns `Ok(None)` if no live instance is listening (including stale descriptor cleanup).
pub async fn send_daemon_request(
    ipc_path: &Path,
    request: DaemonRequest,
) -> Result<Option<DaemonResponse>, CoreError> {
    let Ok(raw) = std::fs::read_to_string(ipc_path) else {
        return Ok(None);
    };
    let Ok(desc) = serde_json::from_str::<DaemonIpcDescriptor>(&raw) else {
        return Ok(None);
    };

    let connect_res =
        tokio::time::timeout(Duration::from_millis(800), TcpStream::connect(&desc.addr)).await;
    let stream = match connect_res {
        Ok(Ok(s)) => s,
        _ => return Ok(None),
    };
    let _ = stream.set_nodelay(true);

    let (reader, mut writer) = stream.into_split();
    let env = AuthenticatedEnvelope {
        auth_token: desc.auth_token,
        request,
    };
    let mut payload = serde_json::to_string(&env)
        .map_err(|e| CoreError::Tunnel(format!("serialize daemon IPC request: {e}")))?;
    payload.push('\n');
    writer.write_all(payload.as_bytes()).await?;
    writer.flush().await?;

    let mut lines = BufReader::new(reader).lines();
    match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
        Ok(Ok(Some(line))) => {
            let resp: DaemonResponse = serde_json::from_str(&line)
                .map_err(|e| CoreError::Tunnel(format!("decode daemon IPC response: {e}")))?;
            Ok(Some(resp))
        }
        _ => Ok(None),
    }
}

/// Result of attempting to acquire the cross-platform single-instance slot before starting.
#[derive(Debug)]
pub enum SingleInstanceAcquire {
    /// No conflicting instance exists (or an older/headless instance cleanly handed off);
    /// caller is now the sole authoritative instance and owns `guard`.
    Acquired(DaemonIpcGuard),
    /// A matching/newer instance is already running (for GUI, its window has already been focused).
    AlreadyRunning(DaemonStatusInfo),
    /// A live privileged `SystemService` Host daemon is already serving this machine (Lock Screen +
    /// UAC capable); the GUI should open as a thin control panel + outbound Viewer without stopping
    /// the SYSTEM Host service or colliding on `device.key`.
    CoexistWithSystemService(DaemonStatusInfo),
}

/// Acquire the unified cross-platform single-instance slot (`daemon.ipc`), enforcing:
/// 1. Same/newer `SystemService` running & caller is `Gui` -> keep `SystemService` alive and return
///    `CoexistWithSystemService` so the GUI acts as control panel + Viewer without losing Lock/UAC.
/// 2. Same/newer `Gui` running & caller is `Gui` -> focus existing window and return `AlreadyRunning`.
/// 3. Running instance is an **older version**, OR caller is `SystemService` upgrading a user-mode
///    `Gui`/`Headless` instance, OR caller is `Gui` while a non-privileged `Headless` daemon is
///    running -> gracefully send `DaemonRequest::Shutdown`, wait for exit, and take over cleanly!
/// 4. Running instance is same/newer & caller is `Headless` -> return `AlreadyRunning`.
pub async fn acquire_single_instance(
    ipc_path: PathBuf,
    desired_mode: DaemonMode,
) -> Result<SingleInstanceAcquire, CoreError> {
    if let Some(DaemonResponse::Status(existing)) =
        send_daemon_request(&ipc_path, DaemonRequest::Status).await?
    {
        let existing_is_older = is_newer_version(&existing.app_version, APP_VERSION)
            || (existing.app_version == APP_VERSION
                && existing.git_sha != GIT_SHA
                && GIT_SHA != "unknown"
                && existing.git_sha != "unknown");
        if desired_mode == DaemonMode::Gui
            && existing.mode == DaemonMode::SystemService
            && !existing_is_older
        {
            return Ok(SingleInstanceAcquire::CoexistWithSystemService(existing));
        }

        let handoff_headless_to_gui =
            desired_mode == DaemonMode::Gui && existing.mode == DaemonMode::Headless;
        let handoff_user_to_system =
            desired_mode == DaemonMode::SystemService && existing.mode != DaemonMode::SystemService;

        if existing_is_older || handoff_headless_to_gui || handoff_user_to_system {
            let reason = if existing_is_older {
                format!(
                    "upgrade {} ({}) -> {} ({})",
                    existing.app_version, existing.git_sha, APP_VERSION, GIT_SHA
                )
            } else if handoff_user_to_system {
                "system-service-takeover".to_string()
            } else {
                "gui-handoff".to_string()
            };
            let _ = send_daemon_request(&ipc_path, DaemonRequest::Shutdown { reason }).await;
            // Wait up to 4s for the previous instance to release its socket/relay cleanly.
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if matches!(
                    send_daemon_request(&ipc_path, DaemonRequest::Status).await,
                    Ok(None)
                ) {
                    break;
                }
            }
        } else {
            if desired_mode == DaemonMode::Gui && existing.mode == DaemonMode::Gui {
                let _ = send_daemon_request(&ipc_path, DaemonRequest::FocusWindow).await;
            }
            return Ok(SingleInstanceAcquire::AlreadyRunning(existing));
        }
    }

    let guard = DaemonIpcGuard::bind(ipc_path, desired_mode).await?;
    Ok(SingleInstanceAcquire::Acquired(guard))
}

/// Request any currently running local single-instance Core Service (GUI or Headless) to shut down
/// gracefully (used before binary replacement during self-update). Returns the previous mode if
/// an instance was running.
pub async fn request_running_daemon_shutdown(ipc_path: &Path, reason: &str) -> Option<DaemonMode> {
    let prev_mode = match send_daemon_request(ipc_path, DaemonRequest::Status).await {
        Ok(Some(DaemonResponse::Status(s))) => Some(s.mode),
        _ => None,
    };
    if prev_mode.is_some() {
        let _ = send_daemon_request(
            ipc_path,
            DaemonRequest::Shutdown {
                reason: reason.to_string(),
            },
        )
        .await;
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if matches!(
                send_daemon_request(ipc_path, DaemonRequest::Status).await,
                Ok(None)
            ) {
                break;
            }
        }
    }
    prev_mode
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn single_instance_ipc_status_focus_and_graceful_handoff() {
        let tmp_dir =
            std::env::temp_dir().join(format!("aether-daemon-ipc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let ipc_path = tmp_dir.join("daemon.ipc");

        let focused = Arc::new(AtomicBool::new(false));
        let focused_h = Arc::clone(&focused);
        let guard = DaemonIpcGuard::bind(ipc_path.clone(), DaemonMode::Gui)
            .await
            .expect("bind ipc");

        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let stop_slot = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
        let stop_h = Arc::clone(&stop_slot);

        let srv = tokio::spawn(async move {
            tokio::select! {
                _ = guard.serve(move |req| {
                    let f = Arc::clone(&focused_h);
                    let st = Arc::clone(&stop_h);
                    async move {
                        match req {
                            DaemonRequest::Status => DaemonResponse::Status(DaemonStatusInfo {
                                pid: std::process::id(),
                                mode: DaemonMode::Gui,
                                app_version: APP_VERSION.to_string(),
                                git_sha: GIT_SHA.to_string(),
                                device_name: "TestBox".to_string(),
                                endpoint_id: "deadbeef".to_string(),
                                host_running: true,
                                relay_online: true,
                                direct_addrs: vec![],
                                active_peer: None,
                                allowed_peers_count: 1,
                                saved_hosts_count: 2,
                            }),
                            DaemonRequest::FocusWindow => {
                                f.store(true, Ordering::Relaxed);
                                DaemonResponse::Ok("focused".into())
                            }
                            DaemonRequest::Shutdown { .. } => {
                                if let Ok(mut g) = st.lock() {
                                    if let Some(tx) = g.take() {
                                        let _ = tx.send(());
                                    }
                                }
                                DaemonResponse::Ok("bye".into())
                            }
                            _ => DaemonResponse::Ok("ok".into()),
                        }
                    }
                }) => {}
                _ = &mut stop_rx => {}
            }
        });

        // A second GUI launch detects the existing instance and focuses its window.
        let second = acquire_single_instance(ipc_path.clone(), DaemonMode::Gui)
            .await
            .expect("second acquire");
        match second {
            SingleInstanceAcquire::AlreadyRunning(info) => {
                assert_eq!(info.device_name, "TestBox");
                assert!(focused.load(Ordering::Relaxed));
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }

        // Shutdown cleanly releases the slot so a fresh instance can acquire it immediately.
        let prev = request_running_daemon_shutdown(&ipc_path, "test-upgrade").await;
        assert_eq!(prev, Some(DaemonMode::Gui));
        let _ = srv.await;

        let third = acquire_single_instance(ipc_path.clone(), DaemonMode::Headless)
            .await
            .expect("third acquire after shutdown");
        assert!(matches!(third, SingleInstanceAcquire::Acquired(_)));
        drop(third);

        // Verify GUI coexists peacefully with an active SystemService without stopping it.
        let sys_guard = DaemonIpcGuard::bind(ipc_path.clone(), DaemonMode::SystemService)
            .await
            .expect("bind system service ipc");
        let sys_srv = tokio::spawn(async move {
            sys_guard
                .serve(|req| async move {
                    match req {
                        DaemonRequest::Status => DaemonResponse::Status(DaemonStatusInfo {
                            pid: std::process::id(),
                            mode: DaemonMode::SystemService,
                            app_version: APP_VERSION.to_string(),
                            git_sha: GIT_SHA.to_string(),
                            device_name: "WinSystemBox".to_string(),
                            endpoint_id: "cafebabe".to_string(),
                            host_running: true,
                            relay_online: true,
                            direct_addrs: vec![],
                            active_peer: None,
                            allowed_peers_count: 1,
                            saved_hosts_count: 1,
                        }),
                        _ => DaemonResponse::Ok("ok".into()),
                    }
                })
                .await;
        });
        let gui_with_sys = acquire_single_instance(ipc_path.clone(), DaemonMode::Gui)
            .await
            .expect("gui coexist with system service");
        assert!(
            matches!(gui_with_sys, SingleInstanceAcquire::CoexistWithSystemService(ref s) if s.mode == DaemonMode::SystemService),
            "GUI must coexist with running SystemService without shutting it down"
        );
        sys_srv.abort();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    #[ignore = "manual release perf benchmark"]
    async fn bench_daemon_ipc_roundtrip() {
        use std::time::{Instant, SystemTime, UNIX_EPOCH};
        let tmp_dir = std::env::temp_dir().join(format!(
            "aether-ipc-bench-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let ipc_path = tmp_dir.join("daemon.ipc");
        let guard = DaemonIpcGuard::bind(ipc_path.clone(), DaemonMode::Headless)
            .await
            .expect("bind");
        let srv = tokio::spawn(async move {
            guard
                .serve(|_req| async { DaemonResponse::Ok("pong".into()) })
                .await;
        });
        // Warmup
        let _ = send_daemon_request(&ipc_path, DaemonRequest::Status).await;
        let n = 80usize;
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n {
            let t0 = Instant::now();
            let resp = send_daemon_request(&ipc_path, DaemonRequest::Status)
                .await
                .unwrap();
            assert!(resp.is_some());
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let avg = samples.iter().sum::<f64>() / n as f64;
        let p50 = samples[n / 2];
        let p95 = samples[(n * 95) / 100];
        println!("BENCH_DAEMON_IPC: avg_us={avg:.1} p50_us={p50:.1} p95_us={p95:.1}");
        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
