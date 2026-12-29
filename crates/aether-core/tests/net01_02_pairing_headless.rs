//! KR1.6 NET-01/NET-02 verification: per-peer pairing/ACL/expiry enforcement over real QUIC
//! loopback endpoints, plus headless (no desktop video) tunnel communication.
//!
//! These tests use only loopback transports, synthetic frames, and temporary directories. They do
//! not launch `aether-desk`/`aether-host`, capture the screen, inject input, or execute real power
//! or privacy-screen actions.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use aether_core::agent_hub::AgentHubService;
use aether_core::app_config::{
    deny_all_permissions, now_unix_secs, pairing_default_permissions, DeskAppConfig, PeerCapability,
};
use aether_core::audit::AuditLogger;
use aether_core::desktop_registry::DesktopSessionRegistry;
use aether_core::peer_acl::PeerAcl;
use aether_core::protocol::agent::{AgentCatalogRequest, AgentRpcRequest};
use aether_core::protocol::control::{PrivacyScreenConfig, RemotePowerAction};
use aether_core::protocol::media::{BitDepth, ChromaSubsampling, VideoCodec, VideoDeliveryMode};
use aether_core::protocol::tunnel::{
    ExecRequest, PeerPermissions, PtyOpenRequest, TunnelCapabilities,
};
use aether_core::protocol::ALPN_AETHER_TUNNEL_V1;
use aether_core::transport::fec::FecFrameDescriptor;
use aether_core::transport::iroh_backend::{AetherConnection, AetherEndpoint, FrameDisposition};
use aether_core::transport::session::TransportConfig;
use aether_core::transport::{SecretKey, TransportError};
use aether_core::tunnel::{serve_tunnel_connection, TunnelClient, TunnelHostContext};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "aether-net0102-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct TestHost {
    temp: TempDir,
    host_ep: AetherEndpoint,
    client_ep: AetherEndpoint,
    client_id: String,
    acl: Arc<RwLock<PeerAcl>>,
    audit_logger: AuditLogger,
    accepted: Arc<Mutex<Vec<AetherConnection>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl TestHost {
    async fn start(
        label: &str,
        initial_permissions: PeerPermissions,
        expires_at: Option<u64>,
        with_hub: bool,
    ) -> Self {
        let temp = TempDir::new(label);
        let host_key = SecretKey::generate();
        let host_id = host_key.public().to_string();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();

        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();

        let mut acl = PeerAcl::default();
        acl.insert(&client_id, initial_permissions, expires_at);
        let acl = Arc::new(RwLock::new(acl));
        let audit_path = temp.path().join("audit.jsonl");
        let audit_logger = AuditLogger::new(audit_path);

        let mut ctx = TunnelHostContext::new(
            label,
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_audit_logger(audit_logger.clone())
        .with_allow_power_control(Arc::new(AtomicBool::new(true)))
        .with_peer_acl(Arc::clone(&acl));
        if with_hub {
            let mut hub_cfg = DeskAppConfig {
                device_name: label.to_string(),
                ..Default::default()
            };
            hub_cfg.agent_hub.enabled = true;
            hub_cfg.agent_hub.expose_to_peers = true;
            let hub = AgentHubService::new(
                host_id.clone(),
                &hub_cfg,
                None,
                temp.path().join("artifacts"),
                Some(audit_logger.clone()),
            );
            ctx = ctx.with_agent_hub(hub);
        }

        let accepted: Arc<Mutex<Vec<AetherConnection>>> = Arc::new(Mutex::new(Vec::new()));
        let host_ep_bg = host_ep.clone();
        let accepted_bg = Arc::clone(&accepted);
        let accept_task = tokio::spawn(async move {
            while let Ok(conn) = host_ep_bg.accept_authorized().await {
                if let Ok(mut g) = accepted_bg.lock() {
                    g.push(conn.clone());
                }
                if conn.is_tunnel() {
                    let ctx_c = ctx.clone();
                    tokio::spawn(async move {
                        serve_tunnel_connection(conn, ctx_c).await;
                    });
                } else {
                    // Keep the desktop connection open without starting any capture pipeline.
                    tokio::spawn(async move {
                        conn.closed().await;
                    });
                }
            }
        });

        Self {
            temp,
            host_ep,
            client_ep,
            client_id,
            acl,
            audit_logger,
            accepted,
            accept_task,
        }
    }

    fn peer_permissions(&self, perms: PeerPermissions) {
        if let Ok(mut g) = self.acl.write() {
            if !g.update_permissions(&self.client_id, perms) {
                g.insert(&self.client_id, perms, None);
            }
        }
    }

    fn remove_peer_permissions(&self) {
        if let Ok(mut g) = self.acl.write() {
            g.remove(&self.client_id);
        }
    }

    fn set_peer_expiry(&self, expires_at: Option<u64>) {
        if let Ok(mut g) = self.acl.write() {
            assert!(g.update_expiry(&self.client_id, expires_at));
        }
    }

    fn audit_entries(&self, limit: usize) -> Vec<aether_core::protocol::tunnel::AuditLogEntry> {
        self.audit_logger.read_recent(limit)
    }

    fn assert_audited(&self, action: &str, allowed: bool, detail_contains: Option<&str>) {
        let entries = self.audit_entries(200);
        let found = entries.iter().any(|e| {
            e.action == action
                && e.allowed == allowed
                && detail_contains.is_none_or(|needle| e.detail.contains(needle))
        });
        assert!(
            found,
            "missing audit entry action={action} allowed={allowed} detail={detail_contains:?}; entries={entries:?}"
        );
    }

    async fn wait_for_accepted(&self, count: usize) -> Vec<AetherConnection> {
        for _ in 0..200 {
            let snapshot = self.accepted.lock().unwrap().clone();
            if snapshot.len() >= count {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {count} accepted connections");
    }

    fn host_tunnel_conn(&self) -> AetherConnection {
        let snapshot = self.accepted.lock().unwrap();
        snapshot
            .iter()
            .find(|c| c.is_tunnel())
            .cloned()
            .expect("host tunnel connection not accepted")
    }

    fn host_desktop_conn(&self) -> AetherConnection {
        let snapshot = self.accepted.lock().unwrap();
        snapshot
            .iter()
            .find(|c| !c.is_tunnel())
            .cloned()
            .expect("host desktop connection not accepted")
    }

    async fn stop(self) {
        self.accept_task.abort();
        self.host_ep.close().await;
        self.client_ep.close().await;
    }
}

async fn connect_tunnel(host: &TestHost) -> (TunnelClient, AetherConnection) {
    let conn = host
        .client_ep
        .connect_tunnel(host.host_ep.endpoint_addr())
        .await
        .unwrap();
    let probe = conn.clone();
    (TunnelClient::new(conn), probe)
}

fn echo_request(marker: &str) -> ExecRequest {
    ExecRequest {
        command: format!("echo {marker}"),
        args: vec![],
        cwd: None,
    }
}

#[test]
fn net01_peer_acl_fail_closed_and_expiry_boundary() {
    let peer = "ViewerPeer";
    let mut acl = PeerAcl::default();

    // Missing peer is denied fail-closed (never falls back to default permissions).
    assert_eq!(
        acl.resolve(peer, 1_000).unwrap_err(),
        "peer is not in the authorized peer list"
    );

    acl.insert(peer, PeerPermissions::view_only(), None);
    // Permanent grant (no expiry entry or None) is active at any time.
    assert!(acl.resolve(peer, 1_000).is_ok());
    assert!(acl.resolve(peer, u64::MAX).is_ok());

    // Exact boundary: now == expires_at is expired; now < expires_at still active.
    assert!(acl.update_expiry(peer, Some(2_000)));
    assert!(acl.resolve(peer, 1_999).is_ok());
    assert_eq!(
        acl.resolve(peer, 2_000).unwrap_err(),
        "peer authorization has expired"
    );
    assert_eq!(
        acl.resolve(peer, 2_001).unwrap_err(),
        "peer authorization has expired"
    );
}

#[test]
fn legacy_expired_management_rights_do_not_survive_new_consent() {
    let mut cfg = DeskAppConfig::default();
    let id = SecretKey::generate().public().to_string();
    assert!(cfg.add_allowed_peer(&id, "old"));
    cfg.allowed_peers[0].permissions.power_control = true;
    cfg.allowed_peers[0].permissions.audit_read = true;
    cfg.allowed_peers[0].expires_at_unix = Some(1);
    assert!(!cfg.add_allowed_peer(&id, "duplicate"));
    assert!(cfg.active_allowed_peer_ids().is_empty());
    let peer = cfg.confirm_pairing(&id, "").unwrap();
    // Minimal Host default: screen view only, never the full connection preset.
    assert_eq!(peer.permissions, pairing_default_permissions());
    assert!(!peer.permissions.agent_hub);
    assert!(!peer.permissions.remote_terminal);
    assert!(!peer.permissions.file_transfer);
    assert!(!peer.permissions.port_forward);
    assert!(!peer.permissions.audio);
    assert!(!peer.permissions.input_control);
    assert!(!peer.permissions.power_control);
    assert!(!peer.permissions.audit_read);
    assert_eq!(peer.expires_at_unix, None);
}

#[tokio::test]
async fn retired_assist_wire_tag_never_changes_access() {
    use aether_core::protocol::tunnel::{AssistPairRequest, AssistPairResponse, TunnelStreamKind};
    use aether_core::transport::iroh_backend::{read_framed_message, write_framed_message};
    let host = TestHost::start("Legacy", PeerPermissions::view_only(), None, false).await;
    let (client, conn) = connect_tunnel(&host).await;
    let (mut send, mut recv) = conn.open_raw_bi().await.unwrap();
    send.write_all(&[TunnelStreamKind::AssistPair as u8])
        .await
        .unwrap();
    write_framed_message(
        &mut send,
        &AssistPairRequest {
            code: "obsolete".into(),
            client_device_name: "test".into(),
        },
    )
    .await
    .unwrap();
    send.finish().unwrap();
    let response: AssistPairResponse = read_framed_message(&mut recv, 4096).await.unwrap().unwrap();
    assert!(!response.ok);
    assert_eq!(response.expires_in_secs, 0);
    host.assert_audited("assist_pair", false, Some("retired"));
    assert_eq!(
        host.acl.read().unwrap().get(&host.client_id),
        Some((PeerPermissions::view_only(), None))
    );
    assert!(client.exec_capture(echo_request("denied")).await.is_err());
    host.stop().await;
}

#[tokio::test]
async fn pair_once_denial_upgrade_reconnect_services_and_live_unpair() {
    use aether_core::transport::iroh_backend::pairing::Verdict;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tokio::time::timeout(Duration::from_secs(25), async {
        let temp = TempDir::new("pair-once");
        let path = temp.path().join("app-config.json");
        let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let id = viewer.endpoint_id().to_string();
        let acl = Arc::new(RwLock::new(PeerAcl::default()));
        let check = acl.clone();
        host.enable_pairing_with_check(move |peer| {
            check
                .read()
                .unwrap()
                .get(peer)
                .is_some_and(|(p, expiry)| expiry.is_none() && p.has_all_connections())
        });
        let inbox = host.pairing_inbox().unwrap();
        let listener = host.clone();
        let caps = Arc::new(RwLock::new(TunnelCapabilities::default()));
        let ctx =
            TunnelHostContext::new("synthetic", caps.clone(), None).with_peer_acl(acl.clone());
        let accept = tokio::spawn(async move {
            while let Ok(conn) = listener.accept_authorized().await {
                assert!(conn.is_tunnel());
                tokio::spawn(serve_tunnel_connection(conn, ctx.clone()));
            }
        });
        let mut cfg = DeskAppConfig::default();
        for allow in [false, true] {
            let decision = async {
                while inbox.requests().is_empty() {
                    inbox.changed().await;
                }
                let req = inbox.requests().remove(0);
                assert_eq!(req.peer, id);
                inbox
                    .decide(req.ticket, allow, |peer| {
                        assert!(allow);
                        // This scenario exercises full reconnect services, so it grants
                        // the explicit full-connection scope locally.
                        cfg.confirm_pairing_with_permissions(
                            peer,
                            "synthetic",
                            PeerPermissions::paired(),
                        )?;
                        cfg.save_settings_only(&path).unwrap();
                        acl.write().unwrap().replace_entries(&cfg.allowed_peers);
                        host.set_allowed_peer_ids(cfg.active_allowed_peer_ids());
                        Ok(())
                    })
                    .unwrap();
                assert!(inbox.decide(req.ticket, true, |_| panic!()).is_err());
            };
            let (verdict, ()) = tokio::join!(
                viewer.request_pairing(host.endpoint_addr(), || {}),
                decision
            );
            if !allow {
                assert_eq!(verdict.unwrap(), Verdict::Declined);
                assert!(!path.exists());
                assert_eq!(host.allowed_peer_count(), 0);
                // A legacy viewer can request a real upgrade without being silently accepted.
                cfg.add_allowed_peer(&id, "legacy");
                cfg.allowed_peers[0].permissions = PeerPermissions::view_only();
                acl.write().unwrap().replace_entries(&cfg.allowed_peers);
                host.set_allowed_peer_ids(cfg.active_allowed_peer_ids());
                let conn = viewer.connect_tunnel(host.endpoint_addr()).await.unwrap();
                let limited = TunnelClient::new(conn.clone());
                assert!(limited.exec_capture(echo_request("blocked")).await.is_err());
                conn.close(0, b"upgrade");
            } else {
                assert_eq!(verdict.unwrap(), Verdict::Accepted);
            }
        }
        assert_eq!(viewer.allowed_peer_count(), 0);
        let mut saved = DeskAppConfig::load_or_default(&path);
        assert_eq!(
            saved.allowed_peers[0].permissions,
            PeerPermissions::paired()
        );
        assert_eq!(saved.allowed_peers[0].expires_at_unix, None);
        assert!(!saved.tunnel_capabilities.allow_lan_forward_targets);
        assert_eq!(
            viewer
                .request_pairing(host.endpoint_addr(), || panic!())
                .await
                .unwrap(),
            Verdict::Accepted
        );
        let first = viewer.connect_tunnel(host.endpoint_addr()).await.unwrap();
        let client = TunnelClient::new(first.clone());
        let out = client
            .exec_capture(echo_request("pair_once"))
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0);
        assert!(String::from_utf8_lossy(&out.stdout).contains("pair_once"));
        first.close(0, b"reconnect");
        acl.write().unwrap().replace_entries(&saved.allowed_peers);
        let conn = viewer.connect_tunnel(host.endpoint_addr()).await.unwrap();
        let client = TunnelClient::new(conn.clone());
        let src = temp.path().join("source");
        let dst = temp.path().join("download");
        let remote = temp.path().join("remote").to_string_lossy().into_owned();
        std::fs::write(&src, b"synthetic pair-once").unwrap();
        client
            .push_file_legacy(&src, remote.clone(), false, |_, _| {})
            .await
            .unwrap();
        client
            .pull_file_legacy(remote, &dst, |_, _| {})
            .await
            .unwrap();
        assert_eq!(std::fs::read(dst).unwrap(), b"synthetic pair-once");
        caps.write().unwrap().allow_remote_terminal = false;
        assert!(client.exec_capture(echo_request("disabled")).await.is_err());
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        assert!(client
            .open_tcp_forward_stream("192.0.2.1", port)
            .await
            .is_err());
        let (mut send, mut recv) = client
            .open_tcp_forward_stream("127.0.0.1", port)
            .await
            .unwrap();
        let (mut socket, _) = tcp.accept().await.unwrap();
        send.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        socket.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        socket.write_all(b"pong").await.unwrap();
        recv.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"pong");
        assert!(saved.remove_allowed_peer(&id));
        saved.save_settings_only(&path).unwrap();
        host.set_allowed_peer_ids(saved.active_allowed_peer_ids());
        acl.write().unwrap().replace_entries(&saved.allowed_peers);
        conn.closed().await;
        assert!(client.info().await.is_err());
        assert!(recv.read_exact(&mut buf).await.is_err());
        assert!(DeskAppConfig::load_or_default(&path)
            .allowed_peers
            .is_empty());
        std::fs::write(&path, "{truncated").unwrap();
        assert!(DeskAppConfig::load_or_default(&path)
            .allowed_peers
            .is_empty());
        let denied = viewer.connect_tunnel(host.endpoint_addr()).await.unwrap();
        denied.closed().await;
        accept.abort();
        viewer.close().await;
        host.close().await;
    })
    .await
    .expect("end-to-end pairing timed out");
}

#[tokio::test]
async fn unpair_closes_open_terminal_and_both_forwards_only_for_that_identity() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    async fn roundtrip(sender: &mut TcpStream, receiver: &mut TcpStream) {
        let mut buf = [0; 4];
        sender.write_all(b"test").await.unwrap();
        receiver.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"test");
    }
    async fn closed(socket: &mut TcpStream) {
        let mut buf = [0; 4];
        assert!(matches!(socket.read(&mut buf).await, Ok(0) | Err(_)));
    }
    tokio::time::timeout(Duration::from_secs(25), async {
        let host = TestHost::start("unpair", PeerPermissions::paired(), None, false).await;
        let other = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let mut cfg = DeskAppConfig::default();
        // This scenario exercises terminal and forward channels, so grant the full
        // connection scope explicitly on both paired identities.
        cfg.confirm_pairing_with_permissions(&host.client_id, "first", PeerPermissions::paired())
            .unwrap();
        cfg.confirm_pairing_with_permissions(
            &other.endpoint_id().to_string(),
            "second",
            PeerPermissions::paired(),
        )
        .unwrap();
        let install = |cfg: &DeskAppConfig| {
            host.acl
                .write()
                .unwrap()
                .replace_entries(&cfg.allowed_peers);
            host.host_ep
                .set_allowed_peer_ids(cfg.active_allowed_peer_ids());
        };
        install(&cfg);
        let peer = TunnelClient::new(
            other
                .connect_tunnel(host.host_ep.endpoint_addr())
                .await
                .unwrap(),
        );
        assert_eq!(peer.info().await.unwrap().device_name, "unpair");
        let (client, conn) = connect_tunnel(&host).await;
        let (second_client, second_conn) = connect_tunnel(&host).await;
        let mut terminal = second_client
            .open_pty(PtyOpenRequest {
                rows: 24,
                cols: 80,
                cwd: Some(host.temp.path().to_string_lossy().into_owned()),
                shell: if cfg!(windows) {
                    None
                } else {
                    Some("/bin/sh".into())
                },
            })
            .await
            .unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = tcp.local_addr().unwrap();
        let forward = client
            .start_local_forward(
                "127.0.0.1:0".parse().unwrap(),
                "127.0.0.1".into(),
                target.port(),
            )
            .await
            .unwrap();
        let mut from = TcpStream::connect(forward.bound_addr).await.unwrap();
        let (mut to, _) = tcp.accept().await.unwrap();
        roundtrip(&mut from, &mut to).await;
        let reverse = client.start_reverse_forward(0, target).await.unwrap();
        let mut back = TcpStream::connect(("127.0.0.1", reverse.bound_remote_port))
            .await
            .unwrap();
        let (mut local, _) = tcp.accept().await.unwrap();
        roundtrip(&mut local, &mut back).await;
        assert!(cfg.remove_allowed_peer(&host.client_id));
        install(&cfg);
        cfg.confirm_pairing_with_permissions(&host.client_id, "first", PeerPermissions::paired())
            .unwrap();
        install(&cfg);
        tokio::join!(conn.closed(), second_conn.closed());
        tokio::join!(
            closed(&mut from),
            closed(&mut to),
            closed(&mut back),
            closed(&mut local)
        );
        assert!(terminal
            .send_input(b"echo denied\n".to_vec())
            .await
            .is_err());
        assert!(client.info().await.is_err());
        assert!(second_client.info().await.is_err());
        assert_eq!(peer.info().await.unwrap().device_name, "unpair");
        let (fresh, _) = connect_tunnel(&host).await;
        assert_eq!(fresh.info().await.unwrap().device_name, "unpair");
        other.close().await;
        host.stop().await;
    })
    .await
    .expect("old terminal or forward survived unpair");
}

