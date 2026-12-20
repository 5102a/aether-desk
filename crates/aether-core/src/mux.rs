//! Persistent local CLI connection multiplexer (OpenSSH `ControlMaster=auto` equivalent).
//!
//! Keeps a single warm `AetherEndpoint` + `TunnelClient` alive in a lightweight background
//! daemon with an automatic idle timeout (default 120s), serving subsequent `aether-viewer`
//! `info` / `exec` / `push` / `pull` CLI commands in **~2–5 ms** over a local Unix Domain Socket
//! (macOS/Linux, `0600` permissions) or cookie-authenticated loopback TCP socket (Windows).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_protocol::control::PathMode;
use aether_protocol::tunnel::{ExecEvent, ExecRequest, TunnelInfoResponse};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
#[cfg(unix)]
use tracing::{debug, info};

use crate::tunnel::TunnelClient;
use crate::CoreError;

const MAX_MUX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MuxRequest {
    Ping,
    Shutdown,
    Info,
    Exec {
        req: ExecRequest,
    },
    Push {
        local_path: String,
        remote_path: String,
        overwrite: bool,
    },
    Pull {
        remote_path: String,
        local_path: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MuxEvent {
    Pong {
        remote_id: String,
    },
    Info {
        remote_id: String,
        info: TunnelInfoResponse,
        path_mode: PathMode,
        rtt_ms: f32,
    },
    Exec(ExecEvent),
    FileProgress {
        done: u64,
        total: u64,
    },
    FileDone {
        digest_hex: String,
    },
    Error {
        permission_denied: bool,
        message: String,
    },
}

/// Compute a deterministic, collision-resistant per-target local mux endpoint path.
///
/// On Unix, always uses a short path under `/tmp` (`<= 40` bytes, safely well below macOS's
/// 104-byte `sockaddr_un.sun_path` kernel limit even when `$TMPDIR` is deeply nested) with
/// owner-only `0600` socket permissions.
pub fn mux_endpoint_path(key_material: &str) -> PathBuf {
    let hash = blake3::hash(key_material.as_bytes()).to_hex();
    let short = &hash.as_str()[..12];
    #[cfg(unix)]
    {
        let user_tag = std::env::var("USER").unwrap_or_else(|_| "u".into());
        let safe_user: String = user_tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(10)
            .collect();
        let dir = if Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        dir.join(format!("amux-{safe_user}-{short}.sock"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join(format!("amux-{short}.port"))
    }
}

async fn write_mux_msg<W, T>(writer: &mut W, msg: &T) -> Result<(), CoreError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = postcard::to_stdvec(msg)
        .map_err(|e| CoreError::Tunnel(format!("mux encode error: {e}")))?;
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_mux_msg<R, T>(reader: &mut R) -> Result<Option<T>, CoreError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(CoreError::Io(e)),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_MUX_FRAME_BYTES {
        return Err(CoreError::Tunnel(format!(
            "invalid mux frame length: {len}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    let msg = postcard::from_bytes(&buf)
        .map_err(|e| CoreError::Tunnel(format!("mux decode error: {e}")))?;
    Ok(Some(msg))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

struct ActiveRequestGuard {
    active: Arc<AtomicUsize>,
    last_activity: Arc<AtomicU64>,
}

impl ActiveRequestGuard {
    fn enter(active: Arc<AtomicUsize>, last_activity: Arc<AtomicU64>) -> Self {
        active.fetch_add(1, Ordering::AcqRel);
        last_activity.store(now_secs(), Ordering::Relaxed);
        Self {
            active,
            last_activity,
        }
    }
}

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        self.last_activity.store(now_secs(), Ordering::Relaxed);
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Serve a persistent local mux daemon backed by a live `TunnelClient` until `idle_timeout`
/// elapses without active or new requests, a `Shutdown` request arrives, or the remote tunnel closes.
pub async fn serve_mux_daemon(
    endpoint_path: &Path,
    client: TunnelClient,
    idle_timeout: Duration,
) -> Result<(), CoreError> {
    let last_activity = Arc::new(AtomicU64::new(now_secs()));
    let active_requests = Arc::new(AtomicUsize::new(0));
    let shutdown_notify = Arc::new(Notify::new());

    #[cfg(unix)]
    {
        if endpoint_path.exists() {
            let _ = std::fs::remove_file(endpoint_path);
        }
        let listener = tokio::net::UnixListener::bind(endpoint_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(endpoint_path, std::fs::Permissions::from_mode(0o600));
        }
        info!(socket = %endpoint_path.display(), "started AetherDesk local mux daemon");

        let idle_secs = idle_timeout.as_secs().max(10);
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = client.closed() => {
                    debug!("remote tunnel closed; shutting down mux daemon");
                    break;
                }
                _ = shutdown_notify.notified() => {
                    debug!("received Shutdown request; shutting down mux daemon");
                    break;
                }
                _ = tick.tick() => {
                    if active_requests.load(Ordering::Acquire) == 0 {
                        let idle = now_secs().saturating_sub(last_activity.load(Ordering::Relaxed));
                        if idle >= idle_secs {
                            debug!(idle, "mux daemon idle timeout reached");
                            break;
                        }
                    }
                }
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let guard = ActiveRequestGuard::enter(
                        Arc::clone(&active_requests),
                        Arc::clone(&last_activity),
                    );
                    let c = client.clone();
                    let act = Arc::clone(&last_activity);
                    let shut = Arc::clone(&shutdown_notify);
                    tokio::spawn(async move {
                        let _guard = guard;
                        let _ = handle_mux_conn(stream, c, act, shut).await;
                    });
                }
            }
        }
        let _ = std::fs::remove_file(endpoint_path);
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let crypto = crate::bulk_tcp::generate_bulk_crypto()?;
        let cookie = crypto.session_token;
        let cookie_hex: String = cookie.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(endpoint_path, format!("{port}:{cookie_hex}"))?;

        let idle_secs = idle_timeout.as_secs().max(10);
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = client.closed() => break,
                _ = shutdown_notify.notified() => break,
                _ = tick.tick() => {
                    if active_requests.load(Ordering::Acquire) == 0 {
                        let idle = now_secs().saturating_sub(last_activity.load(Ordering::Relaxed));
                        if idle >= idle_secs {
                            break;
                        }
                    }
                }
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break };
                    let _ = stream.set_nodelay(true);
                    let guard = ActiveRequestGuard::enter(
                        Arc::clone(&active_requests),
                        Arc::clone(&last_activity),
                    );
                    let c = client.clone();
                    let act = Arc::clone(&last_activity);
                    let shut = Arc::clone(&shutdown_notify);
                    tokio::spawn(async move {
                        let _guard = guard;
                        let mut got_cookie = [0u8; 16];
                        if stream.read_exact(&mut got_cookie).await.is_err() || got_cookie != cookie {
                            return;
                        }
                        act.store(now_secs(), Ordering::Relaxed);
                        let _ = handle_mux_conn(stream, c, act, shut).await;
                    });
                }
            }
        }
        let _ = std::fs::remove_file(endpoint_path);
        Ok(())
    }
}

async fn handle_mux_conn<S>(
    mut stream: S,
    client: TunnelClient,
    last_activity: Arc<AtomicU64>,
    shutdown_notify: Arc<Notify>,
) -> Result<(), CoreError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Some(req) = read_mux_msg::<_, MuxRequest>(&mut stream).await? else {
        return Ok(());
    };
    last_activity.store(now_secs(), Ordering::Relaxed);

    match req {
        MuxRequest::Ping => {
            write_mux_msg(
                &mut stream,
                &MuxEvent::Pong {
                    remote_id: client.remote_id().to_string(),
                },
            )
            .await?;
        }
        MuxRequest::Shutdown => {
            let _ = write_mux_msg(
                &mut stream,
                &MuxEvent::Pong {
                    remote_id: client.remote_id().to_string(),
                },
            )
            .await;
            shutdown_notify.notify_waiters();
        }
        MuxRequest::Info => match client.info().await {
            Ok(info) => {
                let metrics = client.link_metrics();
                write_mux_msg(
                    &mut stream,
                    &MuxEvent::Info {
                        remote_id: client.remote_id().to_string(),
                        info,
                        path_mode: metrics.path_mode,
                        rtt_ms: metrics.rtt_ms,
                    },
                )
                .await?;
            }
            Err(e) => {
                write_mux_msg(&mut stream, &error_to_mux_event(&e)).await?;
            }
        },
        MuxRequest::Exec { req } => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecEvent>();
            let client_c = client.clone();
            let exec_task = tokio::spawn(async move {
                client_c
                    .exec_streaming(req, |ev| {
                        let _ = tx.send(ev);
                    })
                    .await
            });
            while let Some(ev) = rx.recv().await {
                last_activity.store(now_secs(), Ordering::Relaxed);
                if write_mux_msg(&mut stream, &MuxEvent::Exec(ev))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            match exec_task.await {
                Ok(Ok(_code)) => {}
                Ok(Err(e)) => {
                    let _ = write_mux_msg(&mut stream, &error_to_mux_event(&e)).await;
                }
                Err(je) => {
                    let _ = write_mux_msg(
                        &mut stream,
                        &MuxEvent::Error {
                            permission_denied: false,
                            message: format!("mux exec task panicked: {je}"),
                        },
                    )
                    .await;
                }
            }
        }
        MuxRequest::Push {
            local_path,
            remote_path,
            overwrite,
        } => {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(u64, u64)>(16);
            let client_c = client.clone();
            let push_task = tokio::spawn(async move {
                let mut last_pct = 101u64;
                client_c
                    .push_file(
                        Path::new(&local_path),
                        remote_path,
                        overwrite,
                        |done, total| {
                            let pct = (done * 100).checked_div(total).unwrap_or(100);
                            if pct != last_pct && (pct == 100 || pct % 10 == 0) {
                                last_pct = pct;
                                let _ = tx.try_send((done, total));
                            }
                        },
                    )
                    .await
            });
            while let Some((done, total)) = rx.recv().await {
                if write_mux_msg(&mut stream, &MuxEvent::FileProgress { done, total })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            match push_task.await {
                Ok(Ok(digest_hex)) => {
                    let _ = write_mux_msg(&mut stream, &MuxEvent::FileDone { digest_hex }).await;
                }
                Ok(Err(e)) => {
                    let _ = write_mux_msg(&mut stream, &error_to_mux_event(&e)).await;
                }
                Err(je) => {
                    let _ = write_mux_msg(
                        &mut stream,
                        &MuxEvent::Error {
                            permission_denied: false,
                            message: format!("mux push task panicked: {je}"),
                        },
                    )
                    .await;
                }
            }
        }
        MuxRequest::Pull {
            remote_path,
            local_path,
        } => {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(u64, u64)>(16);
            let client_c = client.clone();
            let pull_task = tokio::spawn(async move {
                let mut last_pct = 101u64;
                client_c
                    .pull_file(remote_path, Path::new(&local_path), |done, total| {
                        let pct = (done * 100).checked_div(total).unwrap_or(100);
                        if pct != last_pct && (pct == 100 || pct % 10 == 0) {
                            last_pct = pct;
                            let _ = tx.try_send((done, total));
                        }
                    })
                    .await
            });
            while let Some((done, total)) = rx.recv().await {
                if write_mux_msg(&mut stream, &MuxEvent::FileProgress { done, total })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            match pull_task.await {
                Ok(Ok(digest_hex)) => {
                    let _ = write_mux_msg(&mut stream, &MuxEvent::FileDone { digest_hex }).await;
                }
                Ok(Err(e)) => {
                    let _ = write_mux_msg(&mut stream, &error_to_mux_event(&e)).await;
                }
                Err(je) => {
                    let _ = write_mux_msg(
                        &mut stream,
                        &MuxEvent::Error {
                            permission_denied: false,
                            message: format!("mux pull task panicked: {je}"),
                        },
                    )
                    .await;
                }
            }
        }
    }

    last_activity.store(now_secs(), Ordering::Relaxed);
    Ok(())
}

fn error_to_mux_event(err: &CoreError) -> MuxEvent {
    match err {
        CoreError::PermissionDenied(m) => MuxEvent::Error {
            permission_denied: true,
            message: m.clone(),
        },
        other => MuxEvent::Error {
            permission_denied: false,
            message: other.to_string(),
        },
    }
}

/// Send a single `MuxRequest` to a running local mux daemon and stream every `MuxEvent` callback.
/// Returns `Ok(true)` if the daemon was reachable and processed the request, or `Ok(false)` if no
/// mux daemon is currently listening at `endpoint_path`.
pub async fn send_mux_request(
    endpoint_path: &Path,
    req: &MuxRequest,
    mut on_event: impl FnMut(MuxEvent),
) -> Result<bool, CoreError> {
    #[cfg(unix)]
    {
        let Ok(mut stream) = tokio::net::UnixStream::connect(endpoint_path).await else {
            return Ok(false);
        };
        write_mux_msg(&mut stream, req).await?;
        while let Some(ev) = read_mux_msg::<_, MuxEvent>(&mut stream).await? {
            on_event(ev);
        }
        Ok(true)
    }

    #[cfg(not(unix))]
    {
        let Ok(content) = std::fs::read_to_string(endpoint_path) else {
            return Ok(false);
        };
        let Some((port_s, hex_cookie)) = content.trim().split_once(':') else {
            return Ok(false);
        };
        let Ok(port) = port_s.parse::<u16>() else {
            return Ok(false);
        };
        if hex_cookie.len() != 32 {
            return Ok(false);
        }
        let mut cookie = [0u8; 16];
        for i in 0..16 {
            let Ok(b) = u8::from_str_radix(&hex_cookie[i * 2..i * 2 + 2], 16) else {
                return Ok(false);
            };
            cookie[i] = b;
        }
        let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
            return Ok(false);
        };
        let _ = stream.set_nodelay(true);
        stream.write_all(&cookie).await?;
        write_mux_msg(&mut stream, req).await?;
        while let Some(ev) = read_mux_msg::<_, MuxEvent>(&mut stream).await? {
            on_event(ev);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLock;

    use aether_protocol::tunnel::TunnelCapabilities;
    use aether_transport::iroh_backend::AetherEndpoint;
    use aether_transport::session::TransportConfig;
    use aether_transport::SecretKey;

    use super::*;
    use crate::tunnel::{serve_tunnel_connection, TunnelHostContext};

    #[tokio::test]
    async fn mux_daemon_serves_ping_info_exec_and_clean_shutdown() {
        let client_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(client_key.public().to_string());

        let host_ep = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();

        let mut peer_permissions = std::collections::HashMap::new();
        peer_permissions.insert(
            client_ep.endpoint_id().to_string().to_ascii_lowercase(),
            crate::protocol::tunnel::PeerPermissions::default(),
        );
        let ctx = TunnelHostContext::new(
            "mux-test-host",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_permissions(Arc::new(RwLock::new(peer_permissions)));
        let host_bg = host_ep.clone();
        tokio::spawn(async move {
            if let Ok(conn) = host_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    serve_tunnel_connection(conn, ctx).await;
                }
            }
        });

        let conn = client_ep
            .connect_tunnel(host_ep.endpoint_addr())
            .await
            .unwrap();
        let client = TunnelClient::new(conn);

        let endpoint_path = mux_endpoint_path(&format!("unit-test-{}", std::process::id()));
        let path_srv = endpoint_path.clone();
        let client_srv = client.clone();
        let srv_task = tokio::spawn(async move {
            serve_mux_daemon(&path_srv, client_srv, Duration::from_secs(30)).await
        });

        // Wait briefly for mux listener to bind.
        let mut pong_seen = false;
        for _ in 0..40 {
            if send_mux_request(&endpoint_path, &MuxRequest::Ping, |ev| {
                if matches!(ev, MuxEvent::Pong { .. }) {
                    pong_seen = true;
                }
            })
            .await
            .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(pong_seen, "mux daemon must answer Ping");

        let mut got_info = false;
        assert!(send_mux_request(&endpoint_path, &MuxRequest::Info, |ev| {
            if let MuxEvent::Info { info, .. } = ev {
                assert_eq!(info.device_name, "mux-test-host");
                got_info = true;
            }
        })
        .await
        .unwrap());
        assert!(got_info);

        let mut exec_out = String::new();
        let mut exec_code = None;
        assert!(send_mux_request(
            &endpoint_path,
            &MuxRequest::Exec {
                req: ExecRequest {
                    command: "echo mux_ok".into(),
                    args: vec![],
                    cwd: None,
                },
            },
            |ev| match ev {
                MuxEvent::Exec(ExecEvent::Stdout(b)) => {
                    exec_out.push_str(&String::from_utf8_lossy(&b));
                }
                MuxEvent::Exec(ExecEvent::Exit { code, .. }) => exec_code = Some(code),
                _ => {}
            }
        )
        .await
        .unwrap());
        assert_eq!(exec_code, Some(0));
        assert!(exec_out.contains("mux_ok"));

        assert!(
            send_mux_request(&endpoint_path, &MuxRequest::Shutdown, |_| {})
                .await
                .unwrap()
        );
        srv_task.await.unwrap().unwrap();

        client.close();
        host_ep.close().await;
        client_ep.close().await;
    }
}
