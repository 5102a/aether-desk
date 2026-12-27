# Changelog

All notable changes to AetherDesk will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

- Pair once on the host for all connection services. Update restricted grants explicitly. Unpairing closes that device’s active desktop, terminals and forwards.
- Retire assist codes and timed or view-only peer creation. Legacy restrictions remain in force. Use `peer add <ID> --confirm-pairing` for headless pairing.
- Android requires explicit inbound pairing. Devices saved only as outgoing targets must be confirmed in Settings before they can control this phone.

## [0.8.4] - 2026-12-19

### Fixed
- End mobile update checks after 20 seconds if the server stalls before or during the manifest download. Cancel the request and let the user retry without restarting the app.
- Enforce audio, clipboard and lock-screen permissions when preferences or shortcuts change during a session. Preserve input blocking for the host's configured privacy curtain.
- Leave disabled clipboards untouched and skip data copied before synchronization resumes.
- Refresh the per-user Windows installer version on startup when the running executable matches the registered installation.

## [0.8.3] - 2026-12-18

### Fixed
- Request local network access for Android 17 LAN sessions. Show the actual sharing and input permission state, and use a single outline around the expanded pairing card.
- Connect Android screen sharing and touch controls to the authorized desktop session. Keep unrelated tunnel probes and failed handshakes from interrupting the session.
- Correct pointer mapping on letterboxed video, release input on focus changes, and restore live preferences when clearing device overrides.
- Resume or end suspended desktop sessions from the workbench and clear disconnected sessions.

## [0.8.2] - 2026-12-18

### Fixed
- Shorten mobile connection and agent hints. Keep device names separate from confirmation text and full IDs.
- Label mobile tool previews explicitly so they do not report simulated operations as completed.

## [0.8.1] - 2026-12-18

### Fixed
- Keep desktop settings and topology tabs on one line. Prevent topology labels and device actions from overlapping in compact windows.
- Allow removing saved devices on desktop and mobile with confirmation. Preserve existing peer authorizations and handle failed saves.

## [0.8.0] - 2026-12-18