#[tokio::test]
async fn net01_pairing_persistence_revocation_expiry_and_reconnect() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let temp = TempDir::new("pairing-config");
        let cfg_path = temp.path().join("config").join("app-config.json");

        // 1. Pairing consent persists per-peer permissions and grant expiry across reload.
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let future = now_unix_secs() + 3_600;
        let custom_perms = PeerPermissions {
            audit_read: true,
            file_transfer: false,
            ..Default::default()
        };
        let mut cfg = DeskAppConfig {
            device_name: "PairHost".into(),
            ..Default::default()
        };
        assert!(cfg.add_allowed_peer(&client_id, "Phone"));
        cfg.allowed_peers[0].expires_at_unix = Some(future);
        cfg.allowed_peers[0].permissions = custom_perms;
        cfg.save_to(&cfg_path).unwrap();

        let loaded = DeskAppConfig::load_or_default(&cfg_path);
        assert_eq!(loaded.allowed_peers.len(), 1);
        assert_eq!(loaded.allowed_peers[0].id, client_id);
        assert_eq!(loaded.allowed_peers[0].permissions, custom_perms);
        assert_eq!(loaded.allowed_peers[0].expires_at_unix, Some(future));
        assert!(loaded.active_allowed_peer_ids().contains(&client_id));
        assert_eq!(
            loaded.build_transport_config(true).allowed_peer_ids,
            vec![client_id.clone()]
        );

        // Expired grant drops out of the live transport allowlist immediately.
        let mut expired_cfg = loaded.clone();
        expired_cfg.allowed_peers[0].expires_at_unix = Some(now_unix_secs());
        assert!(expired_cfg.active_allowed_peer_ids().is_empty());
        assert!(expired_cfg
            .build_transport_config(true)
            .allowed_peer_ids
            .is_empty());

        // Revocation removes the peer from persisted authorization and transport allowlist.
        let mut revoked_cfg = loaded.clone();
        assert!(revoked_cfg.remove_allowed_peer(&client_id));
        assert!(revoked_cfg.allowed_peers.is_empty());
        assert!(revoked_cfg
            .build_transport_config(true)
            .allowed_peer_ids
            .is_empty());

        // 2. Unauthorized peer is rejected at the QUIC accept layer.
        let host_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let rejected_ep = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let rejected_id = rejected_ep.endpoint_id().to_string();
        // An allowlist containing only a different peer id rejects this dialer.
        host_ep.set_allowed_peer_ids(vec![host_ep.endpoint_id().to_string()]);
        let (accepted, _connect) = tokio::join!(
            host_ep.accept_once(),
            rejected_ep.connect_tunnel(host_ep.endpoint_addr())
        );
        let accepted_err = accepted.err();
        assert!(
            matches!(&accepted_err, Some(TransportError::UnauthorizedPeer(id)) if id == &rejected_id),
            "unauthorized tunnel peer must be rejected at accept, got {accepted_err:?}"
        );
        rejected_ep.close().await;
        host_ep.close().await;

        // 3. Authorized peer: live ACL revocation and expiry block further streams on an
        //    established connection; re-granting allows reconnection and execution again.
        let host = TestHost::start(
            "LiveAclHost",
            PeerPermissions::default(),
            Some(now_unix_secs() + 3_600),
            false,
        )
        .await;
        let (client, client_conn_probe) = connect_tunnel(&host).await;
        let out = client.exec_capture(echo_request("net01_live")).await.unwrap();
        assert_eq!(out.exit_code, 0);
        assert!(String::from_utf8_lossy(&out.stdout).contains("net01_live"));

        // Synchronous revoke followed immediately by re-pair must never revive the old socket.
        host.remove_peer_permissions();
        host.host_ep.set_allowed_peer_ids(Vec::new());
        host.peer_permissions(PeerPermissions::paired());
        host.host_ep.set_allowed_peer_ids(vec![host.client_id.clone()]);
        client_conn_probe.closed().await;
        assert!(client.info().await.is_err());
        assert!(client.exec_capture(echo_request("must_not_run")).await.is_err());
        let (client, client_conn_probe) = connect_tunnel(&host).await;
        assert_eq!(client.info().await.unwrap().device_name, "LiveAclHost");

        // Grant expiry on a live connection: the live tunnel closes immediately.
        host.set_peer_expiry(Some(now_unix_secs().saturating_sub(1)));
        tokio::time::timeout(Duration::from_secs(5), client_conn_probe.closed())
            .await
            .expect("expired peer tunnel must close");
        assert_eq!(
            client_conn_probe.application_close_reason(),
            Some((403, "peer_access_revoked".into()))
        );
        let expired_info = client.info().await;
        assert!(expired_info.is_err(), "expired peer must lose live stream access");

        // Renewing expiry restores access; a fresh connection works again.
        host.set_peer_expiry(Some(now_unix_secs() + 3_600));
        let (client, _renewed_conn) = connect_tunnel(&host).await;
        let renewed = client.exec_capture(echo_request("net01_renewed")).await.unwrap();
        assert_eq!(renewed.exit_code, 0);
        let (client2, client2_conn) = connect_tunnel(&host).await;
        let reconnected = client2
            .exec_capture(echo_request("net01_reconnected"))
            .await
            .unwrap();
        assert_eq!(reconnected.exit_code, 0);
        assert!(String::from_utf8_lossy(&reconnected.stdout).contains("net01_reconnected"));
        client2_conn.close(0, b"done");
        host.stop().await;
    })
    .await
    .expect("net01 pairing test timed out");
}

