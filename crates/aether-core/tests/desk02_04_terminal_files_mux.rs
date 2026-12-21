//! DESK-02/03/04 offline integration coverage over isolated loopback QUIC endpoints.
//!
//! Scope: protocol/core layer only. These tests spawn no `aether-host` / `aether-viewer`
//! binaries, bind only `127.0.0.1` QUIC endpoints, use synthetic media frames / input events,
//! and never invoke the real desktop capture or OS input-injection paths.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_core::audit::{read_recent_audit_entries, AuditLogger};
use aether_core::config::{HostConfig, ViewerConfig};
use aether_core::negotiation::HostMediaCapabilities;
use aether_core::peer_acl::PeerAcl;
use aether_core::session::{host_perform_handshake, viewer_perform_handshake};
use aether_core::tunnel::{
    audit_peer_tag, serve_tunnel_connection, TunnelClient, TunnelHostContext,
};
use aether_core::CoreError;
use aether_protocol::control::{
    features, ClientCapabilities, ControlMessage, DisplayDescriptor, OsKind,
};
use aether_protocol::input::{KeyState, NormalizedPoint, PointerMoveDatagram, ReliableInputEvent};
use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec, VideoDeliveryMode};
use aether_protocol::tunnel::{
    AuditLogEntry, BulkChannelOffer, BulkChannelPurpose, BulkChannelRequest, ExecRequest,
    FileHashAlg, FilePushRequest, FileRawPullHeader, FileRawPullRequest, FileRawPushRequest,
    FileStreamFrame, PeerPermissions, TcpForwardRequest, TunnelCapabilities, TunnelStatusResponse,
    TunnelStreamKind, MAX_TUNNEL_FRAME_BYTES,
};
use aether_protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_protocol::PROTOCOL_VERSION;
use aether_transport::fec::FecFrameDescriptor;
use aether_transport::iroh_backend::{
    read_framed_message, write_framed_message, AetherConnection, AetherEndpoint, ControlChannel,
    DualTrackVideoSender, IncomingUniChannel, RecvStream, SendStream,
};
use aether_transport::session::TransportConfig;
use aether_transport::{EndpointId, SecretKey};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

// ---------------------------------------------------------------------------
// Shared test utilities
// ---------------------------------------------------------------------------

fn unique_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn set_readonly(path: &Path, readonly: bool) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = perms.mode();
        perms.set_mode(if readonly {
            mode & !0o222
        } else {
            mode | 0o200
        });
    }
    #[cfg(not(unix))]
    {
        perms.set_readonly(readonly);
    }
    let _ = std::fs::set_permissions(path, perms);
}

fn clear_readonly_recursive(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            clear_readonly_recursive(&path);
        }
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.permissions().readonly() {
                set_readonly(&path, false);
            }
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "aether-desk-{tag}-{}-{}",
            std::process::id(),
            unique_suffix()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        clear_readonly_recursive(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn audit_path_summary(path: &str) -> String {
    let digest = sha256_hex(path.as_bytes());
    format!("path=len={} sha256={}", path.chars().count(), &digest[..12])
}

fn audit_command_summary(command: &str) -> String {
    let digest = sha256_hex(command.as_bytes());
    format!(
        "command=len={} sha256={}",
        command.chars().count(),
        &digest[..12]
    )
}

fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn expect_permission_denied<T>(res: Result<T, CoreError>) -> String {
    match res {
        Err(CoreError::PermissionDenied(msg)) => msg,
        other => panic!("expected PermissionDenied, got {:?}", other.err()),
    }
}

fn expect_tunnel_error<T>(res: Result<T, CoreError>) -> String {
    match res {
        Err(err) => expect_tunnel_err(err),
        other => panic!("expected Tunnel error, got {:?}", other.err()),
    }
}

fn expect_tunnel_err(err: CoreError) -> String {
    match err {
        CoreError::Tunnel(msg) => msg,
        other => panic!("expected Tunnel error, got {other:?}"),
    }
}

async fn wait_until<F: Fn() -> bool>(timeout_ms: u64, predicate: F) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if predicate() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not satisfied within {timeout_ms}ms"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn has_part_files(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        text.contains(".aether.") && text.ends_with(".part")
    })
}

fn assert_no_part_files(dir: &Path) {
    assert!(
        !has_part_files(dir),
        "unexpected leftover .aether.*.part file in {}",
        dir.display()
    );
}

fn assert_audit_all(
    entries: &[AuditLogEntry],
    peer_id: &str,
    action: &str,
    allowed: bool,
    detail_needles: &[&str],
) {
    let peer_tag = audit_peer_tag(peer_id);
    let found = entries.iter().any(|entry| {
        entry.peer_id == peer_tag
            && entry.action == action
            && entry.allowed == allowed
            && detail_needles
                .iter()
                .all(|needle| entry.detail.contains(needle))
    });
    assert!(
        found,
        "missing audit entry peer={peer_id} (tag={peer_tag}) action={action} allowed={allowed} detail~={detail_needles:?}; entries={entries:#?}"
    );
}

fn assert_audit(
    entries: &[AuditLogEntry],
    peer_id: &str,
    action: &str,
    allowed: bool,
    detail_contains: Option<&str>,
) {
    let needles: Vec<&str> = detail_contains.into_iter().collect();
    assert_audit_all(entries, peer_id, action, allowed, &needles);
}

fn exec_script(marker: &str, lines: usize, exit_code: i32) -> String {
    #[cfg(target_os = "windows")]
    {
        format!("1..{lines} | ForEach-Object {{ \"{marker}-$($_)-\" }}; exit {exit_code}")
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!(
            "i=1; while [ $i -le {lines} ]; do echo \"{marker}-$i-\"; i=$((i+1)); done; exit {exit_code}"
        )
    }
}

/// Emits marker lines with a small pause between them so concurrent terminal streams overlap.
fn exec_script_interleaved(marker: &str, lines: usize, exit_code: i32) -> String {
    #[cfg(target_os = "windows")]
    {
        format!(
            "1..{lines} | ForEach-Object {{ \"{marker}-$($_)-\"; Start-Sleep -Milliseconds 20 }}; exit {exit_code}"
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!(
            "i=1; while [ $i -le {lines} ]; do echo \"{marker}-$i-\"; sleep 0.02; i=$((i+1)); done; exit {exit_code}"
        )
    }
}

fn assert_marker_lines(stdout: &[u8], marker: &str, lines: usize) {
    let text = String::from_utf8_lossy(stdout).replace('\r', "");
    let actual: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let expected: Vec<String> = (1..=lines).map(|i| format!("{marker}-{i}-")).collect();
    assert_eq!(
        actual, expected,
        "unexpected stdout for marker {marker}: {text:?}"
    );
}

#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if c != '\r' && c != '\x07' {
                out.push(c);
            }
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '\x07' {
                        break;
                    }
                    if n == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
fn pty_marker_command(prefix: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        format!("echo (\"{prefix}_\" + (2 + 3))")
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!("echo \"{prefix}_$((2 + 3))\"")
    }
}

#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
async fn run_pty_command(
    client: &TunnelClient,
    prefix: &str,
    exit_code: i32,
) -> (String, Option<i32>) {
    use aether_protocol::tunnel::{PtyOpenRequest, PtyServerMessage};

    let mut pty = client
        .open_pty(PtyOpenRequest {
            cols: 100,
            rows: 30,
            shell: None,
            cwd: None,
        })
        .await
        .unwrap();
    let mut sent = false;
    let mut collected = String::new();
    let mut exit_seen = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while tokio::time::Instant::now() < deadline {
        let wait = if sent {
            Duration::from_millis(500)
        } else {
            Duration::from_millis(900)
        };
        match tokio::time::timeout(wait, pty.recv()).await {
            Ok(Ok(Some(PtyServerMessage::Output(bytes)))) => {
                if aether_core::tunnel::contains_dsr_cursor_query(&bytes) {
                    let _ = pty.send_input(b"\x1b[1;1R".to_vec()).await;
                }
                collected.push_str(&String::from_utf8_lossy(&bytes));
                if !sent {
                    sent = true;
                    let command = pty_marker_command(prefix);
                    pty.send_input(format!("{command}\r\nexit {exit_code}\r\n").into_bytes())
                        .await
                        .unwrap();
                }
            }
            Ok(Ok(Some(PtyServerMessage::Exit { code, .. }))) => {
                exit_seen = Some(code);
                break;
            }
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) if !sent => {
                sent = true;
                let command = pty_marker_command(prefix);
                pty.send_input(format!("{command}\r\nexit {exit_code}\r\n").into_bytes())
                    .await
                    .unwrap();
            }
            Err(_) => {}
        }
    }
    let _ = pty.close().await;
    (collected, exit_seen)
}

// ---------------------------------------------------------------------------
// Tunnel host harness (DESK-02 / DESK-03)
// ---------------------------------------------------------------------------

struct TunnelHarness {
    temp: TempDir,
    host_ep: AetherEndpoint,
    client_ep: AetherEndpoint,
    client: TunnelClient,
    client_conn: AetherConnection,
    client_id: String,
    caps: Arc<RwLock<TunnelCapabilities>>,
    acl: Arc<RwLock<PeerAcl>>,
    audit_path: PathBuf,
    audit_rx: mpsc::UnboundedReceiver<String>,
    host_task: tokio::task::JoinHandle<()>,
}

impl TunnelHarness {
    async fn start(tag: &str, permissions: PeerPermissions) -> Self {
        Self::start_with_acl(tag, move |client_id| {
            let mut acl = PeerAcl::default();
            acl.insert(client_id, permissions, None);
            acl
        })
        .await
    }