### Added
- Unified **AetherDesk Fusion · Spatial Bento Glass v2.0** multiplatform UI architecture across Desktop (`apps/desktop-tauri` + HeroUI v3 + `@aetherdesk/web-desktop`) and Mobile (`apps/mobile-rn` + HeroUI Native + Uniwind), sharing synchronized design tokens (`@aetherdesk/tokens`), Zod contracts (`@aetherdesk/contracts`), store/protocol core (`@aetherdesk/core`), and shared view models (`@aetherdesk/ui-shared`) (#49).
- Real native runtime bridges on Desktop (`aether-desktop-tauri` invoking `aether-desk-runtime` + `aether-host` / `aether-viewer`) and Mobile (`:aether-native` JNI / UniFFI bridge with 16 KB page-aligned `libaether_mobile_ffi.so` + hardware `AetherVideoSurfaceView`) (#49).
- Mobile Agent Hub QUIC FFI (`agent_hub_ffi.rs`) and Android client facade (`AetherAgentHubClient.kt`) for cross-device agent discovery and task dispatch (#50).
- Native mobile camera QR code scanner (`QrCameraScannerModal` via `expo-camera`, camera-only permission without microphone) and expandable self device QR business card (`QrMatrixSvg` via `qrcode` + `react-native-svg` + `expo-clipboard` copy/share) (#52).
- Production Android prebuild config plugin (`withAetherNative.js`) for fail-closed CI release signing, React Native 0.89 `MainActivity.kt` compatibility, and Light/Dark edge-to-edge system bar contrast styling (#52).

### Changed
- Polished desktop HeroUI v3 controls (replaced native HTML selects with HeroUI `Select`, removed pointer focus-ring retention on modal close, unified macOS-style thin overlay scrollbars) and mobile top/bottom safe-area & status/navigation bar contrast adaptation (#49).
- Release pipeline now builds and ships the unified HeroUI Tauri Desktop app across Windows / macOS (arm64 & x64) / Linux and the signed 16 KB-aligned HeroUI Mobile RN Android APK alongside `aether-client-sdk` AAR (#51).

## [0.7.0] - 2026-12-13

### Added
- Built-in P2P A2A (Agent2Agent) Agent Hub & Bridge over E2EE QUIC tunnels (`ALPN_AETHER_TUNNEL_V1`) with zero relay server modifications (#37):
  - Local bearer-authenticated HTTP/SSE A2A JSON-RPC 2.0 gateway (`127.0.0.1:17860`, `0600` `agent-hub.json`).
  - Zero-popup auto-waking local CLI adapters for `codex`, `claude`, `agy`, `custom-cli`, and upstream `a2a-http` proxy, with structured JSON error and stderr tail summarization.
  - Cross-device BLAKE3 artifact staging and QUIC pull (`aether://artifact/<endpoint_id>/<artifact_id>/<name>`).
  - CLI (`aether-viewer agent ...` with deduplicated `--stream` rendering) and standard MCP stdio server (`aether-viewer mcp-hub`).
  - Desktop Spatial Bento Glass `Agent 桥接` tab with per-saved-host discovery toggles, local agent registry, cross-device task dispatch, file attachment, and live streaming output.
- Additive Android SDK regression test advisory summaries (#36).

### Fixed
- Load sealed relay credentials via `DeskAppConfig::load_or_default` in `aether-viewer` tunnel CLI and preserve existing sealed `relay_token` across `DaemonRequest::UpdateConfig` IPC roundtrips (#37).

## [0.6.1] - 2026-12-13

### Added
- Hardware/NIC-bound sealed relay credential persistence (`relay-creds.sealed` via `ChaCha20-Poly1305` + `device.key` + per-physical-NIC key wrapping) so relay tokens survive upgrades and config edits without writing plaintext into `app-config.json` or triggering OS keychain prompts.
- Peer authorization expiry (`expires_at_unix`, default permanent or timed `--ttl 1h|24h|7d|30d|permanent`) and physical NIC binding (`--nic AA:BB:CC:DD:EE:FF`) with dynamic runtime expiry enforcement across `aether-host`, `aether-desk` GUI, and `aether-viewer peer`.
- Atomic `app-config.json` writes with automatic `.bak` fallback recovery so Host settings (`auto_start_host`, terminal/control/file permissions, peers, relays) are preserved across upgrades and unexpected restarts.
- Seamless self-update relaunch in `aether-viewer update`: automatically detects running GUI or Headless Daemon mode before swapping binaries and relaunches the same mode by default (with `--no-restart` opt-out).

### Fixed
- Read unstripped debug UniFFI metadata in `scripts/linux-build-sdk.sh --release` while still packaging the stripped release native library, enabling full 4-platform independent SDK releases (`sdk-v0.6.1`).

## [0.6.0] - 2026-12-13

### Added
- Priority multi-relay failover and Make-Before-Break automatic failback across desktop, mobile, and client SDKs (#15).
- Zero-Compose Android client SDK (`aether-client-sdk`) with multi-window concurrent streaming and cross-platform SDK spec (#18).
- Unified Apple Swift Package SDK (`AetherClientSDK` + `AetherClientSDKSwiftUI`) for iOS 16+, iPadOS 16+, and macOS 13+ with multi-platform XCFramework packaging (#19).
- Desktop/headless C99 ABI shared library (`aether-c-abi`) and Python SDK (`aether-client-sdk`) for Windows and Linux (#20).

### Fixed
- Removed deprecated `--config` override arguments for per-crate `uniffi.toml` across UniFFI 0.33 build scripts.
- Cleaned up Swift 6 concurrency isolation and `Sendable` closure-capture warnings in the iOS app (`AetherAppState` and `VideoToolboxStreamRenderer`).

## [0.5.1] - 2026-12-11

### Added
- Initial public open-source release baseline (`MIT OR Apache-2.0`).
- Cross-platform Rust remote desktop and zero-trust tunnel workspace (`aether-protocol`, `aether-transport`, `aether-media`, `aether-platform`, `aether-renderer`, `aether-core`, `aether-mobile-ffi`).
- Native desktop GUI (`AetherDesk` via `egui` + `wgpu`), headless daemon (`aether-host`), and full CLI (`aether-viewer`).
- Android Jetpack Compose client (16 KB ELF page-aligned `arm64-v8a` via UniFFI) and iOS SwiftUI client with unsigned CI verification.
- Explicit `schema_version` (`v2`) in `DeskAppConfig` with backward-compatible loading of legacy `v1` configurations.
- Open-source community and security governance documentation (`SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, issue/PR templates).

### Security & Privacy
- Prevented `relay_token` from being re-serialized in plaintext into `app-config.json` (supports legacy read and `AETHER_RELAY_TOKEN` environment injection).
- Redacted device hostnames, full EndpointIds, bearer/relay tokens, OS user home paths, and IPv4 addresses in exported diagnostic bundles.
- Removed silent fallback to the Android `debug` keystore in release builds (emits `app-release-unsigned.apk` when `ANDROID_KEYSTORE_PATH` is unset).
- Tracked `Cargo.lock` for reproducible locked builds across all platforms.