#[tokio::test]
async fn net01_per_permission_denials_are_enforced_and_audited() {
    tokio::time::timeout(Duration::from_secs(40), async {
        let host = TestHost::start(
            "PermissionHost",
            PeerPermissions {
                audit_read: true,
                ..Default::default()
            },
            None,
            true,
        )
        .await;
        let (client, client_conn_probe) = connect_tunnel(&host).await;
        let base = host.temp.path().join("remote-fs");
        let base_s = base.to_string_lossy().to_string();

        // Baseline allowed paths: terminal, fs, port-forward bind, agent catalog.
        let exec = client.exec_capture(echo_request("perm_ok")).await.unwrap();
        assert_eq!(exec.exit_code, 0);
        assert!(String::from_utf8_lossy(&exec.stdout).contains("perm_ok"));
        client.fs_mkdir(base_s.clone()).await.unwrap();
        let listing = client.fs_list(base_s.clone()).await.unwrap();
        assert!(listing.ok);
        let catalog = client
            .query_agent_catalog(AgentCatalogRequest { skill_filter: None })
            .await
            .unwrap();
        assert!(catalog.ok);
        assert!(catalog.hub_enabled);

        // remote_terminal=false blocks exec and PTY with explicit permission errors + audit.
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            remote_terminal: false,
            ..Default::default()
        });
        let exec_denied = client
            .exec_capture(echo_request("blocked"))
            .await
            .unwrap_err();
        assert!(matches!(
            exec_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        let pty_denied = match client
            .open_pty(PtyOpenRequest {
                cols: 80,
                rows: 24,
                shell: None,
                cwd: None,
            })
            .await
        {
            Ok(_) => panic!("PTY open must be denied without remote_terminal"),
            Err(e) => e,
        };
        assert!(matches!(
            pty_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        host.assert_audited("exec", false, None);
        host.assert_audited("pty", false, None);

        // file_transfer=false blocks fs list/mkdir and bidirectional file transfer + audit.
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            file_transfer: false,
            ..Default::default()
        });
        let list_denied = client.fs_list(base_s.clone()).await.unwrap_err();
        assert!(matches!(
            list_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        let mkdir_denied = client
            .fs_mkdir(base.join("blocked-dir").to_string_lossy().to_string())
            .await
            .unwrap_err();
        assert!(is_permission_message(&mkdir_denied));
        let push_src = host.temp.path().join("push-src.bin");
        std::fs::write(&push_src, b"net01").unwrap();
        let push_denied = client
            .push_file(
                &push_src,
                base.join("push-dst.bin").to_string_lossy().to_string(),
                true,
                |_, _| {},
            )
            .await
            .unwrap_err();
        assert!(matches!(
            push_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        let pull_dst = host.temp.path().join("pull-dst.bin");
        let pull_denied = client
            .pull_file(push_src.to_string_lossy().to_string(), &pull_dst, |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(
            pull_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        host.assert_audited("fs_list", false, None);
        host.assert_audited("fs_mkdir", false, None);
        host.assert_audited("file_push", false, None);
        host.assert_audited("file_pull", false, None);

        // m2 privacy hygiene: structured audit records must not persist full peer endpoint ids,
        // absolute paths, or raw command lines; they carry hashed tags/length+sha256 summaries.
        let entries = host.audit_entries(200);
        assert!(entries.iter().all(|e| !e.peer_id.contains(&host.client_id)));
        assert!(entries.iter().all(|e| !e.detail.contains(&base_s)));
        assert!(entries.iter().all(|e| !e.detail.contains("echo blocked")));
        assert!(entries
            .iter()
            .any(|e| e.action == "exec" && !e.allowed && e.detail.starts_with("command=len=")));
        assert!(entries
            .iter()
            .any(|e| e.action == "fs_list" && !e.allowed && e.detail.starts_with("path=len=")));
        assert!(entries
            .iter()
            .any(|e| e.peer_id.starts_with("peer#") && e.peer_id.len() == 17));

        // port_forward=false blocks reverse forward bind with PermissionDenied + audit.
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            port_forward: false,
            ..Default::default()
        });
        let local_target: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let forward_denied = match client.start_reverse_forward(0, local_target).await {
            Ok(_) => panic!("reverse forward must be denied without port_forward"),
            Err(e) => e,
        };
        assert!(matches!(
            forward_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        host.assert_audited(
            "port_forward",
            false,
            Some("denied by host policy or peer ACL"),
        );

        // agent_hub=false blocks catalog and RPC + audit.
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            agent_hub: false,
            ..Default::default()
        });
        let catalog_denied = client
            .query_agent_catalog(AgentCatalogRequest { skill_filter: None })
            .await
            .unwrap_err();
        assert!(matches!(
            catalog_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        let rpc_denied = client
            .call_agent_rpc(jsonrpc_request("missing-agent"))
            .await
            .unwrap_err();
        assert!(matches!(
            rpc_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        host.assert_audited("agent_catalog", false, None);
        host.assert_audited("agent_rpc", false, None);

        // audit_read=false hides audit entries and records a denial; audit_read=true exposes them.
        host.peer_permissions(PeerPermissions {
            audit_read: false,
            ..Default::default()
        });
        let hidden = client.query_audit(20).await.unwrap();
        assert!(hidden.is_empty());
        host.assert_audited("audit_query", false, None);
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            ..Default::default()
        });
        let visible = client.query_audit(20).await.unwrap();
        assert!(!visible.is_empty());
        let expected_peer_tag = aether_core::tunnel::audit_peer_tag(&host.client_id);
        let peer_short = aether_core::app_config::short_id(&host.client_id);
        assert!(expected_peer_tag.starts_with("peer#"));
        for entry in &visible {
            // Canonical single tag for this peer across dispatch and every handler; no raw or
            // short endpoint id leaks into peer_id or detail.
            assert!(
                entry.peer_id == expected_peer_tag || entry.peer_id == "local",
                "unexpected audit peer_id {}",
                entry.peer_id
            );
            assert!(!entry.peer_id.contains(&host.client_id));
            assert!(!entry.peer_id.contains(&peer_short));
            assert!(!entry.detail.contains(&host.client_id));
            assert!(!entry.detail.contains(&peer_short));
            assert!(!entry.detail.contains("peer_short"));
        }
        let audit_denied = visible
            .iter()
            .find(|e| e.action == "audit_query" && !e.allowed)
            .expect("audit_query denial must be audited");
        assert!(audit_denied.detail.contains(&expected_peer_tag));
        assert!(audit_denied
            .detail
            .contains("missing audit_read permission"));

        // power_control=false blocks even with global power control enabled (deny path only;
        // never execute a real power action).
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            power_control: false,
            ..Default::default()
        });
        let power_denied = client
            .power_action(RemotePowerAction::LockScreen)
            .await
            .unwrap_err();
        assert!(matches!(
            power_denied,
            aether_core::CoreError::PermissionDenied(_)
        ));
        host.assert_audited("power_action", false, None);

        // privacy_screen=false refuses without applying any curtain state.
        host.peer_permissions(PeerPermissions {
            audit_read: true,
            privacy_screen: false,
            ..Default::default()
        });
        let status = client
            .set_privacy_screen(PrivacyScreenConfig {
                enabled: false,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!status.active);
        assert!(status.error.as_deref().is_some_and(|m| m.contains("无权")));
        host.assert_audited("privacy_screen", false, None);

        // desktop_view/input_control bit values resolve from the same ACL snapshot; desktop
        // accept/expiry/narrowing enforcement is covered by the registry loopback tests below
        // (no GUI/capture process is started here).
        let view_only = PeerPermissions::view_only();
        assert!(view_only.desktop_view);
        assert!(!view_only.input_control);
        assert!(!view_only.remote_terminal);
        let resolved = host
            .acl
            .read()
            .unwrap()
            .resolve(&host.client_id, now_unix_secs())
            .unwrap();
        assert!(resolved.desktop_view);
        assert!(resolved.audit_read);

        client_conn_probe.close(0, b"done");
        host.stop().await;
    })
    .await
    .expect("net01 permission test timed out");
}

#[tokio::test]
async fn net01_authorized_directions_are_symmetric() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let key_a = SecretKey::generate();
        let key_b = SecretKey::generate();
        let id_a = key_a.public().to_string();
        let id_b = key_b.public().to_string();

        let mut cfg_a = TransportConfig::loopback();
        cfg_a.allowed_peer_ids.push(id_b.clone());
        let mut cfg_b = TransportConfig::loopback();
        cfg_b.allowed_peer_ids.push(id_a.clone());

        let ep_a = AetherEndpoint::bind(cfg_a, Some(key_a)).await.unwrap();
        let ep_b = AetherEndpoint::bind(cfg_b, Some(key_b)).await.unwrap();

        let mut acl_a = PeerAcl::default();
        acl_a.insert(&id_b, PeerPermissions::default(), None);
        let mut acl_b = PeerAcl::default();
        acl_b.insert(&id_a, PeerPermissions::default(), None);
        let ctx_a = TunnelHostContext::new(
            "NodeA",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl_a)));
        let ctx_b = TunnelHostContext::new(
            "NodeB",
            Arc::new(RwLock::new(TunnelCapabilities::default())),
            None,
        )
        .with_peer_acl(Arc::new(RwLock::new(acl_b)));

        let ep_a_bg = ep_a.clone();
        let ctx_a_bg = ctx_a.clone();
        let task_a = tokio::spawn(async move {
            while let Ok(conn) = ep_a_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    let ctx = ctx_a_bg.clone();
                    tokio::spawn(async move {
                        serve_tunnel_connection(conn, ctx).await;
                    });
                }
            }
        });
        let ep_b_bg = ep_b.clone();
        let ctx_b_bg = ctx_b.clone();
        let task_b = tokio::spawn(async move {
            while let Ok(conn) = ep_b_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    let ctx = ctx_b_bg.clone();
                    tokio::spawn(async move {
                        serve_tunnel_connection(conn, ctx).await;
                    });
                }
            }
        });

        // A dials B and B dials A simultaneously over the same protocol.
        let (conn_a_to_b, conn_b_to_a) = tokio::join!(
            ep_a.connect_tunnel(ep_b.endpoint_addr()),
            ep_b.connect_tunnel(ep_a.endpoint_addr())
        );
        let client_a_to_b = TunnelClient::new(conn_a_to_b.unwrap());
        let client_b_to_a = TunnelClient::new(conn_b_to_a.unwrap());

        let (out_a, out_b) = tokio::join!(
            client_a_to_b.exec_capture(echo_request("a_to_b")),
            client_b_to_a.exec_capture(echo_request("b_to_a"))
        );
        let out_a = out_a.unwrap();
        let out_b = out_b.unwrap();
        assert_eq!(out_a.exit_code, 0);
        assert_eq!(out_b.exit_code, 0);
        assert!(String::from_utf8_lossy(&out_a.stdout).contains("a_to_b"));
        assert!(String::from_utf8_lossy(&out_b.stdout).contains("b_to_a"));
        let info_a = client_a_to_b.info().await.unwrap();
        let info_b = client_b_to_a.info().await.unwrap();
        assert_eq!(info_a.device_name, "NodeB");
        assert_eq!(info_b.device_name, "NodeA");

        task_a.abort();
        task_b.abort();
        ep_a.close().await;
        ep_b.close().await;
    })
    .await
    .expect("direction symmetry test timed out");
}