    async fn start_with_acl<F>(tag: &str, build_acl: F) -> Self
    where
        F: FnOnce(&str) -> PeerAcl,
    {
        let temp = TempDir::new(tag);
        let audit_path = temp.join("audit.jsonl");
        let client_key = SecretKey::generate();
        let client_id = client_key.public();
        let client_id_text = client_id.to_string();

        let mut host_transport = TransportConfig::loopback();
        host_transport.allowed_peer_ids.push(client_id.to_string());
        let host_ep = AetherEndpoint::bind(host_transport, None).await.unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();

        let caps = Arc::new(RwLock::new(TunnelCapabilities::default()));
        let acl = Arc::new(RwLock::new(build_acl(&client_id_text)));

        let (audit_tx, audit_rx) = mpsc::unbounded_channel();
        let ctx = TunnelHostContext::new("desk-host", Arc::clone(&caps), Some(audit_tx))
            .with_audit_logger(AuditLogger::new(audit_path.clone()))
            .with_peer_acl(Arc::clone(&acl));

        let host_ep_bg = host_ep.clone();
        let host_task = tokio::spawn(async move {
            while let Ok(conn) = host_ep_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    let ctx = ctx.clone();
                    tokio::spawn(async move { serve_tunnel_connection(conn, ctx).await });
                }
            }
        });

        let client_conn = client_ep
            .connect_tunnel(host_ep.endpoint_addr())
            .await
            .unwrap();
        let client = TunnelClient::new(client_conn.clone());

        Self {
            temp,
            host_ep,
            client_ep,
            client,
            client_conn,
            client_id: client_id_text,
            caps,
            acl,
            audit_path,
            audit_rx,
            host_task,
        }
    }

    fn set_permissions(&self, permissions: PeerPermissions) {
        let updated = self
            .acl
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .update_permissions(&self.client_id, permissions);
        assert!(
            updated,
            "peer must be pre-registered before updating permissions via PeerAcl"
        );
    }

    fn audit_entries(&self) -> Vec<AuditLogEntry> {
        read_recent_audit_entries(&self.audit_path, 500)
    }

    async fn wait_for_audit_all(&self, action: &str, allowed: bool, details: &[&str]) {
        let peer_tag = audit_peer_tag(&self.client_id);
        wait_until(5_000, || {
            self.audit_entries().iter().any(|entry| {
                entry.peer_id == peer_tag
                    && entry.action == action
                    && entry.allowed == allowed
                    && details.iter().all(|detail| entry.detail.contains(detail))
            })
        })
        .await;
    }

    async fn wait_for_audit(&self, action: &str, allowed: bool, detail: &str) {
        self.wait_for_audit_all(action, allowed, &[detail]).await;
    }

    fn drain_audit_messages(&mut self) -> Vec<String> {
        let mut messages = Vec::new();
        while let Ok(msg) = self.audit_rx.try_recv() {
            messages.push(msg);
        }
        messages
    }

    async fn shutdown(self) {
        self.client.close();
        self.host_task.abort();
        self.host_ep.close().await;
        self.client_ep.close().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// Raw / legacy tunnel file helpers (host raw handlers + client legacy API)
// ---------------------------------------------------------------------------

async fn raw_push_bytes(
    conn: &AetherConnection,
    remote_path: &str,
    payload: &[u8],
    overwrite: bool,
) -> Result<(), String> {
    let (mut send, mut recv) = conn.open_raw_bi().await.map_err(|e| e.to_string())?;
    send.write_all(&[TunnelStreamKind::FilePushRaw as u8])
        .await?;
    let req = FileRawPushRequest {
        remote_path: remote_path.to_string(),
        size_bytes: payload.len() as u64,
        overwrite,
        hash_alg: FileHashAlg::Blake3,
    };
    write_framed_message(&mut send, &req)
        .await
        .map_err(|e| e.to_string())?;
    let ack: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let ack = ack.ok_or_else(|| "host closed stream before push ack".to_string())?;
    if !ack.ok {
        let _ = send.finish();
        return Err(ack.error.unwrap_or_else(|| "push rejected".into()));
    }
    if !payload.is_empty() {
        send.write_all(payload).await?;
    }
    let digest = blake3::hash(payload);
    send.write_all(&digest.as_bytes()[..]).await?;
    let _ = send.finish();
    let done: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let done = done.ok_or_else(|| "host closed stream before push result".to_string())?;
    if done.ok {
        Ok(())
    } else {
        Err(done.error.unwrap_or_else(|| "push failed".into()))
    }
}

async fn raw_pull_bytes(
    conn: &AetherConnection,
    remote_path: &str,
) -> Result<(Vec<u8>, String), String> {
    let (mut send, mut recv) = conn.open_raw_bi().await.map_err(|e| e.to_string())?;
    send.write_all(&[TunnelStreamKind::FilePullRaw as u8])
        .await?;
    let req = FileRawPullRequest {
        remote_path: remote_path.to_string(),
        preferred_hash: FileHashAlg::Blake3,
    };
    write_framed_message(&mut send, &req)
        .await
        .map_err(|e| e.to_string())?;
    let _ = send.finish();
    let hdr: Option<FileRawPullHeader> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let hdr = hdr.ok_or_else(|| "host closed stream before pull header".to_string())?;
    if !hdr.ok {
        return Err(hdr.error.unwrap_or_else(|| "pull rejected".into()));
    }
    if hdr.hash_alg != FileHashAlg::Blake3 {
        return Err(format!("unexpected hash alg {:?}", hdr.hash_alg));
    }
    let mut data = vec![0u8; hdr.size_bytes as usize];
    if !data.is_empty() {
        recv.read_exact(&mut data).await?;
    }
    let mut digest = [0u8; 32];
    recv.read_exact(&mut digest).await?;
    Ok((data, hex_lower(&digest)))
}

async fn open_raw_push_ack(
    conn: &AetherConnection,
    remote_path: &str,
    size_bytes: u64,
    overwrite: bool,
) -> (SendStream, RecvStream) {
    let (mut send, mut recv) = conn.open_raw_bi().await.unwrap();
    send.write_all(&[TunnelStreamKind::FilePushRaw as u8])
        .await
        .unwrap();
    let req = FileRawPushRequest {
        remote_path: remote_path.to_string(),
        size_bytes,
        overwrite,
        hash_alg: FileHashAlg::Blake3,
    };
    write_framed_message(&mut send, &req).await.unwrap();
    let ack: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .unwrap();
    let ack = ack.expect("host closed stream before push ack");
    assert!(ack.ok, "expected push ack ok, got {:?}", ack.error);
    (send, recv)
}

async fn bulk_negotiate(
    conn: &AetherConnection,
    purpose: BulkChannelPurpose,
) -> Result<BulkChannelOffer, String> {
    let (mut send, mut recv) = conn.open_raw_bi().await.map_err(|e| e.to_string())?;
    send.write_all(&[TunnelStreamKind::BulkChannelNegotiate as u8])
        .await
        .map_err(|e| e.to_string())?;
    write_framed_message(&mut send, &BulkChannelRequest { purpose })
        .await
        .map_err(|e| e.to_string())?;
    let offer: Option<BulkChannelOffer> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    let _ = send.finish();
    offer.ok_or_else(|| "host closed stream before bulk offer".to_string())
}

// ---------------------------------------------------------------------------
// DESK-02: remote terminal (exec + PTY) and per-peer permission enforcement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desk02_exec_pty_and_peer_terminal_permissions_are_enforced() {
    let mut h = TunnelHarness::start("desk02", PeerPermissions::default()).await;
    let info = h.client.info().await.unwrap();
    assert_eq!(info.device_name, "desk-host");

    // 1. Normal streaming exec: stdout ordering + zero exit code.
    let ok_out = h
        .client
        .exec_capture(ExecRequest {
            command: exec_script("TERM_OK", 8, 0),
            args: vec![],
            cwd: None,
        })
        .await
        .unwrap();
    assert_eq!(ok_out.exit_code, 0);
    assert!(
        ok_out.stderr.is_empty(),
        "unexpected stderr: {:?}",
        ok_out.stderr
    );
    assert_marker_lines(&ok_out.stdout, "TERM_OK", 8);

    // 2. Non-zero exit code propagates while preserving stdout.
    let fail_out = h
        .client
        .exec_capture(ExecRequest {
            command: exec_script("TERM_FAIL", 3, 7),
            args: vec![],
            cwd: None,
        })
        .await
        .unwrap();
    assert_eq!(fail_out.exit_code, 7);
    assert_marker_lines(&fail_out.stdout, "TERM_FAIL", 3);

    h.wait_for_audit(
        "exec",
        true,
        &audit_command_summary(&exec_script("TERM_OK", 8, 0)),
    )
    .await;
    h.wait_for_audit(
        "exec",
        true,
        &audit_command_summary(&exec_script("TERM_FAIL", 3, 7)),
    )
    .await;

    // 3. Interactive PTY: run a command whose expanded output proves execution, then exit 4.
    #[cfg(all(
        feature = "desktop-io",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        let (pty_raw, pty_exit) = run_pty_command(&h.client, "PTY_ALPHA", 4).await;
        let clean = strip_ansi(&pty_raw);
        assert!(
            clean.contains("PTY_ALPHA_5"),
            "expected expanded PTY marker in output, got: {pty_raw}"
        );
        assert_eq!(
            pty_exit,
            Some(4),
            "unexpected PTY exit status: {pty_exit:?}"
        );
        h.wait_for_audit("pty", true, "100x30").await;
    }

    let messages = h.drain_audit_messages();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("远端命令") && m.contains("TERM_OK")),
        "expected exec audit message, got: {messages:?}"
    );

    // 4. Per-peer denial with host capabilities still enabled: no side effect, audited.
    h.set_permissions(PeerPermissions::view_only());
    let denied_marker = h.temp.join("denied-exec-marker.txt");
    #[cfg(target_os = "windows")]
    let denied_cmd = format!(
        "Set-Content -LiteralPath '{}' -Value denied",
        denied_marker.display()
    );
    #[cfg(not(target_os = "windows"))]
    let denied_cmd = format!("echo denied > '{}'", denied_marker.display());
    let denied_audit = audit_command_summary(&denied_cmd);

    let denied_msg = expect_permission_denied(
        h.client
            .exec_capture(ExecRequest {
                command: denied_cmd.clone(),
                args: vec![],
                cwd: None,
            })
            .await,
    );
    assert!(
        denied_msg.contains("权限"),
        "unexpected error: {denied_msg}"
    );
    assert!(
        !denied_marker.exists(),
        "denied exec must not run the command"
    );
    assert!(h.caps.read().unwrap().allow_remote_terminal);

    #[cfg(all(
        feature = "desktop-io",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        use aether_protocol::tunnel::PtyOpenRequest;
        let pty_denied = expect_permission_denied(
            h.client
                .open_pty(PtyOpenRequest {
                    cols: 80,
                    rows: 24,
                    shell: None,
                    cwd: None,
                })
                .await,
        );
        assert!(
            pty_denied.contains("权限"),
            "unexpected error: {pty_denied}"
        );
        h.wait_for_audit("pty", false, "权限").await;
    }

    h.wait_for_audit_all("exec", false, &[&denied_audit, "权限"])
        .await;
    let entries = h.audit_entries();
    assert_audit_all(
        &entries,
        &h.client_id,
        "exec",
        false,
        &[&denied_audit, "权限"],
    );
    assert!(
        entries
            .iter()
            .all(|entry| !entry.detail.contains(&denied_cmd)
                && !entry
                    .detail
                    .contains(&denied_marker.to_string_lossy().to_string())),
        "structured audit must not persist raw denied command or path: {entries:#?}"
    );

    // 5. Re-granting the peer restores exec and actually runs the command.
    h.set_permissions(PeerPermissions::default());
    let grant_out = h
        .client
        .exec_capture(ExecRequest {
            command: denied_cmd.clone(),
            args: vec![],
            cwd: None,
        })
        .await
        .unwrap();
    assert_eq!(grant_out.exit_code, 0);
    assert!(
        denied_marker.exists(),
        "re-granted exec should run the command"
    );

    // 6. Host capability gate still independently denies even when peer allows terminal.
    h.caps.write().unwrap().allow_remote_terminal = false;
    let cap_marker = h.temp.join("caps-denied-marker.txt");
    #[cfg(target_os = "windows")]
    let cap_cmd = format!(
        "Set-Content -LiteralPath '{}' -Value denied",
        cap_marker.display()
    );
    #[cfg(not(target_os = "windows"))]
    let cap_cmd = format!("echo denied > '{}'", cap_marker.display());
    let cap_audit = audit_command_summary(&cap_cmd);
    let cap_msg = expect_permission_denied(
        h.client
            .exec_capture(ExecRequest {
                command: cap_cmd,
                args: vec![],
                cwd: None,
            })
            .await,
    );
    assert!(cap_msg.contains("权限"), "unexpected error: {cap_msg}");
    assert!(!cap_marker.exists());
    h.wait_for_audit_all("exec", false, &[&cap_audit, "权限"])
        .await;
    let entries = h.audit_entries();
    assert_audit_all(&entries, &h.client_id, "exec", false, &[&cap_audit, "权限"]);
    assert_audit(
        &entries,
        &h.client_id,
        "exec",
        true,
        Some(&audit_command_summary(&exec_script("TERM_OK", 8, 0))),
    );
    let messages = h.drain_audit_messages();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("DENY") && m.contains("exec")),
        "expected denied audit message, got: {messages:?}"
    );

    h.shutdown().await;
}

