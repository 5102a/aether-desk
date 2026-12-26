//! Opt-in, local-only pair of desktop runtimes. Uses the native capture and
//! decoder, never sends input and never saves frames. Run with a fresh, empty
//! AETHER_CONFIG_DIR and the desktop-test binary's --ignored --exact filter.
use super::{grant, AetherEndpoint, AppConfig, Verdict};
use aether_core::{
    agent_hub::AgentHubService,
    audit::AssistCodeManager,
    platform::privacy::PrivacyCurtainController,
    transport::{session::TransportConfig, SecretKey},
};
use aether_desk_runtime::{
    backend::{start_host_service, start_viewer_session},
    HostStatus, RuntimeEvent, RuntimeEventSender,
};
use anyhow::Context;
use std::time::{Duration, Instant};
use tokio::{runtime::Handle, sync::mpsc, time::timeout};

fn events() -> (RuntimeEventSender, mpsc::UnboundedReceiver<RuntimeEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        RuntimeEventSender::from_fn(move |event| tx.send(event).is_ok()),
        rx,
    )
}

async fn direction(
    host_key: &SecretKey,
    viewer_key: &SecretKey,
    view_only: bool,
) -> anyhow::Result<()> {
    let rt = Handle::current();
    let host = AetherEndpoint::bind(TransportConfig::loopback(), Some(host_key.clone())).await?;
    let viewer =
        AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key.clone())).await?;
    let mut cfg = AppConfig {
        device_name: "Pair test".into(),
        allow_relay_fallback: false,
        allow_relay_media: false,
        backup_relay_urls: vec![],
        relay_url: String::new(),
        enable_audio: false,
        enable_clipboard_sync: false,
        disable_os_input: false,
        enable_virtual_display: false,
        ..Default::default()
    };
    cfg.agent_hub.enabled = false;
    let hub = AgentHubService::new(
        host.endpoint_id().to_string(),
        &cfg,
        Some(host_key.clone()),
        AppConfig::agent_artifacts_dir(),
        None,
    );
    let (tx, mut rx) = events();
    let service = start_host_service(
        &rt,
        host_key.clone(),
        Some(host.clone()),
        cfg.clone(),
        PrivacyCurtainController::new(),
        AssistCodeManager::default(),
        hub,
        tx,
    );
    let direct = loop {
        match rx.recv().await.context("host stopped")? {
            RuntimeEvent::HostStateChanged(HostStatus::Listening { direct_addrs, .. })
                if !direct_addrs.is_empty() =>
            {
                break direct_addrs[0].clone()
            }
            RuntimeEvent::HostStateChanged(HostStatus::Error(reason)) => anyhow::bail!("{reason}"),
            _ => {}
        }
    };
    let inbox = host.pairing_inbox().context("no consent inbox")?;
    for allow in [false, true] {
        let started = Instant::now();
        let decision = async {
            while !matches!(
                rx.recv().await.context("host stopped")?,
                RuntimeEvent::HostPairingChanged { arriving: true }
            ) {}
            let list = inbox.requests();
            anyhow::ensure!(list.len() == 1 && list[0].peer == viewer.endpoint_id().to_string());
            let elapsed = started.elapsed().as_millis();
            inbox
                .decide(list[0].ticket, allow, |peer| {
                    grant(&mut cfg, peer, view_only)?;
                    service.set_peer_permissions(&cfg.allowed_peers);
                    service.set_allowed_peer_ids(cfg.active_allowed_peer_ids());
                    Ok(())
                })
                .map_err(anyhow::Error::msg)?;
            eprintln!("allow={allow} inbox_ms={elapsed}");
            Ok::<(), anyhow::Error>(())
        };
        let mut delivered = false;
        let (verdict, result) = tokio::join!(
            viewer.request_pairing(host.endpoint_addr(), || delivered = true),
            decision
        );
        result?;
        assert!(delivered && inbox.requests().is_empty());
        assert_eq!(
            verdict?,
            if allow {
                Verdict::Accepted
            } else {
                Verdict::Declined
            }
        );
        assert_eq!(cfg.allowed_peers.len(), usize::from(allow));
    }
    let (tx, mut video) = events();
    let start = Instant::now();
    let handle = start_viewer_session(
        &rt,
        viewer_key.clone(),
        Some(viewer.clone()),
        cfg,
        host.endpoint_id().to_string(),
        direct,
        tx,
    )?;
    let mut connected = false;
    let mut frames = 0;
    loop {
        match video.recv().await.context("viewer stopped")? {
            RuntimeEvent::ViewerConnected(info) => {
                let access = info.desktop_access.context("missing desktop access")?;
                assert!(!access.audio && !access.clipboard && !access.privacy_screen);
                assert_eq!(access.input_control, !view_only);
                assert_eq!(info.host_id, host.endpoint_id().to_string());
                if view_only {
                    service.set_active_input_allowed(true);
                    assert!(!service.is_active_input_allowed());
                }
                connected = true;
                eprintln!(
                    "view_only={view_only} size={}x{} codec={:?}",
                    info.display_width, info.display_height, info.codec
                );
            }
            RuntimeEvent::ViewerVideoFrameReady if handle.take_latest_frame().is_some() => {
                assert!(connected);
                frames += 1;
                if frames == 1 {
                    eprintln!("first_frame_ms={}", start.elapsed().as_millis());
                }
                if frames == 60 {
                    service.set_peer_permissions(&[]);
                    service.set_allowed_peer_ids(vec![]);
                }
            }
            RuntimeEvent::ViewerDisconnected(_) => {
                anyhow::ensure!(frames >= 60, "disconnected after {frames} frames");
                assert!(handle.reliable_tx.is_closed() && handle.pointer_tx.is_closed());
                assert!(handle.take_latest_frame().is_none());
                eprintln!("frames={frames} revoked=true input_closed=true");
                break;
            }
            RuntimeEvent::ViewerReconnecting(_) => anyhow::bail!("must not retry a revocation"),
            _ => {}
        }
    }
    service.stop();
    viewer.close().await;
    host.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
// reason: requires a GUI login, a disposable profile, capture permission and hardware video.
#[ignore = "captures the local desktop with consent and decodes it on loopback"]
async fn bidirectional_desktop_consent_stream_and_revoke() -> anyhow::Result<()> {
    let root = std::env::var("AETHER_CONFIG_DIR")?;
    anyhow::ensure!(
        !root.trim().is_empty() && std::fs::read_dir(&root)?.next().is_none(),
        "use a new empty test directory"
    );
    #[cfg(target_os = "macos")]
    {
        let access = aether_core::platform::macos::preflight_permissions();
        anyhow::ensure!(
            access.all_granted(),
            "check capture and accessibility permissions before running this test"
        );
    }
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    timeout(Duration::from_secs(30), direction(&a, &b, false)).await??;
    timeout(Duration::from_secs(30), direction(&b, &a, true)).await??;
    Ok(())
}
