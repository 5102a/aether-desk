# Private `iroh-relay` Deployment Kit (AetherDesk Route A2)

AetherDesk prioritizes **direct P2P QUIC (`DirectP2p` + SIMD FEC)** whenever NAT traversal succeeds, and transparently falls back to a self-hosted **`iroh-relay` (v1.6+)** over HTTPS/TLS 443 (`RelayFallback` + zero-FEC MoQ cancellable frame streams) when either peer sits behind strict symmetric NAT or a UDP-restricted corporate network.

## Files

- [aether-relay-deploy.sh](aether-relay-deploy.sh): One-command deploy kit (`command`, `deploy`, `health`): preflight checks, config rendering, token handling, single-project compose start and health verification.
- [iroh-relay.toml](iroh-relay.toml): Verified `iroh-relay 1.6.0` server configuration (`iroh-relay-v3`, QAD UDP/7842 for NAT hole-punching, Let's Encrypt TLS 443, access control).
- [docker-compose.yml](docker-compose.yml): Single-command container deployment reading `IROH_RELAY_ACCESS_TOKEN` from a local untracked `.env` file.
- [Caddyfile](Caddyfile): Optional reverse-proxy snippet if port 443 is already shared with Caddy on your VPS.

## One-Command Deploy (NET-04)

The deploy kit removes hand-editing of `iroh-relay.toml` and `.env`. It is a single Bash
script using the existing templates listed above.

### 1. Generate the deployment command (on any machine with the repo)

```bash
bash deploy/relay/aether-relay-deploy.sh command \
  --domain relay.mydomain.com \
  --acme-email ops@mydomain.com \
  --server root@relay.mydomain.com
```

This prints one command that streams `deploy/relay/` to the server and runs `deploy` there.
Use `--mode local` to run a local `sudo bash` command on the server itself, `--stack-dir`
to override `/opt/aether-relay`, and `--token-source` to choose how the relay token is
supplied. Placeholder domains/emails (`example.com`, IP literals, `localhost`) are rejected.
Add `--json` for machine-readable output.

### 2. Run the command on the Linux server

The server must be a dedicated/clean Linux host with Docker Engine, the Docker Compose
plugin, `iproute2` (`ss`), `coreutils`, `awk`, `curl` and `openssl`, and DNS `A`/`AAAA`
recording `relay.mydomain.com` pointing at the server (pass `--expect-ip` for 1:1 NAT).
External firewall/security groups must allow `80/tcp` (ACME HTTP-01), `443/tcp` (HTTPS
relay transport) and `7842/udp` (QUIC Address Discovery for NAT hole-punching).

`deploy` checks preconditions before writing anything: Docker/Compose availability, `ss`,
DNS resolution matching this server's IP, and that TCP 80/443 and UDP 7842 are free
(the running relay's own bindings are allowed on repeat runs). Blockers exit with code 2
and print a `code`, `reason` and `remediation` (text or `--json`). On success it renders
the config, writes a 600 `.env`, starts the single container `aether-iroh-relay` in compose
project `aether-relay`, and prints `status: deployed|unchanged`.

Token sources (`--token-source`):

- `generate` (default): generates a 32-byte random token on the server.
- `env:<VAR>`: reads the token from environment variable `VAR` on the server.
- `file:/abs/path`: reads the token from a `600`/`400` file on the server.

Token values are never accepted as command-line arguments and never appear in argv,
stdout, stderr, state files or the generated command. They live only in the 600 `.env`
file and the container environment (readable by root/Docker users through `docker inspect`).

Repeat runs are idempotent: identical config and `.env` are preserved (`status: unchanged`)
and no duplicate service is created. Modified parameters against existing files are blocked
with `existing_config_differs` and old files are only backed up to `*.bak` when `--reconfigure`
is passed. An existing valid token is preserved; a different `env:`/`file:` token triggers
`token_conflict` unless `--rotate-token` backs up `.env` to `.env.bak` and replaces it.
After rotation both peers must be given the new token.

### 3. Check health

```bash
sudo bash /opt/aether-relay/aether-relay-deploy.sh health --stack-dir /opt/aether-relay
# or: ... health --stack-dir /opt/aether-relay --json
```

`health` exits 0 only when every check passes (`RESULT: HEALTHY`); any failure exits 1
(`RESULT: UNHEALTHY`). It verifies stack files and state metadata, rendered config fields,
`.env` permissions and token shape, exactly one compose container with the expected
name/image/port bindings and matching token hash, local listeners on 80/tcp, 443/tcp and
7842/udp, TLS chain/hostname/expiry/SAN, `GET /ping` returning 200/204, and plain
`GET /relay` returning 400 (a 200 there means port 443 is served by another application).
It does not accept HTTP 200 alone as healthy. Protocol-level token rejection is not visible
to plain HTTP requests and remains covered by the `relay_probe` exercise below.

### Verified and not yet verified

- Offline deterministic tests (`scripts/tests/test_net04_relay_deploy_contracts.py`, run by
  CI discovery) use synthetic `docker`/`ss`/`getent`/`ip`/`openssl`/`curl`/`stat` shims in
  temporary directories to cover: generated command shape and argument rejection, deploy
  blockers (missing Docker/Compose/`ss`, unresolved/mismatched DNS, busy ports), file
  rendering, idempotent repeat, config drift/`--reconfigure`, token conflict/rotation,
  token non-leakage to stdout/argv/state/logs, and health pass/fail cases including an
  HTTP-200-but-wrong-endpoint case.
- Not verified by that suite: execution on a real clean Linux server with a real Docker
  daemon, real image pull, Let's Encrypt issuance/renewal, real TLS certificates, IPv6 SAN
  and external firewall/security-group rules; two authorized peers transferring via this
  relay; the deploy kit does not configure clients or replace `relay_probe`.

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
- Never commit `.env`, `.env.bak`, TLS private keys, or device Ed25519 keys into Git.
- The deploy kit keeps tokens out of argv, stdout/stderr, generated commands and state
  files; the 600 `.env` and container environment are the only places holding the token.
  `docker inspect` can read container environment variables for root/Docker-group users.