#[tokio::test]
async fn desk02_concurrent_exec_and_pty_streams_are_isolated() {
    let h = TunnelHarness::start("desk02-concurrent", PeerPermissions::default()).await;

    #[cfg(all(
        feature = "desktop-io",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        let exec_a = h.client.exec_capture(ExecRequest {
            command: exec_script_interleaved("CONC_A", 6, 0),
            args: vec![],
            cwd: None,
        });
        let exec_b = h.client.exec_capture(ExecRequest {
            command: exec_script_interleaved("CONC_B", 5, 5),
            args: vec![],
            cwd: None,
        });
        let pty_fut = run_pty_command(&h.client, "CONC_PTY", 3);
        let (a, b, (pty_raw, pty_exit)) = tokio::join!(exec_a, exec_b, pty_fut);
        let a = a.unwrap();
        let b = b.unwrap();
        assert_eq!(a.exit_code, 0, "CONC_A exit code");
        assert_eq!(b.exit_code, 5, "CONC_B exit code");
        assert_marker_lines(&a.stdout, "CONC_A", 6);
        assert_marker_lines(&b.stdout, "CONC_B", 5);
        assert!(
            a.stderr.is_empty(),
            "unexpected CONC_A stderr: {:?}",
            a.stderr
        );
        assert!(
            b.stderr.is_empty(),
            "unexpected CONC_B stderr: {:?}",
            b.stderr
        );

        let a_text = String::from_utf8_lossy(&a.stdout);
        let b_text = String::from_utf8_lossy(&b.stdout);
        let pty_clean = strip_ansi(&pty_raw);
        assert!(!a_text.contains("CONC_B") && !a_text.contains("CONC_PTY"));
        assert!(!b_text.contains("CONC_A") && !b_text.contains("CONC_PTY"));
        assert!(
            pty_clean.contains("CONC_PTY_5"),
            "expected concurrent PTY marker in output, got: {pty_raw}"
        );
        assert_eq!(
            pty_exit,
            Some(3),
            "unexpected concurrent PTY exit status: {pty_exit:?}"
        );
        assert!(!pty_clean.contains("CONC_A") && !pty_clean.contains("CONC_B"));
    }

    #[cfg(not(all(
        feature = "desktop-io",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let (a, b) = tokio::join!(
            h.client.exec_capture(ExecRequest {
                command: exec_script_interleaved("CONC_A", 6, 0),
                args: vec![],
                cwd: None,
            }),
            h.client.exec_capture(ExecRequest {
                command: exec_script_interleaved("CONC_B", 5, 5),
                args: vec![],
                cwd: None,
            }),
        );
        let a = a.unwrap();
        let b = b.unwrap();
        assert_eq!(a.exit_code, 0);
        assert_eq!(b.exit_code, 5);
        assert_marker_lines(&a.stdout, "CONC_A", 6);
        assert_marker_lines(&b.stdout, "CONC_B", 5);
    }

    let conc_a = audit_command_summary(&exec_script_interleaved("CONC_A", 6, 0));
    let conc_b = audit_command_summary(&exec_script_interleaved("CONC_B", 5, 5));
    h.wait_for_audit("exec", true, &conc_a).await;
    h.wait_for_audit("exec", true, &conc_b).await;
    #[cfg(all(
        feature = "desktop-io",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        h.wait_for_audit("pty", true, "100x30").await;
    }
    let entries = h.audit_entries();
    assert_audit(&entries, &h.client_id, "exec", true, Some(&conc_a));
    assert_audit(&entries, &h.client_id, "exec", true, Some(&conc_b));

    h.shutdown().await;
}

