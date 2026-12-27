//! Opt-in real device check. Use an isolated, view-only test host and a key
//! already allowed there. Restart that host once after the first picture.
#![cfg(any(target_os = "macos", target_os = "windows"))]

use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

use aether_core::transport::identity::load_or_generate_secret_key;
use aether_desk_runtime::{
    backend::start_viewer_session, AppConfig, RuntimeEvent, RuntimeEventSender,
};
use tokio::sync::mpsc;

#[tokio::test(flavor = "multi_thread")]
// reason: requires an authorized live viewer, hardware decoder and a controlled host restart.
#[ignore = "requires an authorized desktop test host and an external transport interruption"]
async fn viewer_recovers_real_video_after_host_restart() -> anyhow::Result<()> {
    let key = PathBuf::from(env::var("AETHER_TEST_VIEWER_KEY")?);
    anyhow::ensure!(key.is_file(), "provide a pre-authorized test key");
    let cfg = AppConfig {
        device_name: "AD-Recovery-Test".into(),
        enable_audio: false,
        enable_clipboard_sync: false,
        allow_relay_fallback: false,
        relay_url: String::new(),
        backup_relay_urls: vec![],
        ..Default::default()
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let started = Instant::now();
    let handle = start_viewer_session(
        &tokio::runtime::Handle::current(),
        load_or_generate_secret_key(&key)?,
        None,
        cfg,
        env::var("AETHER_TEST_HOST_ID")?,
        env::var("AETHER_TEST_HOST_ADDR")?,
        RuntimeEventSender::from_fn(move |event| tx.send(event).is_ok()),
    )?;
    // A competing, explicitly started viewer must keep the host slot. The old
    // client may not enter recovery and repeatedly kick out the new one.
    let expect_replaced = env::var("AETHER_TEST_EXPECT_REPLACED").as_deref() == Ok("1");
    let mut connected = false;
    let mut pictures = 0;
    let mut retry = 0;
    let mut resumed = false;
    let mut restored = 0;
    let mut stopped = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(70);
    loop {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await?
            .ok_or_else(|| anyhow::anyhow!("viewer event stream ended"))?;
        let ms = started.elapsed().as_millis();
        match event {
            RuntimeEvent::ViewerConnected(_) => {
                assert!(!connected);
                connected = true;
            }
            RuntimeEvent::ViewerReconnecting(attempt) => {
                assert!(!expect_replaced, "must not redial after replacement");
                assert!(pictures > 0 && !stopped);
                assert!(attempt > retry && attempt <= 3);
                assert!(handle.reliable_tx.is_closed() && handle.pointer_tx.is_closed());
                assert!(handle.take_latest_frame().is_none());
                retry = attempt;
                eprintln!("reconnecting {attempt} at {ms} ms");
            }
            RuntimeEvent::ViewerResumed(_) => {
                assert!(retry > 0 && !stopped);
                resumed = true;
                eprintln!("new handshake at {ms} ms");
            }
            RuntimeEvent::ViewerVideoFrameReady if handle.take_latest_frame().is_some() => {
                assert!(connected);
                if !resumed {
                    pictures += 1;
                    if pictures == 1 {
                        eprintln!("initial picture at {ms} ms");
                    }
                } else {
                    restored += 1;
                    if restored == 1 {
                        eprintln!("restored picture at {ms} ms");
                    }
                    if restored == 30 {
                        stopped = true;
                        handle.disconnect();
                    }
                }
            }
            RuntimeEvent::ViewerDisconnected(reason) => {
                if expect_replaced {
                    assert!(pictures > 0 && retry == 0);
                    assert_eq!(reason, "另一条远控连接已接管会话");
                    assert!(handle.reliable_tx.is_closed() && handle.pointer_tx.is_closed());
                    assert!(handle.take_latest_frame().is_none());
                    break;
                }
                anyhow::ensure!(stopped && restored >= 30, "unexpected disconnect: {reason}");
                assert_eq!(reason, "已主动断开连接");
                eprintln!("received {pictures} initial and {restored} restored pictures");
                break;
            }
            _ => {}
        }
    }
    Ok(())
}
