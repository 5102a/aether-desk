//! Opt-in test using a disposable desktop identity. The tester makes an
//! explicit decision on the other computer and checks the returned verdict.
use aether_core::transport::{
    identity::{load_or_generate_secret_key, parse_endpoint_id},
    iroh_backend::{pairing::Verdict, AetherEndpoint},
    session::TransportConfig,
    EndpointAddr,
};
use std::{env, path::PathBuf, time::Duration};

#[tokio::test]
// reason: requires a separately running desktop and an explicit decision on its consent card.
#[ignore = "requires an isolated LAN desktop with its consent dialog open"]
async fn viewer_receives_explicit_host_verdict() -> anyhow::Result<()> {
    let path = PathBuf::from(env::var("AETHER_TEST_VIEWER_KEY")?);
    anyhow::ensure!(path.is_file(), "use a disposable test identity");
    let key = load_or_generate_secret_key(&path)?;
    let target = EndpointAddr::new(parse_endpoint_id(&env::var("AETHER_TEST_HOST_ID")?)?)
        .with_ip_addr(env::var("AETHER_TEST_HOST_ADDR")?.parse()?);
    let expected = match env::var("AETHER_TEST_VERDICT")?.as_str() {
        "view" => Verdict::Accepted,
        "deny" => Verdict::Declined,
        _ => anyhow::bail!("expected view or deny"),
    };
    let ep = AetherEndpoint::bind(
        TransportConfig {
            allow_relay_fallback: false,
            use_default_public_relays: false,
            ..Default::default()
        },
        Some(key),
    )
    .await?;
    let mut pending = false;
    let result = tokio::time::timeout(
        Duration::from_secs(120),
        ep.request_pairing(target, || {
            pending = true;
            eprintln!("waiting for host consent");
        }),
    )
    .await;
    ep.close().await;
    assert!(pending, "use a new or already revoked test identity");
    assert_eq!(result??, expected);
    Ok(())
}