// ---------------------------------------------------------------------------
// DESK-03: file transfer positive, conflict, read-only, interrupt recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desk03_file_transfer_unicode_conflicts_readonly_and_interrupt_recovery() {
    let h = TunnelHarness::start("desk03", PeerPermissions::default()).await;
    let root = h.temp.path();
    let payload: Vec<u8> = (0..400_000u32)
        .map(|i| ((i * 37 + 11) % 251) as u8)
        .collect();
    let payload_sha = sha256_hex(&payload);
    let payload_b3 = blake3_hex(&payload);

    // 1. Raw BLAKE3 push/pull with CJK + space paths and nested directory creation.
    let remote_dir = root.join("远端 目录 空格");
    let remote_raw = remote_dir.join("接收 文件 名称.bin");
    raw_push_bytes(
        &h.client_conn,
        &remote_raw.to_string_lossy(),
        &payload,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        sha256_hex(&std::fs::read(&remote_raw).unwrap()),
        payload_sha
    );
    let (pulled_raw, pulled_digest) = raw_pull_bytes(&h.client_conn, &remote_raw.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(pulled_digest, payload_b3);
    assert_eq!(pulled_raw, payload);
    let remote_raw_audit = audit_path_summary(&remote_raw.to_string_lossy());
    h.wait_for_audit("file_push", true, &remote_raw_audit).await;
    h.wait_for_audit("file_pull", true, &remote_raw_audit).await;

    // 2. Legacy SHA-256 push/pull with CJK + space paths.
    let src_file = root.join("本地 源 文件 数据.bin");
    std::fs::write(&src_file, &payload).unwrap();
    let legacy_remote = remote_dir.join("传统 文件 名称.bin");
    let legacy_push_sha = h
        .client
        .push_file_legacy(
            &src_file,
            legacy_remote.to_string_lossy().to_string(),
            false,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(legacy_push_sha, payload_sha);
    let legacy_local = root.join("传统 拉取 文件 名称.bin");
    let legacy_pull_sha = h
        .client
        .pull_file_legacy(
            legacy_remote.to_string_lossy().to_string(),
            &legacy_local,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(legacy_pull_sha, payload_sha);
    assert_eq!(std::fs::read(&legacy_local).unwrap(), payload);
    let legacy_remote_audit = audit_path_summary(&legacy_remote.to_string_lossy());
    h.wait_for_audit("file_push", true, &legacy_remote_audit)
        .await;
    h.wait_for_audit("file_pull", true, &legacy_remote_audit)
        .await;

    // 3. Conflict policy: overwrite=false keeps existing bytes; overwrite=true replaces files.
    let existing = root.join("existing.bin");
    std::fs::write(&existing, b"OLD-REMOTE").unwrap();
    let conflict = raw_push_bytes(&h.client_conn, &existing.to_string_lossy(), &payload, false)
        .await
        .unwrap_err();
    assert!(
        conflict.contains("已存在"),
        "unexpected conflict error: {conflict}"
    );
    assert_eq!(std::fs::read(&existing).unwrap(), b"OLD-REMOTE");
    h.wait_for_audit_all(
        "file_push",
        false,
        &["已存在", &audit_path_summary(&existing.to_string_lossy())],
    )
    .await;

    let legacy_conflict = h
        .client
        .push_file_legacy(
            &src_file,
            existing.to_string_lossy().to_string(),
            false,
            |_, _| {},
        )
        .await
        .unwrap_err();
    let legacy_conflict_msg = expect_tunnel_err(legacy_conflict);
    assert!(legacy_conflict_msg.contains("已存在"));
    assert_eq!(std::fs::read(&existing).unwrap(), b"OLD-REMOTE");

    raw_push_bytes(&h.client_conn, &existing.to_string_lossy(), &payload, true)
        .await
        .unwrap();
    assert_eq!(sha256_hex(&std::fs::read(&existing).unwrap()), payload_sha);

    // 4. Directories are never overwritten as files (raw, legacy, and high-level bulk negotiation).
    let remote_dir_conflict = root.join("目录 冲突");
    std::fs::create_dir_all(&remote_dir_conflict).unwrap();
    let keep_file = remote_dir_conflict.join("keep.txt");
    std::fs::write(&keep_file, b"KEEP-DIR").unwrap();
    let dir_err = raw_push_bytes(
        &h.client_conn,
        &remote_dir_conflict.to_string_lossy(),
        &payload,
        true,
    )
    .await
    .unwrap_err();
    assert!(dir_err.contains("目录"), "unexpected dir error: {dir_err}");
    let legacy_dir_err = h
        .client
        .push_file_legacy(
            &src_file,
            remote_dir_conflict.to_string_lossy().to_string(),
            true,
            |_, _| {},
        )
        .await
        .unwrap_err();
    assert!(expect_tunnel_err(legacy_dir_err).contains("目录"));
    let high_dir_err = h
        .client
        .push_file(
            &src_file,
            remote_dir_conflict.to_string_lossy().to_string(),
            true,
            |_, _| {},
        )
        .await
        .unwrap_err();
    assert!(expect_tunnel_err(high_dir_err).contains("目录"));
    assert_eq!(std::fs::read(&keep_file).unwrap(), b"KEEP-DIR");
    assert_no_part_files(&remote_dir_conflict);
    assert_no_part_files(root);

    // 5. Read-only remote file is never overwritten even with overwrite=true.
    let readonly_remote = root.join("readonly-remote.bin");
    std::fs::write(&readonly_remote, b"RO-REMOTE").unwrap();
    set_readonly(&readonly_remote, true);
    let ro_err = raw_push_bytes(
        &h.client_conn,
        &readonly_remote.to_string_lossy(),
        &payload,
        true,
    )
    .await
    .unwrap_err();
    assert!(
        ro_err.contains("只读"),
        "unexpected readonly error: {ro_err}"
    );
    assert_eq!(std::fs::read(&readonly_remote).unwrap(), b"RO-REMOTE");
    set_readonly(&readonly_remote, false);
    h.wait_for_audit_all(
        "file_push",
        false,
        &[
            "只读",
            &audit_path_summary(&readonly_remote.to_string_lossy()),
        ],
    )
    .await;

    // 6. Unwritable parent path (parent is a regular file) fails cleanly.
    let blocker = root.join("blocker-file");
    std::fs::write(&blocker, b"BLOCKER").unwrap();
    let bad_dest = blocker.join("child.bin");
    let parent_err = raw_push_bytes(&h.client_conn, &bad_dest.to_string_lossy(), &payload, true)
        .await
        .unwrap_err();
    assert!(
        parent_err.contains("创建目标目录失败"),
        "unexpected parent error: {parent_err}"
    );
    assert_eq!(std::fs::read(&blocker).unwrap(), b"BLOCKER");
    assert_no_part_files(root);

    // 7. Pull destination policy: local existing file / directory / read-only file are protected.
    let local_existing = root.join("local-existing.bin");
    std::fs::write(&local_existing, b"OLD-LOCAL").unwrap();
    let local_conflict = expect_tunnel_error(
        h.client
            .pull_file_checked(
                remote_raw.to_string_lossy().to_string(),
                &local_existing,
                false,
                |_, _| {},
            )
            .await,
    );
    assert!(
        local_conflict.contains("已存在"),
        "unexpected local conflict: {local_conflict}"
    );
    assert_eq!(std::fs::read(&local_existing).unwrap(), b"OLD-LOCAL");

    let local_overwrite = root.join("local-overwrite.bin");
    std::fs::write(&local_overwrite, b"OLD-OVERWRITE").unwrap();
    let overwrite_digest = h
        .client
        .pull_file_checked(
            remote_raw.to_string_lossy().to_string(),
            &local_overwrite,
            true,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(overwrite_digest, payload_b3);
    assert_eq!(std::fs::read(&local_overwrite).unwrap(), payload);

    let local_dir = root.join("local-dir-target");
    std::fs::create_dir_all(&local_dir).unwrap();
    let local_dir_err = expect_tunnel_error(
        h.client
            .pull_file_checked(
                remote_raw.to_string_lossy().to_string(),
                &local_dir,
                true,
                |_, _| {},
            )
            .await,
    );
    assert!(
        local_dir_err.contains("目录"),
        "unexpected local dir error: {local_dir_err}"
    );
    assert!(local_dir.is_dir());
    let direct_dir_err = expect_tunnel_error(
        h.client
            .pull_file(
                remote_raw.to_string_lossy().to_string(),
                &local_dir,
                |_, _| {},
            )
            .await,
    );
    assert!(
        direct_dir_err.contains("目录"),
        "unexpected direct pull_file dir error: {direct_dir_err}"
    );
    let direct_legacy_dir_err = expect_tunnel_error(
        h.client
            .pull_file_legacy(
                remote_raw.to_string_lossy().to_string(),
                &local_dir,
                |_, _| {},
            )
            .await,
    );
    assert!(
        direct_legacy_dir_err.contains("目录"),
        "unexpected direct pull_file_legacy dir error: {direct_legacy_dir_err}"
    );
    assert!(local_dir.is_dir());

    let local_readonly = root.join("local-readonly.bin");
    std::fs::write(&local_readonly, b"RO-LOCAL").unwrap();
    set_readonly(&local_readonly, true);
    let local_ro_err = expect_tunnel_error(
        h.client
            .pull_file_checked(
                remote_raw.to_string_lossy().to_string(),
                &local_readonly,
                true,
                |_, _| {},
            )
            .await,
    );
    assert!(
        local_ro_err.contains("只读"),
        "unexpected local readonly error: {local_ro_err}"
    );
    let direct_ro_err = expect_tunnel_error(
        h.client
            .pull_file(
                remote_raw.to_string_lossy().to_string(),
                &local_readonly,
                |_, _| {},
            )
            .await,
    );
    assert!(
        direct_ro_err.contains("只读"),
        "unexpected direct pull_file readonly error: {direct_ro_err}"
    );
    let direct_legacy_ro_err = expect_tunnel_error(
        h.client
            .pull_file_legacy(
                remote_raw.to_string_lossy().to_string(),
                &local_readonly,
                |_, _| {},
            )
            .await,
    );
    assert!(
        direct_legacy_ro_err.contains("只读"),
        "unexpected direct pull_file_legacy readonly error: {direct_legacy_ro_err}"
    );
    assert_eq!(std::fs::read(&local_readonly).unwrap(), b"RO-LOCAL");
    set_readonly(&local_readonly, false);

    // 8. Pull failure paths preserve existing local data and never leave .part files.
    let missing_remote = root.join("missing-remote.bin");
    let missing_raw_err = raw_pull_bytes(&h.client_conn, &missing_remote.to_string_lossy())
        .await
        .unwrap_err();
    assert!(
        missing_raw_err.contains("失败"),
        "unexpected missing error: {missing_raw_err}"
    );
    let missing_legacy_err = expect_tunnel_error(
        h.client
            .pull_file_legacy(
                missing_remote.to_string_lossy().to_string(),
                &local_existing,
                |_, _| {},
            )
            .await,
    );
    assert!(
        missing_legacy_err.contains("失败"),
        "unexpected legacy error: {missing_legacy_err}"
    );
    assert_eq!(std::fs::read(&local_existing).unwrap(), b"OLD-LOCAL");

    let dir_pull_err = raw_pull_bytes(&h.client_conn, &remote_dir_conflict.to_string_lossy())
        .await
        .unwrap_err();
    assert!(
        dir_pull_err.contains("不是普通文件"),
        "unexpected remote dir pull error: {dir_pull_err}"
    );
    h.wait_for_audit_all(
        "file_pull",
        false,
        &[
            "不是普通文件",
            &audit_path_summary(&remote_dir_conflict.to_string_lossy()),
        ],
    )
    .await;
    assert_no_part_files(root);

    // 9. Interrupted raw push (early EOF) cleans .part and preserves existing target; retry works.
    let target = root.join("resume-target.bin");
    std::fs::write(&target, b"OLD-TARGET").unwrap();
    let (mut send, mut recv) =
        open_raw_push_ack(&h.client_conn, &target.to_string_lossy(), 64 * 1024, true).await;
    send.write_all(&vec![0x33u8; 1024]).await.unwrap();
    let _ = send.finish();
    let done: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .unwrap();
    let done = done.expect("missing final push response");
    assert!(!done.ok);
    assert!(
        done.error.unwrap_or_default().contains("closed early"),
        "expected early EOF error"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"OLD-TARGET");
    assert_no_part_files(root);

    // Digest mismatch also cleans .part and preserves the existing target.
    let (mut send, mut recv) = open_raw_push_ack(
        &h.client_conn,
        &target.to_string_lossy(),
        payload.len() as u64,
        true,
    )
    .await;
    send.write_all(&payload).await.unwrap();
    send.write_all(&[0u8; 32]).await.unwrap();
    let _ = send.finish();
    let done: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .unwrap();
    let done = done.expect("missing digest mismatch response");
    assert!(!done.ok);
    assert!(
        done.error.unwrap_or_default().contains("校验不一致"),
        "expected digest mismatch error"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"OLD-TARGET");
    assert_no_part_files(root);

    // Legacy Abort frame cleans .part and preserves the existing target.
    let (mut send, mut recv) = h.client_conn.open_raw_bi().await.unwrap();
    send.write_all(&[TunnelStreamKind::FilePush as u8])
        .await
        .unwrap();
    write_framed_message(
        &mut send,
        &FilePushRequest {
            remote_path: target.to_string_lossy().to_string(),
            size_bytes: payload.len() as u64,
            overwrite: true,
        },
    )
    .await
    .unwrap();
    let ack: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .unwrap();
    assert!(ack.unwrap().ok);
    write_framed_message(
        &mut send,
        &FileStreamFrame::Chunk(b"partial-legacy".to_vec()),
    )
    .await
    .unwrap();
    write_framed_message(
        &mut send,
        &FileStreamFrame::Abort {
            error: "simulated client abort".into(),
        },
    )
    .await
    .unwrap();
    let _ = send.finish();
    let done: Option<TunnelStatusResponse> = read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
        .await
        .unwrap();
    let done = done.expect("missing abort response");
    assert!(!done.ok);
    assert!(done.error.unwrap_or_default().contains("中止"));
    assert_eq!(std::fs::read(&target).unwrap(), b"OLD-TARGET");
    assert_no_part_files(root);

    // Abrupt connection drop mid-transfer cleans .part on the host side.
    let drop_target = root.join("drop-target.bin");
    let drop_conn = h
        .client_ep
        .connect_tunnel(h.host_ep.endpoint_addr())
        .await
        .unwrap();
    let (mut drop_send, drop_recv) = open_raw_push_ack(
        &drop_conn,
        &drop_target.to_string_lossy(),
        1024 * 1024,
        false,
    )
    .await;
    drop_send.write_all(&vec![0x5Au8; 4096]).await.unwrap();
    drop_conn.close(0, b"simulated network drop");
    drop(drop_send);
    drop(drop_recv);
    wait_until(5_000, || !drop_target.exists() && !has_part_files(root)).await;

    // Re-initiating the transfer after cleanup succeeds with verified content.
    raw_push_bytes(
        &h.client_conn,
        &drop_target.to_string_lossy(),
        &payload,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        sha256_hex(&std::fs::read(&drop_target).unwrap()),
        payload_sha
    );
    assert_no_part_files(root);

    // Legacy 0x07 abrupt connection drop also cleans .part, preserves the existing target,
    // and allows a later retry to succeed.
    let legacy_drop_target = root.join("legacy-drop-target.bin");
    std::fs::write(&legacy_drop_target, b"OLD-LEGACY").unwrap();
    let legacy_drop_conn = h
        .client_ep
        .connect_tunnel(h.host_ep.endpoint_addr())
        .await
        .unwrap();
    let (mut legacy_send, mut legacy_recv) = legacy_drop_conn.open_raw_bi().await.unwrap();
    legacy_send
        .write_all(&[TunnelStreamKind::FilePush as u8])
        .await
        .unwrap();
    write_framed_message(
        &mut legacy_send,
        &FilePushRequest {
            remote_path: legacy_drop_target.to_string_lossy().to_string(),
            size_bytes: 1024 * 1024,
            overwrite: true,
        },
    )
    .await
    .unwrap();
    let legacy_ack: Option<TunnelStatusResponse> =
        read_framed_message(&mut legacy_recv, MAX_TUNNEL_FRAME_BYTES)
            .await
            .unwrap();
    assert!(
        legacy_ack.expect("missing legacy push ack").ok,
        "legacy push ack must be ok"
    );
    write_framed_message(
        &mut legacy_send,
        &FileStreamFrame::Chunk(vec![0x6Bu8; 4096]),
    )
    .await
    .unwrap();
    legacy_drop_conn.close(0, b"simulated legacy network drop");
    drop(legacy_send);
    drop(legacy_recv);
    wait_until(5_000, || !has_part_files(root)).await;
    assert_eq!(std::fs::read(&legacy_drop_target).unwrap(), b"OLD-LEGACY");
    let legacy_retry_sha = h
        .client
        .push_file_legacy(
            &src_file,
            legacy_drop_target.to_string_lossy().to_string(),
            true,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(legacy_retry_sha, payload_sha);
    assert_eq!(std::fs::read(&legacy_drop_target).unwrap(), payload);
    assert_no_part_files(root);

    let entries = h.audit_entries();
    assert_audit(
        &entries,
        &h.client_id,
        "file_push",
        true,
        Some(&remote_raw_audit),
    );
    assert_audit(
        &entries,
        &h.client_id,
        "file_pull",
        true,
        Some(&remote_raw_audit),
    );
    assert_audit(
        &entries,
        &h.client_id,
        "file_push",
        true,
        Some(&legacy_remote_audit),
    );
    assert_audit(
        &entries,
        &h.client_id,
        "file_pull",
        true,
        Some(&legacy_remote_audit),
    );
    assert_audit_all(
        &entries,
        &h.client_id,
        "file_push",
        false,
        &["已存在", &audit_path_summary(&existing.to_string_lossy())],
    );
    assert_audit_all(
        &entries,
        &h.client_id,
        "file_push",
        false,
        &[
            "目录",
            &audit_path_summary(&remote_dir_conflict.to_string_lossy()),
        ],
    );
    assert_audit_all(
        &entries,
        &h.client_id,
        "file_push",
        false,
        &[
            "只读",
            &audit_path_summary(&readonly_remote.to_string_lossy()),
        ],
    );
    assert!(
        entries.iter().all(|entry| {
            let detail = &entry.detail;
            !detail.contains("接收 文件 名称.bin")
                && !detail.contains("传统 文件 名称.bin")
                && !detail.contains("readonly-remote.bin")
        }),
        "structured file audit details must stay path-redacted: {entries:#?}"
    );

    h.shutdown().await;
}

// ---------------------------------------------------------------------------
// DESK-03: per-peer file permission enforcement across all tunnel file paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desk03_peer_file_permissions_block_all_file_paths_and_audit_denials() {
    let h = TunnelHarness::start("desk03-perm", PeerPermissions::view_only()).await;
    let root = h.temp.path();
    let src_file = root.join("src.bin");
    std::fs::write(&src_file, b"PERMISSION-SOURCE-BYTES").unwrap();
    let remote_existing = root.join("remote-existing.bin");
    std::fs::write(&remote_existing, b"REMOTE-EXISTING").unwrap();
    let remote_existing_str = remote_existing.to_string_lossy().to_string();

    // 1. Exec still works when only file transfer is denied? view_only denies both; first prove
    //    all file paths are refused without creating destinations.
    let push_dest = root.join("denied-push.bin");
    let push_dest_str = push_dest.to_string_lossy().to_string();
    let raw_push_err = raw_push_bytes(&h.client_conn, &push_dest_str, b"DATA", false)
        .await
        .unwrap_err();
    assert!(
        raw_push_err.contains("权限"),
        "unexpected raw push error: {raw_push_err}"
    );
    assert!(!push_dest.exists());

    let legacy_push_err = expect_permission_denied(
        h.client
            .push_file_legacy(&src_file, push_dest_str.clone(), false, |_, _| {})
            .await,
    );
    assert!(legacy_push_err.contains("权限"));
    assert!(!push_dest.exists());

    let high_push_err = expect_permission_denied(
        h.client
            .push_file(&src_file, push_dest_str.clone(), false, |_, _| {})
            .await,
    );
    assert!(high_push_err.contains("权限"));
    assert!(!push_dest.exists());

    let raw_pull_err = raw_pull_bytes(&h.client_conn, &remote_existing.to_string_lossy())
        .await
        .unwrap_err();
    assert!(
        raw_pull_err.contains("权限"),
        "unexpected raw pull error: {raw_pull_err}"
    );

    let local_legacy = root.join("denied-pull-legacy.bin");
    let legacy_pull_err = expect_permission_denied(
        h.client
            .pull_file_legacy(
                remote_existing.to_string_lossy().to_string(),
                &local_legacy,
                |_, _| {},
            )
            .await,
    );
    assert!(legacy_pull_err.contains("权限"));
    assert!(!local_legacy.exists());

    let local_high = root.join("denied-pull-high.bin");
    let high_pull_err = expect_permission_denied(
        h.client
            .pull_file_checked(
                remote_existing.to_string_lossy().to_string(),
                &local_high,
                false,
                |_, _| {},
            )
            .await,
    );
    assert!(high_pull_err.contains("权限"));
    assert!(!local_high.exists());

    // 2. Direct bulk negotiation for both directions is refused before any hub is initialized.
    for (purpose, action, audit_path) in [
        (
            BulkChannelPurpose::FilePush {
                remote_path: push_dest_str.clone(),
                size_bytes: 4,
                overwrite: false,
                hash_alg: FileHashAlg::Blake3,
            },
            "file_push",
            push_dest_str.clone(),
        ),
        (
            BulkChannelPurpose::FilePull {
                remote_path: remote_existing_str.clone(),
                preferred_hash: FileHashAlg::Blake3,
            },
            "file_pull",
            remote_existing_str.clone(),
        ),
    ] {
        let (mut send, mut recv) = h.client_conn.open_raw_bi().await.unwrap();
        send.write_all(&[TunnelStreamKind::BulkChannelNegotiate as u8])
            .await
            .unwrap();
        write_framed_message(&mut send, &BulkChannelRequest { purpose })
            .await
            .unwrap();
        let offer: Option<BulkChannelOffer> =
            read_framed_message(&mut recv, MAX_TUNNEL_FRAME_BYTES)
                .await
                .unwrap();
        let offer = offer.expect("missing bulk offer");
        assert!(!offer.ok, "bulk negotiation must be denied");
        assert!(
            offer.error.unwrap_or_default().contains("权限"),
            "bulk denial must carry permission error"
        );
        h.wait_for_audit_all(
            action,
            false,
            &["channel=bulk", "权限", &audit_path_summary(&audit_path)],
        )
        .await;
    }
    assert!(!push_dest.exists());
    assert_no_part_files(root);

    let entries = h.audit_entries();
    let client_tag = audit_peer_tag(&h.client_id);
    let push_audit = audit_path_summary(&push_dest_str);
    let pull_audit = audit_path_summary(&remote_existing_str);
    let push_denials = entries
        .iter()
        .filter(|entry| {
            entry.peer_id == client_tag
                && entry.action == "file_push"
                && !entry.allowed
                && entry.detail.contains(&push_audit)
                && entry.detail.contains("权限")
        })
        .count();
    let pull_denials = entries
        .iter()
        .filter(|entry| {
            entry.peer_id == client_tag
                && entry.action == "file_pull"
                && !entry.allowed
                && entry.detail.contains(&pull_audit)
                && entry.detail.contains("权限")
        })
        .count();
    assert!(
        push_denials >= 4,
        "expected raw/legacy/high/bulk push denials audited, got {push_denials}: {entries:#?}"
    );
    assert!(
        pull_denials >= 4,
        "expected raw/legacy/high/bulk pull denials audited, got {pull_denials}: {entries:#?}"
    );
    assert_audit_all(
        &entries,
        &h.client_id,
        "file_push",
        false,
        &[&push_audit, "channel=bulk", "权限"],
    );
    assert_audit_all(
        &entries,
        &h.client_id,
        "file_pull",
        false,
        &[&pull_audit, "channel=bulk", "权限"],
    );

    // 3. Granting file_transfer alone restores file paths (terminal remains denied), and revoking
    //    it again blocks overwrite without touching existing bytes.
    h.set_permissions(PeerPermissions {
        file_transfer: true,
        remote_terminal: false,
        ..Default::default()
    });
    raw_push_bytes(&h.client_conn, &push_dest_str, b"DATA", false)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&push_dest).unwrap(), b"DATA");
    let (pulled, digest) = raw_pull_bytes(&h.client_conn, &remote_existing.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(pulled, b"REMOTE-EXISTING");
    assert_eq!(digest, blake3_hex(b"REMOTE-EXISTING"));

    let exec_err = expect_permission_denied(
        h.client
            .exec_capture(ExecRequest {
                command: "echo should-be-denied".into(),
                args: vec![],
                cwd: None,
            })
            .await,
    );
    assert!(exec_err.contains("权限"));

    h.set_permissions(PeerPermissions {
        file_transfer: false,
        remote_terminal: true,
        ..Default::default()
    });
    let revoke_err = raw_push_bytes(&h.client_conn, &push_dest_str, b"NEW-DATA", true)
        .await
        .unwrap_err();
    assert!(
        revoke_err.contains("权限"),
        "unexpected revoke error: {revoke_err}"
    );
    assert_eq!(std::fs::read(&push_dest).unwrap(), b"DATA");
    h.wait_for_audit_all("file_push", false, &[&push_audit, "权限"])
        .await;

    h.shutdown().await;
}

#[tokio::test]
async fn desk03_stream_gate_denies_unregistered_and_expired_peers_with_audit() {
    for (tag, expected_detail, expired) in [
        (
            "desk-gate-unregistered",
            "exec: peer is not in the authorized peer list",
            false,
        ),
        (
            "desk-gate-expired",
            "exec: peer authorization has expired",
            true,
        ),
    ] {
        let h = if expired {
            TunnelHarness::start_with_acl(tag, |client_id| {
                let mut acl = PeerAcl::default();
                acl.insert(client_id, PeerPermissions::default(), Some(1));
                acl
            })
            .await
        } else {
            TunnelHarness::start_with_acl(tag, |_| PeerAcl::default()).await
        };

        let (mut send, mut recv) = h.client_conn.open_raw_bi().await.unwrap();
        send.write_all(&[TunnelStreamKind::Exec as u8])
            .await
            .unwrap();
        let mut buf = Vec::new();
        match tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(&mut buf)).await {
            Ok(Ok(_)) => assert!(
                buf.is_empty(),
                "denied stream must carry no payload: {buf:?}"
            ),
            Ok(Err(_)) => {}
            Err(_) => panic!("denied stream was not closed by the host"),
        }

        h.wait_for_audit("stream_access_denied", false, expected_detail)
            .await;
        let entries = h.audit_entries();
        assert_audit(
            &entries,
            &h.client_id,
            "stream_access_denied",
            false,
            Some(expected_detail),
        );
        h.shutdown().await;
    }
}

#[tokio::test]
async fn desk03_bulk_tcp_forward_permissions_are_independent_of_file_transfer() {
    let h = TunnelHarness::start("desk03-bulk-forward", PeerPermissions::default()).await;
    let root = h.temp.path();
    let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target_listener.local_addr().unwrap().port();
    let src_file = root.join("src.bin");
    std::fs::write(&src_file, b"BULK-FILE-PAYLOAD").unwrap();
    let denied_push = root.join("denied-bulk-push.bin");

    // 1. allow_file_transfer=false + allow_port_forward=true: TcpForward must pass the
    //    file-transfer gate and proceed to connect the target.
    {
        let mut caps = h.caps.write().unwrap();
        caps.allow_file_transfer = false;
        caps.allow_port_forward = true;
    }
    let offer = bulk_negotiate(
        &h.client_conn,
        BulkChannelPurpose::TcpForward {
            target_host: "127.0.0.1".into(),
            target_port,
        },
    )
    .await
    .unwrap();
    assert!(
        offer.ok,
        "TcpForward must not be blocked by allow_file_transfer=false; error={:?}",
        offer.error
    );

    // 2. Peer port_forward=false denies bulk TcpForward with a bulk-channel audit detail.
    h.set_permissions(PeerPermissions {
        port_forward: false,
        ..Default::default()
    });
    let offer = bulk_negotiate(
        &h.client_conn,
        BulkChannelPurpose::TcpForward {
            target_host: "127.0.0.1".into(),
            target_port,
        },
    )
    .await
    .unwrap();
    assert!(!offer.ok, "peer port_forward=false must deny TcpForward");
    let err = offer.error.unwrap_or_default();
    assert!(err.contains("权限"), "unexpected TcpForward denial: {err}");
    h.wait_for_audit_all("port_forward", false, &["channel=bulk", "权限"])
        .await;

    // 2b. Direct TcpForward stream also enforces peer port_forward=false.
    let (mut direct_send, mut direct_recv) = h.client_conn.open_raw_bi().await.unwrap();
    direct_send
        .write_all(&[TunnelStreamKind::TcpForward as u8])
        .await
        .unwrap();
    write_framed_message(
        &mut direct_send,
        &TcpForwardRequest {
            target_host: "127.0.0.1".into(),
            target_port,
        },
    )
    .await
    .unwrap();
    let direct_resp: Option<TunnelStatusResponse> =
        read_framed_message(&mut direct_recv, MAX_TUNNEL_FRAME_BYTES)
            .await
            .unwrap();
    let direct_resp = direct_resp.expect("missing direct TcpForward response");
    assert!(!direct_resp.ok, "direct TcpForward must be denied");
    assert!(
        direct_resp.error.unwrap_or_default().contains("权限"),
        "direct TcpForward denial must carry permission error"
    );
    h.wait_for_audit(
        "port_forward",
        false,
        "denied by host policy or peer ACL: 权限不足",
    )
    .await;

    // 3. Host allow_port_forward=false also denies TcpForward with default peer permissions.
    h.set_permissions(PeerPermissions::default());
    h.caps.write().unwrap().allow_port_forward = false;
    let offer = bulk_negotiate(
        &h.client_conn,
        BulkChannelPurpose::TcpForward {
            target_host: "127.0.0.1".into(),
            target_port,
        },
    )
    .await
    .unwrap();
    assert!(!offer.ok, "allow_port_forward=false must deny TcpForward");
    assert!(
        offer.error.unwrap_or_default().contains("端口"),
        "host port-forward denial must mention port forwarding"
    );
    h.wait_for_audit_all("port_forward", false, &["channel=bulk", "端口"])
        .await;

    // 4. FilePush/FilePull remain blocked when allow_file_transfer=false, without side effects.
    h.caps.write().unwrap().allow_port_forward = true;
    for (purpose, action, audit_path) in [
        (
            BulkChannelPurpose::FilePush {
                remote_path: denied_push.to_string_lossy().to_string(),
                size_bytes: 4,
                overwrite: false,
                hash_alg: FileHashAlg::Blake3,
            },
            "file_push",
            denied_push.to_string_lossy().to_string(),
        ),
        (
            BulkChannelPurpose::FilePull {
                remote_path: src_file.to_string_lossy().to_string(),
                preferred_hash: FileHashAlg::Blake3,
            },
            "file_pull",
            src_file.to_string_lossy().to_string(),
        ),
    ] {
        let offer = bulk_negotiate(&h.client_conn, purpose).await.unwrap();
        assert!(
            !offer.ok,
            "{action} must be denied when file transfer is off"
        );
        let err = offer.error.unwrap_or_default();
        assert!(
            err.contains("文件传输"),
            "unexpected {action} denial: {err}"
        );
        h.wait_for_audit_all(
            action,
            false,
            &["channel=bulk", "文件传输", &audit_path_summary(&audit_path)],
        )
        .await;
    }
    assert!(!denied_push.exists());
    assert_no_part_files(root);
    drop(target_listener);
    h.shutdown().await;
}

// ---------------------------------------------------------------------------
// DESK-04: multi-session desktop + tunnel isolation with synthetic media/input
// ---------------------------------------------------------------------------

struct DesktopShared {
    conns: Mutex<HashMap<String, AetherConnection>>,
    control_events: Mutex<Vec<(String, u64)>>,
    input_events: Mutex<Vec<(String, ReliableInputEvent)>>,
    pointer_events: Mutex<Vec<(String, f32, f32)>>,
    connected_tx: mpsc::UnboundedSender<String>,
    disconnected_tx: mpsc::UnboundedSender<String>,
}

fn host_media_caps() -> HostMediaCapabilities {
    HostMediaCapabilities {
        supported_codecs: vec![VideoCodec::Hevc],
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit8],
        supports_still_rgb_refinement: true,
    }
}

