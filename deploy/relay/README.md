# Private `iroh-relay` Deployment Kit (AetherDesk Route A2)

AetherDesk prioritizes **direct P2P QUIC (`DirectP2p` + SIMD FEC)** whenever NAT traversal succeeds, and transparently falls back to a self-hosted **`iroh-relay` (v1.6+)** over HTTPS/TLS 443 (`RelayFallback` + zero-FEC MoQ cancellable frame streams) when either peer sits behind strict symmetric NAT or a UDP-restricted corporate network.

## Files

- [iroh-relay.toml](iroh-relay.toml): Verified `iroh-relay 1.6.0` server configuration (`iroh-relay-v3`, QAD UDP/7842 for NAT hole-punching, Let's Encrypt TLS 443, access control).
- [docker-compose.yml](docker-compose.yml): Single-command container deployment reading `IROH_RELAY_ACCESS_TOKEN` from a local untracked `.env` file.
- [Caddyfile](Caddyfile): Optional reverse-proxy snippet if port 443 is already shared with Caddy on your VPS.

## Quick Deploy Steps (Linux VPS)

1. Point DNS `A` / `AAAA` record of `relay.example.com` to the VPS public IP and open firewall ports:
   - `80/tcp` (ACME HTTP-01 challenge)
   - `443/tcp` (HTTPS relay transport)
   - `7842/udp` (QUIC Address Discovery for P2P NAT hole-punching)
2. Copy `deploy/relay/` to `/opt/aether-relay`, replace `relay.example.com` and `admin@example.com` in `iroh-relay.toml`, and create an untracked `.env` file:
   ```bash
   echo "IROH_RELAY_ACCESS_TOKEN=$(openssl rand -hex 32)" > .env
   chmod 600 .env
   docker compose up -d
   ```
3. Check the listener and TLS certificate. An HTTP response only confirms the web endpoint is reachable. Before sending user traffic, verify an authenticated relay session as described below.
4. Configure both peers with the same relay URL and provide the token through the client secret configuration. Never paste it in a URL, issue or command history.

## Isolated relay acceptance

Use a disposable server with a fresh token. Keep production credentials, real peers and public discovery out of the test. Build the probe from the repository root:

```sh
cargo build --locked -p aether-transport --example relay_probe
```

For a local test, create this separate config in a private temporary directory. Use a free loopback port and change both entries together.

```toml
enable_relay = true
enable_quic_addr_discovery = false
enable_metrics = false
http_bind_addr = "127.0.0.1:3340"
relay_urls = ["http://127.0.0.1:3340/"]
min_protocol_version = "iroh-relay-v3"
[access]
shared_token = ["replaced-at-startup"]
```

With iroh-relay 1.6.0, set `IROH_RELAY_ACCESS_TOKEN` in the server process to the disposable token. Run `iroh-relay --dev --config-path PATH` with that config only. In a separate probe process set `AETHER_PROBE_TOKEN` to the same value and `AETHER_PROBE_URL` to `http://127.0.0.1:3340/`. Run `target/debug/examples/relay_probe`. For an isolated TLS deployment use its HTTPS origin and repeat the checks with normal certificate validation.

The probe allows one relay, disables IP transports at both ends, uses fresh endpoint identities, negotiates the AetherDesk v2 ALPN and exchanges a ping datagram and reply. Success requires the expected peers, exact payloads and a selected relay path in both directions. A missing path, a direct path or the 20-second timeout fails the check. This covers transport, not screen capture, input or QAD.

| Exercise | Required result |
| --- | --- |
| Fresh server and matching token | Exit 0 and a relay-only PASS line |
| Wrong token while listener remains healthy | Nonzero exit. A success indicates an access-control problem |
| Stop only the disposable server and rerun | Nonzero exit |
| Restore the known-good config and token, restart and rerun | Exit 0 on a new session |

If recovery fails, check relay URL and port, proxy upgrade support, certificate name and token source in that order. Restore the previous configuration and image together, keeping the certificate volume. Repeat both the positive and denial cases before routing traffic. Stop the disposable instance, discard its token and remove only its temporary files.

## Security Baseline

- Relay servers only forward QUIC **TLS 1.3 ciphertext**; they cannot decrypt video, input, or clipboard traffic.
- Always restrict relay access via `access.allowlist` or `access.shared_token` so third parties cannot consume your VPS bandwidth.
- Never commit `.env`, TLS private keys, or device Ed25519 keys into Git.
