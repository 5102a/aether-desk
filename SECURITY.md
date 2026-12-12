# Security Policy

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, discussions, or pull requests.**

Instead, please report them privately via [GitHub Security Advisories](https://github.com/5102a/aether-desk/security/advisories/new).

Please include as much of the following information as possible:

- Affected component (`aether-desk`, `aether-host`, `aether-viewer`, `aether-transport`, `aether-platform`, `aether-core`, Android, iOS, or relay deployment).
- Affected version / git commit SHA and OS / architecture.
- Reproduction steps using synthetic devices and data. Exclude private keys, relay tokens, pairing links, QR codes, unredacted logs and configuration backups.
- Potential impact (e.g., unauthorized remote control, privilege escalation, credential leakage, or denial of service).

## Response SLA

- **Acknowledgement**: within **3 business days**.
- **Initial triage & severity assessment**: within **7 calendar days**.
- **Fix & coordinated disclosure target**: within **30 calendar days** for Critical/High issues and **60 calendar days** for Medium/Low issues (negotiable for complex cross-platform fixes).

## Supported Versions

| Version | Supported |
| --- | --- |
| `0.5.x` (latest release on `main`) | Yes |
| `< 0.5.0` | No — please upgrade to the latest release |

## Security Boundaries & Threat Model

AetherDesk is a remote desktop and remote terminal application. Users and auditors should be aware of the following security boundaries:

1. **Cryptographic Peer Allowlist (Zero-Trust Default Deny)**
   - Every device generates a local Ed25519 identity key (`device.key`) stored in the user configuration directory.
   - Host daemons enforce an explicit `allowed_peer_ids` allowlist and reject all peers when the allowlist is empty.
2. **End-to-End Encryption**
   - Both direct P2P QUIC sessions and relay-backed sessions are end-to-end encrypted with QUIC TLS 1.3. Self-hosted `iroh-relay` servers only forward opaque ciphertext.
3. **Privileged Host Services (Windows `SYSTEM` Service & macOS LaunchAgent)**
   - Optional Windows `AetherDeskService` runs under `LocalSystem` to support lock-screen and UAC secure-desktop rendering/input injection, with restricted service DACL/SDDL policies (`crates/aether-platform/src/windows_sddl.rs`).
   - Any bug allowing unauthenticated callers or low-privilege local users to escalate privileges, tamper with `device.key` / `app-config.json`, or inject unauthorized input is treated as **Critical/High severity**.
4. **Credential & Diagnostic Hygiene**
   - Desktop configuration omits `relay_token` when saving `app-config.json`. Android and iOS omit the device and default relay token fields from `aether_mobile_store.json`. Re-enter tokens after restarting. Previously saved files, backups and shared links may still contain credentials. Do not embed tokens in relay URLs. Rotate exposed tokens.
   - Review diagnostics before sharing. Desktop diagnostic bundles redact device hostnames, full EndpointIds, bearer/relay tokens, OS user home paths, and IPv4 addresses.
5. **Intended Use**
   - AetherDesk is strictly intended for authorized remote administration of your own devices. It intentionally displays visible host status indicators (tray/menu bar + local-only safety floating orb) and does not provide covert or stealth operation.