#[tokio::test]
async fn net02_headless_tunnel_channels_without_desktop_video_session() {
    tokio::time::timeout(Duration::from_secs(40), async {
        let host = TestHost::start(
            "HeadlessHost",
            PeerPermissions {
                audit_read: true,
                ..Default::default()
            },
            None,
            true,
        )
        .await;

        let tunnel_conn = host
            .client_ep
            .connect_tunnel(host.host_ep.endpoint_addr())
            .await
            .unwrap();
        assert!(tunnel_conn.is_tunnel());
        assert_eq!(tunnel_conn.alpn(), ALPN_AETHER_TUNNEL_V1);
        let tunnel_video_probe = tunnel_conn.clone();
        let client = TunnelClient::new(tunnel_conn);
        let accepted = host.wait_for_accepted(1).await;
        assert!(accepted.iter().all(|c| c.is_tunnel()));
        let host_tunnel_probe = host.host_tunnel_conn();

        // Terminal + filesystem + agent hub operate concurrently over the single tunnel ALPN.
        let remote_root = host.temp.path().join("remote-ops");
        let remote_root_s = remote_root.to_string_lossy().to_string();
        let (mkdir_res, exec_res, catalog_res) = tokio::join!(
            client.fs_mkdir(remote_root_s.clone()),
            client.exec_capture(echo_request("net02_headless_ok")),
            client.query_agent_catalog(AgentCatalogRequest { skill_filter: None })
        );
        mkdir_res.unwrap();
        let exec_out = exec_res.unwrap();
        assert_eq!(exec_out.exit_code, 0);
        assert!(String::from_utf8_lossy(&exec_out.stdout).contains("net02_headless_ok"));
        let catalog = catalog_res.unwrap();
        assert!(catalog.ok);
        assert!(catalog.hub_enabled);
        assert_eq!(catalog.device_name, "HeadlessHost");

        // File operations (list/rename/remove) remain on the same headless connection.
        let listing = client.fs_list(remote_root_s.clone()).await.unwrap();
        assert!(listing.ok);
        let renamed = host.temp.path().join("remote-ops-renamed");
        client
            .fs_rename(remote_root_s.clone(), renamed.to_string_lossy().to_string())
            .await
            .unwrap();
        let listing_after = client
            .fs_list(renamed.to_string_lossy().to_string())
            .await
            .unwrap();
        assert!(listing_after.ok);
        client
            .fs_remove(renamed.to_string_lossy().to_string(), true)
            .await
            .unwrap();

        // Agent RPC responds over the headless tunnel (real hub processing, deterministic error
        // for an unknown agent rather than a transport failure).
        let rpc = client
            .call_agent_rpc(jsonrpc_request("missing-agent"))
            .await
            .unwrap();
        assert!(!rpc.ok);
        assert!(
            rpc.jsonrpc_body.contains("-32002"),
            "unexpected rpc body: {}",
            rpc.jsonrpc_body
        );

        // Headless-only session: zero video frames or bytes emitted on either tunnel endpoint.
        assert_eq!(tunnel_video_probe.video_frames_sent(), 0);
        assert_eq!(tunnel_video_probe.video_bytes_sent(), 0);
        assert_eq!(host_tunnel_probe.video_frames_sent(), 0);
        assert_eq!(host_tunnel_probe.video_bytes_sent(), 0);

        // Open a desktop-ALPN connection, emit one synthetic frame, then close it. This proves
        // the video counters are live (non-zero on the video connection) while the headless
        // tunnel connection stays at zero and its terminal/fs/agent channels keep working.
        let desktop_conn = host
            .client_ep
            .connect(host.host_ep.endpoint_addr())
            .await
            .unwrap();
        assert!(!desktop_conn.is_tunnel());
        let accepted = host.wait_for_accepted(2).await;
        assert_eq!(accepted.iter().filter(|c| !c.is_tunnel()).count(), 1);
        let host_desktop_probe = host.host_desktop_conn();

        let payload = b"net02_synthetic_video_frame";
        let mut video_tx = desktop_conn.video_sender();
        let report = video_tx
            .send_frame(
                VideoDeliveryMode::RelayCancellableStream,
                FecFrameDescriptor {
                    frame_id: 1,
                    display_id: 0,
                    codec: VideoCodec::Hevc,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: true,
                    timestamp_us: 1_000_000,
                },
                1_500,
                payload,
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(report.disposition, FrameDisposition::Sent);
        // MoQ frame writes complete asynchronously; the counter is incremented only after the
        // stream write/finish succeeds, so poll briefly for the completed-write count.
        let mut frames_sent = desktop_conn.video_frames_sent();
        for _ in 0..200 {
            if frames_sent == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            frames_sent = desktop_conn.video_frames_sent();
        }
        assert_eq!(frames_sent, 1);
        assert_eq!(desktop_conn.video_bytes_sent(), payload.len() as u64);
        desktop_conn.close(0, b"video-toggle-off");
        tokio::time::timeout(Duration::from_secs(5), host_desktop_probe.closed())
            .await
            .expect("desktop connection close did not propagate");

        // Other channels remain unaffected after the desktop/video connection closes.
        let exec_after = client
            .exec_capture(echo_request("net02_after_video_off"))
            .await
            .unwrap();
        assert_eq!(exec_after.exit_code, 0);
        assert!(String::from_utf8_lossy(&exec_after.stdout).contains("net02_after_video_off"));
        let catalog_after = client
            .query_agent_catalog(AgentCatalogRequest { skill_filter: None })
            .await
            .unwrap();
        assert!(catalog_after.ok);
        let listing_after_video = client
            .fs_list(host.temp.path().to_string_lossy().to_string())
            .await
            .unwrap();
        assert!(listing_after_video.ok);

        // Tunnel connection video counters remain zero throughout.
        assert_eq!(tunnel_video_probe.video_frames_sent(), 0);
        assert_eq!(tunnel_video_probe.video_bytes_sent(), 0);
        assert_eq!(host_tunnel_probe.video_frames_sent(), 0);
        assert_eq!(host_tunnel_probe.video_bytes_sent(), 0);

        host.stop().await;
    })
    .await
    .expect("net02 headless test timed out");
}

async fn loopback_desktop_pair(
    label: &str,
) -> (
    TempDir,
    AetherEndpoint,
    AetherEndpoint,
    AetherConnection,
    AetherConnection,
    String,
) {
    let temp = TempDir::new(label);
    let host_key = SecretKey::generate();
    let client_key = SecretKey::generate();
    let client_id = client_key.public().to_string();
    let mut host_cfg = TransportConfig::loopback();
    host_cfg.allowed_peer_ids.push(client_id.clone());
    let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
        .await
        .unwrap();
    let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
        .await
        .unwrap();
    let (host_res, client_res) = tokio::join!(
        host_ep.accept_once(),
        client_ep.connect(host_ep.endpoint_addr())
    );
    let host_conn = host_res.unwrap();
    let client_conn = client_res.unwrap();
    (temp, host_ep, client_ep, host_conn, client_conn, client_id)
}

// Each scenario owns an independent registry and loopback endpoints. Keep its
// timeout local so DNS/interface setup and close latency on a previous
// Windows endpoint cannot consume another scenario's assertion window.
#[tokio::test]
async fn net01_desktop_registry_expires_sessions() {
    tokio::time::timeout(Duration::from_secs(30), async {
        // --- Expiry of the active desktop session is enforced by the shared tick helper. ---
        let (temp, host_ep, client_ep, host_conn, client_conn, client_id) =
            loopback_desktop_pair("desktop-expiry").await;
        let audit_logger = AuditLogger::new(temp.path().join("audit.jsonl"));
        let mut acl = PeerAcl::default();
        acl.insert(&client_id, PeerPermissions::default(), Some(1_000));
        let registry = DesktopSessionRegistry::new();
        let view_only = Arc::new(AtomicBool::new(false));
        let live = Arc::new(RwLock::new(PeerPermissions::default()));
        let (sid, mut stop_rx, replaced) = registry.install_session(
            &client_id,
            host_conn.clone(),
            Arc::clone(&view_only),
            Arc::clone(&live),
            PeerPermissions::default(),
        );
        assert_eq!(replaced, None);
        assert_eq!(registry.active_session_id(), Some(sid));

        assert!(registry
            .enforce_authorization(&acl, 999, Some(&audit_logger))
            .is_none());
        let rev = registry
            .enforce_authorization(&acl, 1_000, Some(&audit_logger))
            .expect("expired active desktop session must be terminated");
        assert_eq!(rev.session_id, sid);
        assert_eq!(rev.action, "desktop_access_expired");
        assert!(registry.active_session_id().is_none());
        stop_rx.changed().await.unwrap();
        assert_eq!(
            *stop_rx.borrow(),
            aether_core::transport::iroh_backend::DesktopSessionState::Stopped
        );
        tokio::time::timeout(Duration::from_secs(5), client_conn.closed())
            .await
            .expect("expired desktop connection must be closed");
        let (close_code, close_reason) = client_conn
            .application_close_reason()
            .expect("expiry close must carry an application close reason");
        assert_eq!(close_code, 403);
        assert!(close_reason.contains("expired"));
        let entries = audit_logger.read_recent(50);
        assert!(entries.iter().any(|e| {
            e.action == "desktop_access_expired"
                && !e.allowed
                && e.peer_id.starts_with("peer#")
                && !e.peer_id.contains(&client_id)
        }));
        client_ep.close().await;
        host_ep.close().await;
        drop(temp);
    })
    .await
    .expect("desktop registry test timed out");
}

#[tokio::test]
async fn net01_desktop_registry_revokes_only_current_reconnection() {
    tokio::time::timeout(Duration::from_secs(30), async {
        // --- Same-peer reconnect: an old task finishing must not clear the new slot. ---
        let (temp2, host_ep2, client_ep2, host_conn1, client_conn1, client_id2) =
            loopback_desktop_pair("desktop-reconnect").await;
        let (temp2b, host_ep3, client_ep3, host_conn2, _client_conn2, _other_client_id) =
            loopback_desktop_pair("desktop-reconnect-2").await;
        let registry2 = DesktopSessionRegistry::new();
        let (sid1, mut stop1, _) = registry2.install_session(
            &client_id2,
            host_conn1,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(PeerPermissions::default())),
            PeerPermissions::default(),
        );
        let old_input_blocked = registry2.active_view_only_flag().unwrap();
        assert!(!old_input_blocked.load(std::sync::atomic::Ordering::Acquire));
        let (sid2, _stop2, replaced) = registry2.install_session(
            &client_id2,
            host_conn2,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RwLock::new(PeerPermissions::default())),
            PeerPermissions::default(),
        );
        assert_eq!(replaced, Some(sid1));
        assert!(old_input_blocked.load(std::sync::atomic::Ordering::Acquire));
        let new_input_blocked = registry2.active_view_only_flag().unwrap();
        assert!(!new_input_blocked.load(std::sync::atomic::Ordering::Acquire));
        stop1.changed().await.unwrap();
        assert_eq!(
            *stop1.borrow(),
            aether_core::transport::iroh_backend::DesktopSessionState::Replaced
        );
        tokio::time::timeout(Duration::from_secs(5), client_conn1.closed())
            .await
            .expect("replaced desktop connection must be closed");
        assert_eq!(
            client_conn1.application_close_reason(),
            Some((409, "desktop_session_replaced".to_string()))
        );
        assert!(!registry2.finish_session(sid1));
        assert_eq!(registry2.active_session_id(), Some(sid2));
        let mut acl2 = PeerAcl::default();
        acl2.insert(&client_id2, PeerPermissions::default(), None);
        acl2.remove(&client_id2);
        let rev2 = registry2
            .enforce_authorization(&acl2, now_unix_secs(), None)
            .expect("removing the peer must close the replacement session");
        assert!(new_input_blocked.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(rev2.session_id, sid2);
        assert_eq!(rev2.action, "desktop_access_revoked");
        assert!(!registry2.finish_session(sid2));
        assert!(registry2.active_session_id().is_none());
        client_ep2.close().await;
        host_ep2.close().await;
        client_ep3.close().await;
        host_ep3.close().await;
        drop(temp2);
        drop(temp2b);
    })
    .await
    .expect("desktop registry test timed out");
}

