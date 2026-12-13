//! Exercise public recovery paths without touching a running installation.

use std::fs;
use std::time::Duration;

use aether_core::app_config::DeskAppConfig;
use aether_core::transport::{
    iroh_backend::AetherEndpoint, session::TransportConfig, TransportError,
};
use aether_core::updater::{sha256_hex, verify_and_extract_tar_gz};
use flate2::{write::GzEncoder, Compression};

#[tokio::test]
async fn disconnected_viewer_cannot_reconnect_after_allowlist_revocation() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let peer = viewer.endpoint_id().to_string();
        host.set_allowed_peer_ids(vec![peer.clone()]);
        let (accepted, connected) =
            tokio::try_join!(host.accept_once(), viewer.connect(host.endpoint_addr())).unwrap();
        connected.close(0, b"interrupted");
        accepted.closed().await;

        host.set_allowed_peer_ids(vec![host.endpoint_id().to_string()]);
        let (denied, _) = tokio::join!(host.accept_once(), viewer.connect(host.endpoint_addr()));
        assert!(matches!(denied, Err(TransportError::UnauthorizedPeer(id)) if id == peer));

        host.set_allowed_peer_ids(vec![peer]);
        let (_, reconnected) =
            tokio::try_join!(host.accept_once(), viewer.connect(host.endpoint_addr())).unwrap();
        reconnected.close(0, b"done");
        viewer.close().await;
        host.close().await;
    })
    .await
    .expect("disconnect or reconnect timed out");
}

fn archive(byte: u8) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::none()));
    // Leave a substantial second entry so truncating the stream interrupts a partial extraction.
    for (name, data) in [
        ("AetherDesk", vec![byte; 64]),
        ("aether-host", vec![byte; 65536]),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, name, data.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn first_install_interruption_and_manual_rollback_preserve_config() {
    let root = std::env::temp_dir().join(format!("aether-recovery-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let stage = root.join("stage");
    let first = archive(1);
    let install = root.join("install");
    let installed = install.join("AetherDesk");
    let config = root.join("app-config.json");
    verify_and_extract_tar_gz(&first, &sha256_hex(&first), &install).unwrap();
    let mut settings = DeskAppConfig::load_or_default(&config);
    settings.device_name = "fixture".into();
    settings.save_to(&config).unwrap();
    let saved = fs::read(&config).unwrap();

    let candidate = archive(3);
    let partial = &candidate[..candidate.len() / 2];
    for digest in [sha256_hex(&candidate), sha256_hex(partial)] {
        assert!(verify_and_extract_tar_gz(partial, &digest, &stage).is_err());
        assert!(!stage.exists());
        assert_eq!(fs::read(&installed).unwrap(), vec![1; 64]);
        assert_eq!(fs::read(&config).unwrap(), saved);
    }

    verify_and_extract_tar_gz(&candidate, &sha256_hex(&candidate), &stage).unwrap();
    assert_eq!(fs::read(stage.join("AetherDesk")).unwrap(), vec![3; 64]);
    // Rehearse a manual rollback after interruption between file replacements.
    // Never launch the OS helper: it controls real services and processes.
    fs::copy(stage.join("AetherDesk"), &installed).unwrap();
    assert_eq!(fs::read(&installed).unwrap(), vec![3; 64]);
    assert_eq!(
        fs::read(install.join("aether-host")).unwrap(),
        vec![1; 65536]
    );
    verify_and_extract_tar_gz(&first, &sha256_hex(&first), &install).unwrap();
    assert_eq!(fs::read(&installed).unwrap(), vec![1; 64]);
    assert_eq!(
        fs::read(install.join("aether-host")).unwrap(),
        vec![1; 65536]
    );
    assert_eq!(
        DeskAppConfig::load_or_default(&config).device_name,
        "fixture"
    );
    assert_eq!(fs::read(&config).unwrap(), saved);
    fs::remove_dir_all(root).unwrap();
}
