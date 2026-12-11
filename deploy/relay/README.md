# Private `iroh-relay` Deployment Kit (AetherDesk Route A2)

AetherDesk prioritizes **direct P2P QUIC (`DirectP2p` + SIMD FEC)** whenever NAT traversal succeeds, and transparently falls back to a self-hosted **`iroh-relay` (v1.6+)** over HTTPS/TLS 443 (`RelayFallback` + zero-FEC MoQ cancellable frame streams) when either peer sits behind strict symmetric NAT or a UDP-restricted corporate network.

## Files

- [iroh-relay.toml](iroh-relay.toml): Verified `iroh-relay 1.6.0` server configuration (`iroh-relay-v3`, QAD UDP/7842 for NAT hole-punching, Let's Encrypt TLS 443, access control).
- [docker-compose.yml](docker-compose.yml): Single-command container deployment reading `IROH_RELAY_ACCESS_TOKEN` from a local untracked `.env` file.
- [Caddyfile](Caddyfile): Optional reverse-proxy snippet if port 443 is already shared with Caddy on your VPS.

## Recommended Topology

1. **Staging / Immediate Verification (`relay-vps`)**: Already verified live behind Caddy (`versions 1.1` reverse proxy to `https://127.0.0.1:3341` + `cert_mode = "Reloading"` + QAD `7842/udp`, protected by `IROH_RELAY_ACCESS_TOKEN` in `/opt/aether-relay/.env`). Once P2P punches through via QAD, media traffic bypasses the relay completely.
2. **Production Low-Latency Relay**: Domestic lightweight cloud VPS (1C/1G, 10–30 Mbps, ~¥50–150/year) with a domain pointing to port `443/tcp` + `7842/udp`.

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
3. Verify the relay responds cleanly on HTTPS/443:
   ```bash
   curl -i https://relay.example.com/
   ```
4. Pass `--relay-url https://relay.example.com/ --relay-token <TOKEN>` to both `aether-host` and `aether-viewer` (or switch `[access]` to `allowlist = ["<HOST_ID>", "<VIEWER_ID>"]` for tokenless Ed25519 allowlisting).

## Security Baseline

- Relay servers only forward QUIC **TLS 1.3 ciphertext**; they cannot decrypt video, input, or clipboard traffic.
- Always restrict relay access via `access.allowlist` or `access.shared_token` so third parties cannot consume your VPS bandwidth.
- Never commit `.env`, TLS private keys, or device Ed25519 keys into Git.