#[tokio::test]
async fn net01_desktop_registry_revokes_on_permission_narrowing() {
    tokio::time::timeout(Duration::from_secs(30), async {
        // --- Permission narrowing closes the session; widening updates live permissions. ---
        let (temp3, host_ep4, client_ep4, host_conn3, _client_conn3, client_id3) =
            loopback_desktop_pair("desktop-narrow").await;
        let registry3 = DesktopSessionRegistry::new();
        let live3 = Arc::new(RwLock::new(PeerPermissions::default()));
        let (sid3, _stop3, _) = registry3.install_session(
            &client_id3,
            host_conn3,
            Arc::new(AtomicBool::new(false)),
            Arc::clone(&live3),
            PeerPermissions::default(),
        );
        let mut acl3 = PeerAcl::default();
        acl3.insert(&client_id3, PeerPermissions::view_only(), None);
        let rev3 = registry3
            .enforce_authorization(&acl3, now_unix_secs(), None)
            .expect("narrowing input_control must revoke the desktop session");
        assert_eq!(rev3.session_id, sid3);
        assert_eq!(rev3.action, "desktop_access_revoked");
        assert!(rev3.reason.contains("input_control"));
        assert!(registry3.active_session_id().is_none());
        client_ep4.close().await;
        host_ep4.close().await;
        drop(temp3);
    })
    .await
    .expect("desktop registry test timed out");
}

