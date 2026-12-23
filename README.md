# AetherDesk

English · [简体中文](README.zh-CN.md) · [Full documentation on GitHub](https://github.com/5102a/aether-desk#readme)

AetherDesk lets you work on another computer through a remote desktop, a terminal or a file transfer. The Rust engine prefers a direct connection. You can also use a private relay when the two devices cannot reach each other directly.

Start with the [platform table](#choose-a-build) or [try the command line](#build-and-check-locally) without connecting to another device. Only use AetherDesk on systems you are authorized to control.

## Choose a build

Use the [release page](https://github.com/5102a/aether-desk/releases) to check what a specific tag actually ships. Replace `<tag>` with the tag including its leading `v`. CI artifacts are for testing.

| Platform | Package and limits |
| --- | --- |
| Windows x86_64 | Run `AetherDesk-<tag>-windows-x86_64-setup.exe` after verification. The optional host service runs as LocalSystem. A viewer does not require this service. |
| macOS | Choose `AetherDesk-<tag>-macos-arm64.dmg` for Apple silicon or `AetherDesk-<tag>-macos-x86_64.dmg` for Intel. Drag the app to Applications. On a host, allow Screen Recording for capture and Accessibility for input. |
| Linux x86_64 | Extract `AetherDesk-<tag>-linux-x86_64.tar.gz` into a separate directory. Linux hosts currently lack live desktop capture. Input uses X11's `xdotool`. Native Wayland input is unavailable. |
| Android arm64 | Only consider `AetherDesk-<tag>-android-arm64.apk` when the release explicitly includes Android and you can verify its signer. Camera access is for QR scanning. Screen sharing needs system capture consent and a foreground service. Remote touch and navigation actions such as Back and Home need Accessibility. |
| iOS and iPadOS | Source builds only. CI checks an unsigned arm64 device app. Installation requires signing and device provisioning. Allow local network access for LAN connections. |

### Verify before installing

1. Download the file, `SHA256SUMS.txt` and the platform's third-party notices from the same release. Compare the exact filename and full SHA-256 digest. Replace `FILE` with your download path. Use `Get-FileHash -Algorithm SHA256 -LiteralPath FILE` in PowerShell, `shasum -a 256 FILE` on macOS or `sha256sum FILE` on Linux.
2. A matching checksum alone cannot authenticate a publisher. Check the source commit and [release provenance](.github/workflows/release/README.md). Stop if expected evidence is missing or the operating system rejects the package.
3. For Android, run `aapt dump badging FILE` and confirm the package ID is `com.aetherdesk`. Run `apksigner verify --verbose --print-certs FILE` from Android SDK Build Tools 35.0.0. Require exit code 0 and compare the signer certificate SHA-256 with an independently trusted release fingerprint. Without a trusted match, leave the APK uninstalled.

If an update is interrupted, keep the existing app and data. Verify a fresh desktop package separately and restore a complete trusted copy with its configuration if needed. Avoid mixing files across versions. On Android, keep the original installation and do not clear its data.

## First connection

When both desktops support workbench approval, enable the host service and copy the host's pairing link under Add Device. Paste it on the viewer and choose Add. For an existing device, choose Request access. The link alone grants no access.

On the host, verify the applicant's full device ID through another trusted channel before choosing Allow or Deny on its workbench card. A pending request expires on disconnect or after ten minutes. Approval grants only screen viewing and keyboard/mouse input until revoked in the host's authorization list. If the reply is interrupted, check that list before retrying. Older clients, mobile apps and headless hosts do not support this card flow.

1. Open AetherDesk on both devices. The **host** is the computer you want to reach. The **viewer** controls it. Verify the viewer's Ed25519 endpoint ID through a separate trusted channel before adding it to the host allowlist. An empty allowlist denies access.
2. Add the host on the viewer, verify its ID and start a session. Grant only the features you need. Input, audio, clipboard, files, terminal access and forwarding can expose data or services to the other device.
3. If the terminal works but the screen is blank, check capture permissions and the network path. Desktop media over a relay is off by default (`allow_relay_media = false`). A terminal connection can succeed while screen capture waits for a direct path.
4. To withdraw access, disconnect on the host, remove the viewer from its allowlist and check that it cannot reconnect. Stop screen sharing and revoke unused permissions.

## Build and check locally

From the repository root, use [rustup](https://rustup.rs/) with Rust 1.95 or later (dependency MSRV; `rust-toolchain.toml` pins the toolchain to 1.100.1), `rustfmt`, `clippy` and Python 3.11+. Windows builds need MSVC and the Windows SDK. On macOS install Xcode Command Line Tools. For Linux packages see [CI](.github/workflows/ci.yml). The first build may download dependencies.

```sh
cargo test --locked -p aether-protocol --test compat_vectors
cargo run --locked -p aether-viewer -- --help
```

Expect the protocol compatibility tests to pass and the viewer to print usage and exit. Neither command starts a remote session. Use the following command to build the desktop app and both command-line tools.

The desktop uses Tauri. Install Node.js 22 and the pnpm version pinned in package.json. Linux also needs the WebKitGTK development packages listed in CI. Launch `target/debug/AetherDesk` (add `.exe` on Windows) with embedded assets. Pass `--release` for a release build.

```sh
python3 scripts/build_desktop.py
```

Run `python scripts/verify.py` for the workspace checks. To isolate a failure, run the individual steps.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
python scripts/verify.py --static-only
```

Mobile development uses JDK 17, Android SDK 35, NDK r27 and `cargo-ndk` for Android, or macOS, Xcode and XcodeGen for iOS. The [Android](apps/android/README.md) and [iOS](apps/ios/README.md) build notes are in Chinese.

Before Android validation, optionally [prioritize SDK regression tests offline](docs/sdk-regression.md). Keep the full build and test plan.

## How it works

- **Transport.** `DirectP2p` uses QUIC datagrams, adaptive SIMD forward error correction and one-way delay feedback. Where relay media is enabled, `RelayFallback` uses cancellable per-frame streams without that FEC layer. See the [private relay guide](deploy/relay/README.md) for a relay-only probe.
- **Desktop video.** The initial target was a Windows RTX 4090 viewer controlling an Apple M2 Pro Mac. Codec negotiation depends on both ends. The Apple silicon profile supports HEVC 10-bit 4:2:0. Compatible Windows NVENC hosts can also negotiate 4:4:4. `StillRefinement` can send lossless RGB updates for static text.
- **Screen-free access.** The `aether-tunnel/1` protocol supports `exec`, interactive PTYs via `shell` (for example, `zsh` or `pwsh` with tools such as `vim` and `tmux`), TCP forwarding with `forward -L` or `-R`, and `push` and `pull` transfers with BLAKE3 or SHA-256 integrity checks. It requires no SSH server. Host policy restricts forwarding targets to loopback by default.
- **Code map.** [crates](crates/) contains the protocol, transport, media, platform backends, renderer, session core and UniFFI bridge. [apps](apps/) contains the Tauri + HeroUI desktop client, host and viewer tools, Kotlin/Compose Android app and SwiftUI iOS app. See [icons](assets/icon/), [packaging](packaging/) and the [architecture specification in Chinese](docs/SPEC.md). The [installation and recovery guide in Chinese](docs/installation.md) covers platform-specific troubleshooting.

For development, `aether-viewer service install` creates a macOS LaunchAgent. The [Windows two-machine script](scripts/dual-dev-test.ps1) accepts `-Target` and `-RemoteRepo` or `AETHERDESK_TEST_TARGET` and `AETHERDESK_MAC_REPO`. Use only an authorized, isolated test pair. By default it builds and installs Windows binaries, which can stop the local app and service. It also pulls code on the Mac, builds, replaces and re-signs the app, enables host autostart when a configuration exists and restarts the app. With `-SkipMacDeploy`, only the target is required. Add `-SkipWindowsBuild` to skip local installation too. Remote session tests still run.

## Privacy, support and licensing

Session traffic is encrypted end to end. Direct file transfers and port forwarding can use AES-256-GCM over TCP with keys negotiated over authenticated QUIC. A relay can observe addresses, timing and traffic volume. Desktop update checks contact GitHub or your configured manifest server. Desktop configuration omits relay tokens on save. Mobile clients keep default and device-specific tokens in memory. Re-enter them after restart in settings or the device details. Keep tokens out of relay URLs. Protect device keys, backups and invitations. Older files or shared links may contain credentials.

Use [Issues](https://github.com/5102a/aether-desk/issues) for ordinary bugs. Include the version, platform and steps to reproduce. Desktop diagnostics redact common identifiers, tokens, home paths and IPv4 addresses. Inspect them before sharing. Read the [security policy](SECURITY.md) and report vulnerabilities [privately](https://github.com/5102a/aether-desk/security/advisories/new).

See [Contributing](CONTRIBUTING.md), the [Code of Conduct](CODE_OF_CONDUCT.md) and [third-party notices](THIRD_PARTY_NOTICES.txt). Workspace packages are available under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). These licenses do not grant trademark rights to the AetherDesk name or logo.