fn viewer_caps() -> ClientCapabilities {
    ClientCapabilities {
        protocol_version: PROTOCOL_VERSION,
        os: OsKind::Windows,
        app_version: "test".to_string(),
        supported_codecs: vec![VideoCodec::Hevc],
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit8],
        supports_still_rgb_refinement: true,
        max_width: 1920,
        max_height: 1080,
        max_fps: 60,
    }
}

fn synthetic_display() -> DisplayDescriptor {
    DisplayDescriptor {
        display_id: 0,
        name: "Synthetic 1080p".to_string(),
        width: 1920,
        height: 1080,
        scale_factor_milli: 1000,
        refresh_hz: 60,
        is_virtual: true,
        is_primary: true,
    }
}

async fn run_synthetic_desktop_host(
    conn: AetherConnection,
    host_cfg: HostConfig,
    shared: Arc<DesktopShared>,
) {
    let session = match host_perform_handshake(
        &conn,
        &host_cfg,
        &host_media_caps(),
        vec![synthetic_display()],
        None,
    )
    .await
    {
        Ok(session) => session,
        Err(_) => return,
    };

    let label = session.client_device_name.clone();
    let peer_id = conn.remote_id().to_string();
    shared
        .conns
        .lock()
        .unwrap()
        .insert(label.clone(), conn.clone());
    let _ = shared.connected_tx.send(label.clone());

    let (mut ctrl_send, mut ctrl_recv) = session.control.split();
    let shared_ctrl = Arc::clone(&shared);
    let label_ctrl = label.clone();
    let peer_ctrl = peer_id;
    let mut control_task = tokio::spawn(async move {
        while let Ok(Some(msg)) = ctrl_recv.recv().await {
            if let ControlMessage::Heartbeat { unix_ms } = msg {
                shared_ctrl
                    .control_events
                    .lock()
                    .unwrap()
                    .push((label_ctrl.clone(), unix_ms));
                let notice = ControlMessage::HostNotice {
                    level: 0,
                    message: format!("ack:{label_ctrl}:{peer_ctrl}:{unix_ms}"),
                };
                let _ = ctrl_send.send(&notice).await;
            }
        }
    });

    let conn_uni = conn.clone();
    let shared_uni = Arc::clone(&shared);
    let label_uni = label.clone();
    let uni_task = tokio::spawn(async move {
        while let Ok(channel) = conn_uni.accept_uni_channel().await {
            if let IncomingUniChannel::ReliableInput(mut rx) = channel {
                let shared_rx = Arc::clone(&shared_uni);
                let label_rx = label_uni.clone();
                tokio::spawn(async move {
                    while let Ok(Some(event)) = rx.recv().await {
                        shared_rx
                            .input_events
                            .lock()
                            .unwrap()
                            .push((label_rx.clone(), event));
                    }
                });
            }
        }
    });

    let conn_dg = conn.clone();
    let shared_dg = Arc::clone(&shared);
    let label_dg = label.clone();
    let dg_task = tokio::spawn(async move {
        while let Ok(raw) = conn_dg.read_datagram().await {
            let Ok((header, _)) = DatagramHeader::decode(raw.clone()) else {
                continue;
            };
            match header.kind {
                DatagramKind::PointerMove => {
                    if let Ok((_, pointer)) = decode_datagram_payload::<PointerMoveDatagram>(raw) {
                        shared_dg.pointer_events.lock().unwrap().push((
                            label_dg.clone(),
                            pointer.point.x,
                            pointer.point.y,
                        ));
                    }
                }
                DatagramKind::PingProbe => {
                    if let Ok((_, probe)) = decode_datagram_payload::<PingProbePayload>(raw) {
                        if !probe.is_reply {
                            let reply = PingProbePayload {
                                probe_id: probe.probe_id,
                                is_reply: true,
                                sender_timestamp_us: 42,
                                echoed_timestamp_us: probe.sender_timestamp_us,
                            };
                            let _ = conn_dg.send_ping_probe(9, 42, &reply);
                        }
                    }
                }
                _ => {}
            }
        }
    });

    tokio::select! {
        _ = &mut control_task => {}
        _ = conn.closed() => {}
    }
    control_task.abort();
    uni_task.abort();
    dg_task.abort();
    shared.conns.lock().unwrap().remove(&label);
    let _ = shared.disconnected_tx.send(label);
}