#[tokio::test]
async fn net01_desktop_registry_widens_permissions_without_disconnect() {
    tokio::time::timeout(Duration::from_secs(30), async {
        // Widening while active: no disconnect, live policy updated, view-only remains false
        // only when the new permissions allow input.
        let (temp4, host_ep5, client_ep5, host_conn4, _client_conn4, client_id4) =
            loopback_desktop_pair("desktop-widen").await;
        let registry4 = DesktopSessionRegistry::new();
        let live4 = Arc::new(RwLock::new(PeerPermissions::view_only()));
        let (sid4, _stop4, _) = registry4.install_session(
            &client_id4,
            host_conn4,
            Arc::new(AtomicBool::new(true)),
            Arc::clone(&live4),
            PeerPermissions::view_only(),
        );
        let mut acl4 = PeerAcl::default();
        acl4.insert(&client_id4, PeerPermissions::default(), None);
        assert!(registry4
            .enforce_authorization(&acl4, now_unix_secs(), None)
            .is_none());
        assert_eq!(registry4.active_session_id(), Some(sid4));
        assert!(live4.read().unwrap().input_control);
        assert!(registry4.is_active_input_allowed());
        assert!(registry4.finish_session(sid4));
        client_ep5.close().await;
        host_ep5.close().await;
        drop(temp4);
    })
    .await
    .expect("desktop registry test timed out");
}

