//! Local fixture only. Never fetch a release or launch an installer.

use aether_core::updater::{check_for_update, UpdateCheckResult};
use aether_core::version::current_release_target;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn check(assets: Value) -> UpdateCheckResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/latest.json", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
        }
        let body = json!({"tag":"v99.0.0","version":"99.0.0","assets":assets}).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let result = check_for_update(Some(&url)).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    result
}

#[tokio::test]
async fn android_listing_never_supplies_a_desktop_update() {
    // Keep proxy overrides local to this test process, including under a system proxy.
    if std::env::var_os("AETHER_LOOPBACK_FIXTURE").is_none() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let status = command
            .arg("--nocapture")
            .env("AETHER_LOOPBACK_FIXTURE", "1")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let apk = json!({
        "archive_name":"mobile.apk", "archive_url":"https://example.invalid/mobile.apk",
        "archive_sha256":"a".repeat(64)
    });
    assert!(check(json!({"android-arm64": apk})).await.asset.is_none());

    let target = current_release_target();
    let desktop = json!({
        "archive_name":"desktop.tar.gz", "archive_url":"https://example.invalid/desktop.tar.gz",
        "archive_sha256":"b".repeat(64)
    });
    let with_apk = check(json!({(target):desktop, "android-arm64":apk})).await;
    let without_apk = check(json!({(target):desktop})).await;
    for update in [with_apk, without_apk] {
        assert!(update.update_available);
        let asset = update.asset.unwrap();
        assert_eq!(asset.archive_name, "desktop.tar.gz");
        assert_eq!(asset.archive_url, "https://example.invalid/desktop.tar.gz");
        assert_eq!(asset.archive_sha256, "b".repeat(64));
    }
}