type FrameLog = Arc<Mutex<Vec<(u32, Vec<u8>)>>>;

struct ViewerDesktop {
    conn: AetherConnection,
    control: ControlChannel,
    frames: FrameLog,
    frames_task: tokio::task::JoinHandle<()>,
    host_name: String,
    host_id: EndpointId,
    negotiated_features: u64,
}

async fn connect_viewer_desktop(
    viewer_ep: &AetherEndpoint,
    host_ep: &AetherEndpoint,
    device_name: &str,
) -> ViewerDesktop {
    let conn = viewer_ep.connect(host_ep.endpoint_addr()).await.unwrap();
    let cfg = ViewerConfig {
        device_name: device_name.to_string(),
        transport: TransportConfig::loopback(),
        ..Default::default()
    };
    let session = viewer_perform_handshake(&conn, &cfg, viewer_caps(), None)
        .await
        .unwrap();
    let frames: FrameLog = Arc::new(Mutex::new(Vec::new()));
    let conn_rx = conn.clone();
    let frames_rx = Arc::clone(&frames);
    let frames_task = tokio::spawn(async move {
        loop {
            match conn_rx.accept_uni_channel().await {
                Ok(IncomingUniChannel::VideoFrame { header, payload }) => {
                    frames_rx
                        .lock()
                        .unwrap()
                        .push((header.frame_id, payload.to_vec()));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    ViewerDesktop {
        conn,
        control: session.control,
        frames,
        frames_task,
        host_name: session.host_name,
        host_id: session.host_id,
        negotiated_features: session.negotiated_features,
    }
}

async fn send_synthetic_frame(
    sender: &mut DualTrackVideoSender,
    frame_id: u32,
    payload: &[u8],
    is_keyframe: bool,
) {
    let timestamp_us = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    let descriptor = FecFrameDescriptor {
        frame_id,
        display_id: 0,
        codec: VideoCodec::Hevc,
        chroma: ChromaSubsampling::Yuv420,
        bit_depth: BitDepth::Bit8,
        is_keyframe,
        timestamp_us,
    };
    let report = sender
        .send_frame(
            VideoDeliveryMode::RelayCancellableStream,
            descriptor,
            1_000,
            payload,
            0.0,
        )
        .await
        .expect("send synthetic frame");
    assert_eq!(report.datagrams_sent, 0);
}

fn sorted_frames(frames: &FrameLog) -> Vec<(u32, Vec<u8>)> {
    let mut out = frames.lock().unwrap().clone();
    out.sort_by_key(|(frame_id, _)| *frame_id);
    out
}

async fn read_ping_reply(conn: &AetherConnection) -> PingProbePayload {
    let raw = tokio::time::timeout(Duration::from_secs(5), conn.read_datagram())
        .await
        .expect("timed out waiting for ping reply")
        .unwrap();
    let (header, probe): (DatagramHeader, PingProbePayload) = decode_datagram_payload(raw).unwrap();
    assert_eq!(header.kind, DatagramKind::PingProbe);
    probe
}

#[tokio::test]
async fn desk04_dual_sessions_frames_control_input_and_tunnel_are_isolated() {
    let temp = TempDir::new("desk04");
    let root = temp.path();
    let audit_path = temp.join("desk04-audit.jsonl");

    let viewer_a_key = SecretKey::generate();
    let viewer_a_id = viewer_a_key.public();
    let viewer_b_key = SecretKey::generate();
    let viewer_b_id = viewer_b_key.public();

    let mut host_transport = TransportConfig::loopback();
    host_transport
        .allowed_peer_ids
        .push(viewer_a_id.to_string());
    host_transport
        .allowed_peer_ids
        .push(viewer_b_id.to_string());
    let host_ep = AetherEndpoint::bind(host_transport.clone(), None)
        .await
        .unwrap();
    let viewer_a_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_a_key))
        .await
        .unwrap();
    let viewer_b_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_b_key))
        .await
        .unwrap();

    let host_cfg = HostConfig {
        device_name: "desk04-host".to_string(),
        transport: host_transport,
        ..Default::default()
    };

    // Tunnel host context: viewer A denied file transfer, viewer B allowed by default.
    let tunnel_caps = Arc::new(RwLock::new(TunnelCapabilities::default()));
    let mut peer_acl = PeerAcl::default();
    peer_acl.insert(
        &viewer_a_id.to_string(),
        PeerPermissions {
            file_transfer: false,
            ..Default::default()
        },
        None,
    );
    peer_acl.insert(&viewer_b_id.to_string(), PeerPermissions::default(), None);
    let tunnel_ctx = TunnelHostContext::new("desk04-host", Arc::clone(&tunnel_caps), None)
        .with_audit_logger(AuditLogger::new(audit_path.clone()))
        .with_peer_acl(Arc::new(RwLock::new(peer_acl)));

    let (connected_tx, mut connected_rx) = mpsc::unbounded_channel();
    let (disconnected_tx, mut disconnected_rx) = mpsc::unbounded_channel();
    let shared = Arc::new(DesktopShared {
        conns: Mutex::new(HashMap::new()),
        control_events: Mutex::new(Vec::new()),
        input_events: Mutex::new(Vec::new()),
        pointer_events: Mutex::new(Vec::new()),
        connected_tx,
        disconnected_tx,
    });

    let host_ep_bg = host_ep.clone();
    let host_cfg_bg = host_cfg.clone();
    let shared_bg = Arc::clone(&shared);
    let tunnel_ctx_bg = tunnel_ctx.clone();
    let host_task = tokio::spawn(async move {
        while let Ok(conn) = host_ep_bg.accept_authorized().await {
            if conn.is_tunnel() {
                let ctx = tunnel_ctx_bg.clone();
                tokio::spawn(async move { serve_tunnel_connection(conn, ctx).await });
            } else {
                let shared_conn = Arc::clone(&shared_bg);
                let cfg = host_cfg_bg.clone();
                tokio::spawn(
                    async move { run_synthetic_desktop_host(conn, cfg, shared_conn).await },
                );
            }
        }
    });

    // 1. Two concurrent desktop sessions complete handshake with distinct identities.
    let (desktop_a, desktop_b) = tokio::join!(
        connect_viewer_desktop(&viewer_a_ep, &host_ep, "viewer-alpha"),
        connect_viewer_desktop(&viewer_b_ep, &host_ep, "viewer-beta"),
    );
    let mut connected = Vec::new();
    for _ in 0..2 {
        connected.push(
            tokio::time::timeout(Duration::from_secs(5), connected_rx.recv())
                .await
                .expect("timed out waiting for desktop handshake")
                .unwrap(),
        );
    }
    connected.sort();
    assert_eq!(connected, vec!["viewer-alpha", "viewer-beta"]);
    for desktop in [&desktop_a, &desktop_b] {
        assert_eq!(desktop.host_name, "desk04-host");
        assert_eq!(desktop.host_id, host_ep.endpoint_id());
        assert_eq!(desktop.conn.remote_id(), host_ep.endpoint_id());
        assert_ne!(desktop.negotiated_features & features::HOST_NOTICE, 0);
        assert_ne!(desktop.negotiated_features & features::INPUT_MODE, 0);
    }
    let host_conn_a = shared
        .conns
        .lock()
        .unwrap()
        .get("viewer-alpha")
        .unwrap()
        .clone();
    let host_conn_b = shared
        .conns
        .lock()
        .unwrap()
        .get("viewer-beta")
        .unwrap()
        .clone();
    let mut video_tx_a = host_conn_a.video_sender();
    let mut video_tx_b = host_conn_b.video_sender();

    // 2. Synthetic video frames sent concurrently to both sessions never cross.
    // A newer keyframe cancels the previous MoQ stream, so send keyframes first, wait for
    // delivery, then follow with non-keyframes on both sessions.
    tokio::join!(
        async {
            send_synthetic_frame(&mut video_tx_a, 101, b"FRAME-ALPHA-1", true).await;
        },
        async {
            send_synthetic_frame(&mut video_tx_b, 201, b"FRAME-BETA-1", true).await;
        }
    );
    wait_until(5_000, || {
        !desktop_a.frames.lock().unwrap().is_empty() && !desktop_b.frames.lock().unwrap().is_empty()
    })
    .await;
    tokio::join!(
        async {
            send_synthetic_frame(&mut video_tx_a, 102, b"FRAME-ALPHA-2", false).await;
        },
        async {
            send_synthetic_frame(&mut video_tx_b, 202, b"FRAME-BETA-2", false).await;
        }
    );
    wait_until(5_000, || {
        desktop_a.frames.lock().unwrap().len() >= 2 && desktop_b.frames.lock().unwrap().len() >= 2
    })
    .await;
    assert_eq!(
        sorted_frames(&desktop_a.frames),
        vec![
            (101u32, b"FRAME-ALPHA-1".to_vec()),
            (102u32, b"FRAME-ALPHA-2".to_vec()),
        ]
    );
    assert_eq!(
        sorted_frames(&desktop_b.frames),
        vec![
            (201u32, b"FRAME-BETA-1".to_vec()),
            (202u32, b"FRAME-BETA-2".to_vec()),
        ]
    );

    // 3. Control heartbeats receive acks carrying each session's own label + full peer id.
    let mut ctrl_a = desktop_a.control;
    let mut ctrl_b = desktop_b.control;
    ctrl_a
        .send(&ControlMessage::Heartbeat { unix_ms: 1111 })
        .await
        .unwrap();
    ctrl_b
        .send(&ControlMessage::Heartbeat { unix_ms: 2222 })
        .await
        .unwrap();
    let ack_a = tokio::time::timeout(Duration::from_secs(5), ctrl_a.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ack_b = tokio::time::timeout(Duration::from_secs(5), ctrl_b.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ControlMessage::HostNotice { message: msg_a, .. } = ack_a else {
        panic!("expected HostNotice ack for viewer-alpha");
    };
    let ControlMessage::HostNotice { message: msg_b, .. } = ack_b else {
        panic!("expected HostNotice ack for viewer-beta");
    };
    assert_eq!(
        msg_a,
        format!("ack:viewer-alpha:{}:1111", viewer_a_ep.endpoint_id())
    );
    assert_eq!(
        msg_b,
        format!("ack:viewer-beta:{}:2222", viewer_b_ep.endpoint_id())
    );
    wait_until(5_000, || shared.control_events.lock().unwrap().len() >= 2).await;
    let control_events = shared.control_events.lock().unwrap().clone();
    assert_eq!(control_events.len(), 2);
    assert!(control_events.contains(&("viewer-alpha".to_string(), 1111u64)));
    assert!(control_events.contains(&("viewer-beta".to_string(), 2222u64)));

    // 4. Fake reliable input + pointer datagrams + ping probes stay on their own sessions.
    let mut input_a = desktop_a.conn.open_reliable_input_stream().await.unwrap();
    let mut input_b = desktop_b.conn.open_reliable_input_stream().await.unwrap();
    input_a
        .send(&ReliableInputEvent::Key {
            hid_usage: 0x04,
            state: KeyState::Pressed,
        })
        .await
        .unwrap();
    input_b
        .send(&ReliableInputEvent::Key {
            hid_usage: 0x05,
            state: KeyState::Pressed,
        })
        .await
        .unwrap();

    let pointer_a = PointerMoveDatagram {
        point: NormalizedPoint {
            display_id: 0,
            x: 0.25,
            y: 0.75,
        },
        relative_dx: 1,
        relative_dy: -1,
    };
    let pointer_b = PointerMoveDatagram {
        point: NormalizedPoint {
            display_id: 0,
            x: 0.85,
            y: 0.15,
        },
        relative_dx: 2,
        relative_dy: -2,
    };
    desktop_a
        .conn
        .send_pointer_move(1, 1_000, &pointer_a)
        .unwrap();
    desktop_b
        .conn
        .send_pointer_move(1, 1_000, &pointer_b)
        .unwrap();

    let probe_a = PingProbePayload {
        probe_id: 777,
        is_reply: false,
        sender_timestamp_us: 3_000_000,
        echoed_timestamp_us: 0,
    };
    let probe_b = PingProbePayload {
        probe_id: 888,
        is_reply: false,
        sender_timestamp_us: 3_100_000,
        echoed_timestamp_us: 0,
    };
    desktop_a
        .conn
        .send_ping_probe(2, 3_000_000, &probe_a)
        .unwrap();
    desktop_b
        .conn
        .send_ping_probe(2, 3_100_000, &probe_b)
        .unwrap();

    let reply_a = read_ping_reply(&desktop_a.conn).await;
    assert_eq!(reply_a.probe_id, 777);
    assert!(reply_a.is_reply);
    assert_eq!(reply_a.sender_timestamp_us, 42);
    assert_eq!(reply_a.echoed_timestamp_us, 3_000_000);
    let reply_b = read_ping_reply(&desktop_b.conn).await;
    assert_eq!(reply_b.probe_id, 888);
    assert!(reply_b.is_reply);
    assert_eq!(reply_b.sender_timestamp_us, 42);
    assert_eq!(reply_b.echoed_timestamp_us, 3_100_000);

    wait_until(5_000, || {
        shared.input_events.lock().unwrap().len() >= 2
            && shared.pointer_events.lock().unwrap().len() >= 2
    })
    .await;
    let input_events = shared.input_events.lock().unwrap().clone();
    assert_eq!(input_events.len(), 2);
    assert!(input_events.iter().any(|(label, ev)| {
        label == "viewer-alpha"
            && matches!(
                ev,
                ReliableInputEvent::Key {
                    hid_usage: 0x04,
                    state: KeyState::Pressed
                }
            )
    }));
    assert!(input_events.iter().any(|(label, ev)| {
        label == "viewer-beta"
            && matches!(
                ev,
                ReliableInputEvent::Key {
                    hid_usage: 0x05,
                    state: KeyState::Pressed
                }
            )
    }));
    let pointer_events = shared.pointer_events.lock().unwrap().clone();
    assert_eq!(pointer_events.len(), 2);
    assert!(pointer_events.iter().any(|(label, x, y)| {
        label == "viewer-alpha" && (*x - 0.25).abs() < 1e-6 && (*y - 0.75).abs() < 1e-6
    }));
    assert!(pointer_events.iter().any(|(label, x, y)| {
        label == "viewer-beta" && (*x - 0.85).abs() < 1e-6 && (*y - 0.15).abs() < 1e-6
    }));

    // 5. Tunnel file permissions are enforced per peer while desktop sessions stay alive.
    let a_tunnel_conn = viewer_a_ep
        .connect_tunnel(host_ep.endpoint_addr())
        .await
        .unwrap();
    let a_tunnel = TunnelClient::new(a_tunnel_conn);
    let b_tunnel_conn = viewer_b_ep
        .connect_tunnel(host_ep.endpoint_addr())
        .await
        .unwrap();
    let b_tunnel_raw = b_tunnel_conn.clone();
    let b_tunnel = TunnelClient::new(b_tunnel_conn);

    let payload_a = root.join("payload-a.bin");
    std::fs::write(&payload_a, b"PAYLOAD-FOR-A").unwrap();
    let denied_dest_a = root.join("a-denied.bin");
    let denied_push = expect_permission_denied(
        a_tunnel
            .push_file(
                &payload_a,
                denied_dest_a.to_string_lossy().to_string(),
                false,
                |_, _| {},
            )
            .await,
    );
    assert!(
        denied_push.contains("权限"),
        "unexpected A push error: {denied_push}"
    );
    assert!(!denied_dest_a.exists());

    let remote_for_a = root.join("remote-for-a.bin");
    std::fs::write(&remote_for_a, b"REMOTE-FOR-A").unwrap();
    let local_a = root.join("a-local-denied.bin");
    let denied_pull = expect_permission_denied(
        a_tunnel
            .pull_file_checked(
                remote_for_a.to_string_lossy().to_string(),
                &local_a,
                false,
                |_, _| {},
            )
            .await,
    );
    assert!(
        denied_pull.contains("权限"),
        "unexpected A pull error: {denied_pull}"
    );
    assert!(!local_a.exists());

    // A still has remote_terminal permission, proving per-permission granularity.
    let a_exec = a_tunnel
        .exec_capture(ExecRequest {
            command: exec_script("A_EXEC", 3, 0),
            args: vec![],
            cwd: None,
        })
        .await
        .unwrap();
    assert_eq!(a_exec.exit_code, 0);
    assert_marker_lines(&a_exec.stdout, "A_EXEC", 3);

    // B can transfer files over both raw (manual wire) and legacy client paths.
    let payload_b: Vec<u8> = (0..65_536u32).map(|i| (i % 251) as u8).collect();
    let raw_dest_b = root.join("b-raw.bin");
    let raw_dest_b_str = raw_dest_b.to_string_lossy().to_string();
    raw_push_bytes(&b_tunnel_raw, &raw_dest_b_str, &payload_b, false)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&raw_dest_b).unwrap(), payload_b);
    let (raw_pulled_b, raw_digest_b) = raw_pull_bytes(&b_tunnel_raw, &raw_dest_b_str)
        .await
        .unwrap();
    assert_eq!(raw_pulled_b, payload_b);
    assert_eq!(raw_digest_b, blake3_hex(&payload_b));

    let payload_b_src = root.join("b-legacy-src.bin");
    std::fs::write(&payload_b_src, &payload_b).unwrap();
    let legacy_dest_b = root.join("b-legacy.bin");
    let legacy_sha = b_tunnel
        .push_file_legacy(
            &payload_b_src,
            legacy_dest_b.to_string_lossy().to_string(),
            false,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(legacy_sha, sha256_hex(&payload_b));
    let legacy_pulled_b = root.join("b-legacy-pulled.bin");
    let pulled_sha = b_tunnel
        .pull_file_legacy(
            legacy_dest_b.to_string_lossy().to_string(),
            &legacy_pulled_b,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(pulled_sha, legacy_sha);
    assert_eq!(std::fs::read(&legacy_pulled_b).unwrap(), payload_b);

    // An unknown stream tag on B's tunnel closes only that stream; B's tunnel keeps working.
    // 0xFF stays unassigned after NET-03/05 appends OperationSubmit=0x1E and OperationQuery=0x1F.
    let (mut probe_send, mut probe_recv) = b_tunnel_raw.open_raw_bi().await.unwrap();
    probe_send.write_all(&[0xFF]).await.unwrap();
    let _ = probe_send.finish();
    let mut probe_buf = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        probe_recv.read_to_end(&mut probe_buf),
    )
    .await
    .expect("unknown tag probe timed out")
    .unwrap();
    assert!(probe_buf.is_empty());
    let after_probe = b_tunnel
        .exec_capture(ExecRequest {
            command: exec_script("B_AFTER_PROBE", 2, 0),
            args: vec![],
            cwd: None,
        })
        .await
        .unwrap();
    assert_eq!(after_probe.exit_code, 0);
    assert_marker_lines(&after_probe.stdout, "B_AFTER_PROBE", 2);

    // 6. Cross-layer parallel burst on B: frame + control + input + tunnel push concurrently.
    let burst_dest = root.join("b-burst.bin");
    let burst_dest_str = burst_dest.to_string_lossy().to_string();
    let burst_payload: Vec<u8> = (0..32_768u32).map(|i| (i % 239) as u8).collect();
    let burst_ok = tokio::join!(
        async {
            send_synthetic_frame(&mut video_tx_b, 301, b"FRAME-BETA-3", true).await;
        },
        async {
            ctrl_b
                .send(&ControlMessage::Heartbeat { unix_ms: 3333 })
                .await
                .unwrap();
            let ack = tokio::time::timeout(Duration::from_secs(5), ctrl_b.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            matches!(ack, ControlMessage::HostNotice { message, .. } if message.ends_with(":3333"))
        },
        raw_push_bytes(&b_tunnel_raw, &burst_dest_str, &burst_payload, false),
    );
    assert!(burst_ok.1, "expected B heartbeat ack during burst");
    burst_ok.2.unwrap();
    assert_eq!(std::fs::read(&burst_dest).unwrap(), burst_payload);
    input_b
        .send(&ReliableInputEvent::Key {
            hid_usage: 0x06,
            state: KeyState::Pressed,
        })
        .await
        .unwrap();
    wait_until(5_000, || {
        desktop_b.frames.lock().unwrap().len() >= 3
            && shared.input_events.lock().unwrap().len() >= 3
    })
    .await;
    assert!(sorted_frames(&desktop_b.frames)
        .iter()
        .any(|(id, payload)| *id == 301 && payload == b"FRAME-BETA-3"));

    // 7. Disconnecting viewer A leaves viewer B's desktop + tunnel fully functional.
    desktop_a.conn.close(0, b"viewer-alpha-disconnect");
    let disconnected = tokio::time::timeout(Duration::from_secs(5), disconnected_rx.recv())
        .await
        .expect("timed out waiting for viewer-alpha disconnect")
        .unwrap();
    assert_eq!(disconnected, "viewer-alpha");
    wait_until(5_000, || {
        !shared.conns.lock().unwrap().contains_key("viewer-alpha")
    })
    .await;

    send_synthetic_frame(&mut video_tx_b, 302, b"FRAME-BETA-4", true).await;
    ctrl_b
        .send(&ControlMessage::Heartbeat { unix_ms: 4444 })
        .await
        .unwrap();
    let ack_b2 = tokio::time::timeout(Duration::from_secs(5), ctrl_b.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        ack_b2,
        ControlMessage::HostNotice { message, .. } if message.ends_with(":4444")
    ));
    let final_pull = raw_pull_bytes(&b_tunnel_raw, &raw_dest_b_str)
        .await
        .unwrap();
    assert_eq!(final_pull.0, payload_b);
    wait_until(5_000, || desktop_b.frames.lock().unwrap().len() >= 4).await;
    let frames_b = sorted_frames(&desktop_b.frames);
    assert!(frames_b
        .iter()
        .any(|(id, payload)| *id == 302 && payload == b"FRAME-BETA-4"));
    let frames_a = sorted_frames(&desktop_a.frames);
    assert!(
        frames_a.iter().all(|(id, _)| *id != 302),
        "viewer B frame leaked into viewer A: {frames_a:?}"
    );
    assert!(
        disconnected_rx.try_recv().is_err(),
        "viewer B must remain connected after viewer A disconnects"
    );

    // 8. Audit log records per-peer tunnel actions for both viewers.
    let viewer_a = viewer_a_id.to_string();
    let viewer_b = viewer_b_id.to_string();
    let viewer_a_tag = audit_peer_tag(&viewer_a);
    let viewer_b_tag = audit_peer_tag(&viewer_b);
    let raw_dest_b_audit = audit_path_summary(&raw_dest_b_str);
    let legacy_dest_b_audit = audit_path_summary(&legacy_dest_b.to_string_lossy());
    let a_exec_audit = audit_command_summary(&exec_script("A_EXEC", 3, 0));
    wait_until(5_000, || {
        let entries = read_recent_audit_entries(&audit_path, 500);
        entries.iter().any(|entry| {
            entry.peer_id == viewer_b_tag
                && entry.action == "file_pull"
                && entry.allowed
                && entry.detail.contains(&legacy_dest_b_audit)
        }) && entries.iter().any(|entry| {
            entry.peer_id == viewer_a_tag && !entry.allowed && entry.detail.contains("权限")
        })
    })
    .await;
    let entries = read_recent_audit_entries(&audit_path, 500);
    assert_audit(&entries, &viewer_a, "exec", true, Some(&a_exec_audit));
    assert_audit(
        &entries,
        &viewer_b,
        "file_push",
        true,
        Some(&raw_dest_b_audit),
    );
    assert_audit(
        &entries,
        &viewer_b,
        "file_pull",
        true,
        Some(&raw_dest_b_audit),
    );
    assert_audit(
        &entries,
        &viewer_b,
        "file_push",
        true,
        Some(&legacy_dest_b_audit),
    );
    assert_audit(
        &entries,
        &viewer_b,
        "file_pull",
        true,
        Some(&legacy_dest_b_audit),
    );
    assert!(
        entries.iter().any(|entry| {
            entry.peer_id == viewer_a_tag
                && !entry.allowed
                && entry.action == "file_push"
                && entry.detail.contains("权限")
        }),
        "missing viewer A denied push audit entry: {entries:#?}"
    );
    assert!(
        entries.iter().any(|entry| {
            entry.peer_id == viewer_a_tag
                && !entry.allowed
                && entry.action == "file_pull"
                && entry.detail.contains("权限")
        }),
        "missing viewer A denied pull audit entry: {entries:#?}"
    );
    assert!(
        entries.iter().all(|entry| entry.peer_id != viewer_a
            && entry.peer_id != viewer_b
            && !entry.detail.contains("b-legacy.bin")
            && !entry.detail.contains("b-raw.bin")),
        "audit entries must keep hashed peer tags and path-redacted details: {entries:#?}"
    );

    // Cleanup: close all connections/endpoints and abort background loops.
    desktop_b.conn.close(0, b"viewer-beta-disconnect");
    a_tunnel.close();
    b_tunnel.close();
    desktop_a.frames_task.abort();
    desktop_b.frames_task.abort();
    host_task.abort();
    host_ep.close().await;
    viewer_a_ep.close().await;
    viewer_b_ep.close().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
}
