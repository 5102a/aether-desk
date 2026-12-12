//! Verify an isolated, token-authenticated relay with two ephemeral endpoints.
use std::{env, error::Error, time::Duration};

use aether_protocol::{
    wire::{encode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload},
    ALPN_AETHER_V2,
};
use iroh::{endpoint::presets, Endpoint, RelayMap, RelayMode};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

async fn endpoint(map: RelayMap) -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .relay_mode(RelayMode::Custom(map))
        .alpns(vec![ALPN_AETHER_V2.to_vec()])
        .bind()
        .await?)
}

async fn probe() -> Result<()> {
    let url = url::Url::parse(&env::var("AETHER_PROBE_URL")?)?;
    if url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !(url.scheme() == "https"
            || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
    {
        return Err("use an HTTPS origin or HTTP on 127.0.0.1".into());
    }
    let token = env::var("AETHER_PROBE_TOKEN")?;
    if token.trim().is_empty() {
        return Err("missing probe token".into());
    }
    let map = RelayMap::try_from_iter([url.as_str()])?.with_auth_token(token);
    let host = endpoint(map.clone()).await?;
    let viewer = endpoint(map).await?;
    tokio::join!(host.online(), viewer.online());
    let (incoming, outgoing) = tokio::join!(
        async {
            host.accept()
                .await
                .ok_or("listener closed")?
                .await
                .map_err(Box::<dyn Error>::from)
        },
        viewer.connect(host.addr(), ALPN_AETHER_V2)
    );
    let (server, client) = (incoming?, outgoing?);
    if server.remote_id() != viewer.id() || client.remote_id() != host.id() {
        return Err("unexpected peer".into());
    }

    for (tx, rx, is_reply) in [(&client, &server, false), (&server, &client, true)] {
        let frame = encode_datagram_payload(
            DatagramHeader {
                kind: DatagramKind::PingProbe,
                flags: 0,
                sequence: 1,
                timestamp_us: 1,
            },
            &PingProbePayload {
                probe_id: 1,
                is_reply,
                sender_timestamp_us: 1,
                echoed_timestamp_us: 0,
            },
        )?;
        tx.send_datagram(frame.clone())?;
        if rx.read_datagram().await? != frame {
            return Err("incorrect probe payload".into());
        }
        if !tx
            .paths()
            .iter()
            .any(|path| path.is_selected() && path.is_relay())
            || tx.paths().iter().any(|path| path.is_ip())
        {
            return Err("missing selected relay or unexpected IP path".into());
        }
    }
    tokio::join!(host.close(), viewer.close());
    println!("PASS AetherDesk v2 relay-only ping and reply (two selected relay paths)");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), probe()).await?
}