#[tokio::test]
async fn net01_desktop_registry_capability_scoped_reconnect_and_zero_escalation() {
    tokio::time::timeout(Duration::from_secs(30), async {
        // A paired identity reconnects with only its persisted capability scope.
        let (temp, host_ep, client_ep, host_conn, client_conn, client_id) =
            loopback_desktop_pair("desktop-scope-reconnect").await;
        let mut scope = deny_all_permissions();
        scope.desktop_view = true;
        scope.clipboard = true;
        let mut cfg = DeskAppConfig::default();
        assert!(cfg.add_allowed_peer_with_permissions(&client_id, "viewer", scope));
        let acl = Arc::new(RwLock::new(PeerAcl::from_entries(&cfg.allowed_peers)));

        // Every capability is resolved independently from the persisted scope.
        for capability in PeerCapability::ALL {
            let expected = capability == PeerCapability::DesktopView
                || capability == PeerCapability::Clipboard;
            assert_eq!(
                acl.read()
                    .unwrap()
                    .has_capability(&client_id, capability, 100),
                expected,
                "scope mismatch for {}",
                capability.field_name()
            );
            assert_eq!(
                cfg.has_peer_capability_at(&client_id, capability, 100),
                expected
            );
        }
        // Missing capabilities are rejected with a stable reason (zero escalation).
        for capability in PeerCapability::ALL {
            let allowed = capability == PeerCapability::DesktopView
                || capability == PeerCapability::Clipboard;
            let resolved = acl
                .read()
                .unwrap()
                .resolve_capability(&client_id, capability, 100);
            assert_eq!(resolved.is_ok(), allowed);
            if let Err(reason) = resolved {
                assert!(reason.contains(capability.field_name()));
            }
        }

        // Reconnect installs a desktop session using the persisted scope.
        let registry = DesktopSessionRegistry::new();
        let installed = registry
            .install_session_authorized(&acl, 100, &client_id, host_conn.clone())
            .expect("desktop_view grant allows desktop reconnect");
        assert_eq!(installed.permissions, scope);
        assert!(installed
            .view_only_flag
            .load(std::sync::atomic::Ordering::Acquire));
        assert!(!registry.is_active_input_allowed());
        assert_eq!(registry.active_session_id(), Some(installed.session_id));

        // A Viewer override can only narrow the Host scope, never widen it.
        let mut viewer_scope = PeerPermissions::paired();
        viewer_scope.input_control = true;
        let narrowed = aether_core::app_config::narrow_with_viewer_override(scope, viewer_scope);
        assert_eq!(narrowed, scope);
        let mut deny_clipboard = scope;
        deny_clipboard.clipboard = false;
        let narrowed = aether_core::app_config::narrow_with_viewer_override(scope, deny_clipboard);
        assert!(!narrowed.clipboard);
        assert!(narrowed.desktop_view);

        // Narrowing the stored scope immediately revokes the active session and closes the socket.
        cfg.allowed_peers[0].permissions = deny_all_permissions();
        acl.write().unwrap().replace_entries(&cfg.allowed_peers);
        let rev = registry
            .enforce_authorization(&acl.read().unwrap(), 100, None)
            .expect("zero-capability narrowing must terminate the session");
        assert_eq!(rev.action, "desktop_access_revoked");
        assert!(rev.reason.contains("desktop_view") || rev.reason.contains("clipboard"));
        assert!(registry.active_session_id().is_none());
        tokio::time::timeout(Duration::from_secs(5), client_conn.closed())
            .await
            .expect("old desktop connection must be closed on narrowing");
        let (close_code, _) = client_conn
            .application_close_reason()
            .expect("narrowing close carries a reason");
        assert_eq!(close_code, 403);

        // Reconnecting with the narrowed scope is refused; no capability was restored.
        let second = registry
            .install_session_authorized(&acl, 100, &client_id, host_conn.clone())
            .err()
            .expect("zero-capability peer must not reconnect");
        assert!(second.contains("desktop_view"));
        assert!(registry.active_session_id().is_none());

        // Restoring only desktop_view reconnects with view-only, still zero input/IO/agent.
        let mut view_only = deny_all_permissions();
        view_only.desktop_view = true;
        cfg.allowed_peers[0].permissions = view_only;
        acl.write().unwrap().replace_entries(&cfg.allowed_peers);
        let reconnected = registry
            .install_session_authorized(&acl, 101, &client_id, host_conn.clone())
            .expect("screen-only reconnect succeeds");
        assert_eq!(reconnected.permissions, view_only);
        assert!(!reconnected.permissions.input_control);
        assert!(!reconnected.permissions.agent_hub);
        assert!(!reconnected.permissions.remote_terminal);
        assert!(!reconnected.permissions.file_transfer);
        assert!(!reconnected.permissions.port_forward);
        assert!(!reconnected.permissions.audio);
        assert!(reconnected
            .view_only_flag
            .load(std::sync::atomic::Ordering::Acquire));

        client_ep.close().await;
        host_ep.close().await;
        drop(temp);
    })
    .await
    .expect("desktop capability scope reconnect test timed out");
}

#[tokio::test]
async fn net01_desktop_registry_unpair_and_repair_never_restores_old_connection() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (temp, host_ep, client_ep, host_conn, client_conn, client_id) =
            loopback_desktop_pair("desktop-unpair-repair").await;
        let mut cfg = DeskAppConfig::default();
        cfg.confirm_pairing(&client_id, "first").unwrap();
        // Fresh consent is the minimal screen-only scope.
        assert_eq!(
            cfg.permissions_for_peer(&client_id),
            pairing_default_permissions()
        );
        let acl = Arc::new(RwLock::new(PeerAcl::from_entries(&cfg.allowed_peers)));
        let registry = DesktopSessionRegistry::new();
        let installed = registry
            .install_session_authorized(&acl, 1, &client_id, host_conn.clone())
            .unwrap();
        assert!(installed.permissions.desktop_view);
        assert!(!installed.permissions.agent_hub);
        assert!(!installed.permissions.input_control);

        // Unpairing closes the active session and the old connection.
        assert!(cfg.remove_allowed_peer(&client_id));
        acl.write().unwrap().replace_entries(&cfg.allowed_peers);
        let rev = registry
            .enforce_authorization(&acl.read().unwrap(), 1, None)
            .expect("unpair must revoke the active session");
        assert_eq!(rev.action, "desktop_access_revoked");
        tokio::time::timeout(Duration::from_secs(5), client_conn.closed())
            .await
            .expect("old connection must stay closed after unpair");

        // Re-pairing the same identity creates a fresh minimal grant but never revives the old socket.
        cfg.confirm_pairing(&client_id, "second").unwrap();
        assert_eq!(
            cfg.permissions_for_peer(&client_id),
            pairing_default_permissions()
        );
        acl.write().unwrap().replace_entries(&cfg.allowed_peers);
        assert!(client_conn.is_closed());
        assert!(registry.active_session_id().is_none());

        // A fresh connection reconnects with only the minimal scope.
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        let new_host_conn = host_res.unwrap();
        let new_client_conn = client_res.unwrap();
        let reinstalled = registry
            .install_session_authorized(&acl, 2, &client_id, new_host_conn)
            .expect("re-paired identity reconnects");
        assert_eq!(reinstalled.permissions, pairing_default_permissions());
        assert!(!reinstalled.permissions.agent_hub);
        assert!(!reinstalled.permissions.audio);
        assert!(!reinstalled.permissions.remote_terminal);
        assert!(!reinstalled.permissions.file_transfer);
        assert!(!reinstalled.permissions.port_forward);
        assert!(!reinstalled.permissions.power_control);
        assert!(!reinstalled.permissions.audit_read);

        new_client_conn.close(0, b"done");
        client_ep.close().await;
        host_ep.close().await;
        drop(temp);
    })
    .await
    .expect("desktop unpair/re-pair test timed out");
}

#[tokio::test]
async fn net01_desktop_registry_legacy_restricted_record_not_upgraded_and_expiry_closes() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (temp, host_ep, client_ep, host_conn, client_conn, client_id) =
            loopback_desktop_pair("desktop-legacy-scope").await;
        // Legacy partial record: missing fields fail closed, explicit view/audio kept as-is.
        let legacy_json = format!(
            r#"{{"allowed_peers":[{{
                "id":"{client_id}","label":"Legacy",
                "permissions":{{"desktop_view":true,"audio":true,"power_control":false}},
                "expires_at_unix": 500
            }}]}}"#
        );
        let cfg: DeskAppConfig = serde_json::from_str(&legacy_json).unwrap();
        let acl = Arc::new(RwLock::new(PeerAcl::from_entries(&cfg.allowed_peers)));
        {
            let guard = acl.read().unwrap();
            assert!(guard.has_capability(&client_id, PeerCapability::DesktopView, 499));
            assert!(guard.has_capability(&client_id, PeerCapability::Audio, 499));
            for capability in PeerCapability::ALL {
                if capability != PeerCapability::DesktopView && capability != PeerCapability::Audio
                {
                    assert!(
                        !guard.has_capability(&client_id, capability, 499),
                        "legacy record must not grant {}",
                        capability.field_name()
                    );
                }
            }
            // Exact expiry boundary denies everything.
            for capability in PeerCapability::ALL {
                assert!(!guard.has_capability(&client_id, capability, 500));
            }
        }
        let registry = DesktopSessionRegistry::new();
        let installed = registry
            .install_session_authorized(&acl, 499, &client_id, host_conn.clone())
            .expect("legacy desktop_view grant installs");
        assert!(installed.permissions.audio);
        assert!(!installed.permissions.input_control);
        assert!(!installed.permissions.agent_hub);
        assert!(installed
            .view_only_flag
            .load(std::sync::atomic::Ordering::Acquire));

        // Expiry tick at the exact boundary closes the session and connection.
        let rev = registry
            .enforce_authorization(&acl.read().unwrap(), 500, None)
            .expect("expiry boundary must revoke the session");
        assert_eq!(rev.action, "desktop_access_expired");
        tokio::time::timeout(Duration::from_secs(5), client_conn.closed())
            .await
            .expect("expired desktop connection must be closed");

        // Re-pairing the same identity does not restore old audio/expiry or widen to full.
        let mut upgraded = cfg.clone();
        upgraded.confirm_pairing(&client_id, "").unwrap();
        assert_eq!(
            upgraded.permissions_for_peer(&client_id),
            pairing_default_permissions()
        );
        assert!(!upgraded.permissions_for_peer(&client_id).audio);
        assert_eq!(upgraded.allowed_peers[0].expires_at_unix, None);

        client_ep.close().await;
        host_ep.close().await;
        drop(temp);
    })
    .await
    .expect("desktop legacy scope test timed out");
}

fn jsonrpc_request(agent_id: &str) -> AgentRpcRequest {
    AgentRpcRequest {
        agent_id: agent_id.into(),
        jsonrpc_body: serde_json::json!({
            "jsonrpc": "2.0",
            "id": "net0102-rpc",
            "method": "tasks/get",
            "params": { "id": "missing-task" }
        })
        .to_string(),
        caller_agent: None,
        trace_id: Some("net0102-trace".into()),
        hop_count: 0,
    }
}

fn is_permission_message(err: &aether_core::CoreError) -> bool {
    matches!(err, aether_core::CoreError::PermissionDenied(msg) if msg.contains("权限"))
        || matches!(err, aether_core::CoreError::Tunnel(msg) if msg.contains("权限"))
}
