# Contributing to AetherDesk

Thank you for your interest in contributing to AetherDesk!

## Prerequisites

- **Rust**: `>= 1.95` (dependency MSRV; `rust-toolchain.toml` pins the toolchain to 1.100.1; install `rustfmt` and `clippy` via `rustup`). The 1.95 MSRV is a declared value only: CI pins 1.100.1 and does not run a 1.95 job.
- **Python 3.11+**: used by local verification (`scripts/verify.py`), meta-gate (`scripts/meta_gate.py`), and license notice generation.
- **Platform SDKs**:
  - **Windows**: Visual Studio 2022 Build Tools (MSVC + Windows 10/11 SDK).
  - **macOS**: Xcode Command Line Tools (`ScreenCaptureKit`, `VideoToolbox`, `Metal`, `CGEvent`).
  - **Linux**: `pkg-config`, `libasound2-dev`, X11/Wayland/Vulkan development headers (see `.github/workflows/ci.yml`).
  - **Android**: JDK 17, Android SDK 35, NDK r27, `cargo-ndk`.
  - **iOS**: macOS + Xcode and XcodeGen (see `.github/workflows/ios-device.yml` for the tested build environment).

## From a branch to a pull request

Start from the latest `main` in the upstream repository. Use a fork if needed. Keep one intent per PR. Use `type/short-topic` with exactly one ASCII slash in the short branch name, regardless of the author or tool. Choose the type by the change. Use lowercase English letters and digits in the topic, with at least one letter and single hyphens between words. Examples include `fix/relay-reconnect` and `docs/branch-naming`. Avoid extra prefixes or levels such as `fix/relay/reconnect` and number-only topics such as `fix/123`. Keep personal details out of names and leave published history intact.

The PR gate accepts `feat`, `fix`, `docs`, `refactor`, `test`, `chore`, `ci`, `build`, `perf`, `style` or `revert` as branch and commit types. Use the short name without a remote or ref prefix. The gate checks the first line of each new non-merge commit. Use `type(scope): summary` or `type: summary`, with an optional `!` before the colon. A scope must be nonempty and contain no whitespace, parentheses or colon. Use one space before a nonempty summary in any language. For example, `fix(android): reject unsigned APKs` passes and `fix(): missing scope` fails.

Reviewers assess clarity, intent and risk. Describe observable changes, explain recovery when relevant and document breaking changes in a `BREAKING CHANGE:` footer. These are review guidelines. The title check only validates structure.

For [protected governance changes](docs/control-partition.md), every branch commit, including merges on that branch, needs one of the exact prefixes `ci:`, `chore(harness):` or `build(gate):`. Use `ci: check APK identity before upload`. The title `ci(android): change gate` fails the prefix check. Keep workflow, verification and license-tool changes separate from product code. For a breaking governance change keep the prefix and use the footer. Only the general title rule skips commits with multiple parents. GitHub’s synthetic merge preview is outside the PR commit range. Ordinary commits by bots and single-parent titles starting with `Merge` get no exemption.

Keep [English](README.md) and [简体中文](README.zh-CN.md) in sync when changing features, commands, distribution or safety guidance.

## Code and review

- Use Rust `snake_case` for functions and modules and `UpperCamelCase` for types. Propagate typed errors with `Result` and `?`. In desktop UI code use `DeskAppConfig` for persisted state. Keep wire formats in `aether-protocol` and transport authorization in `aether-transport`.
- Give each async task, stream and listener an owner. Handle disconnect and cancellation, bound waits in tests and release resources on failure. See [ActiveLocalForward](crates/aether-core/src/tunnel.rs) for a handle that stops work on drop.
- Follow [UI conventions](AGENTS.md) and [design tokens](design/DESIGN.md). Check permission denial and revocation on mobile. Test serialized output with synthetic values. Keep credentials, private keys, `.env` files, real peer IDs, private network addresses, personal paths and raw diagnostic data out of commits and logs.
- Update `Cargo.lock` when dependency resolution changes. When the FFI changes, regenerate UniFFI bindings from the Rust source using the platform build commands. For packaging changes, compare shipped [third-party notices](THIRD_PARTY_NOTICES.txt) against [the license generator](packaging/licenses/generate.py) using `cargo-about` 0.9.3 and the target triple. Never add signing material to build fixtures.

### How to read an automated review

See [review roles and configuration](docs/pr-review.md) for the scope of each review and how to read the results.

The optional [PR reviewer](.github/workflows/pr-agent-review.yml) is paused. When enabled, it checks the public diff when the maintainer opens a ready pull request from this repository or marks a draft ready. Later pushes by the maintainer trigger another review while the PR remains ready. GitHub Actions posts line comments and keeps one summary per PR.

For a reconnect defect, include a test that verifies input stops when a session ends. No comment can establish physical device behavior. After verifying and committing an eligible fix, local Codex can reply as the maintainer in the open bot thread. The bot can close its own thread only after verifying the fix. If someone replies manually, a maintainer verifies and closes the discussion. Check the reviewed commit and follow up on missing evidence or disputed findings. Forks require separate maintainer review and cannot use the credentialed workflow. Bot comments do not count as approvals.

## Verification and merge

Run these commands from the root, after fetching `main`. If `origin` is your fork, run `git fetch upstream main` and substitute `upstream/main` below.

```sh
python scripts/verify.py
python scripts/meta_gate.py --base origin/main --head HEAD --branch "$(git branch --show-current)"
```

The first runs `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked` and static guards. For quick feedback use `python scripts/verify.py --static-only` or `cargo test --locked -p aether-core`. Stage new files before checking tracked files. Supply `--branch` to include the PR naming checks locally. Fast Gate uses the event’s short head name and base/head SHAs with the base revision of the gate. A proposed gate change is also exercised separately on its own PR. Never suppress a failure or drop assertions to pass a gate. Explain any justified `#[allow]` or `#[ignore]` with a same-line or preceding-line `// reason:` comment.

Use the [PR template](.github/PULL_REQUEST_TEMPLATE.md). Include relevant failing cases, expected result, commands and exit codes, and untested platforms. For state, access or update changes run `cargo test --locked -p aether-core`. Show interruption, recovery and retained configuration with disposable data. On Windows with JDK 17 and SDK 35 set `JAVA_HOME` and `ANDROID_HOME` and run `./scripts/tests/android-apk.ps1` for offline install rejection. This test never calls ADB or signs a package. Verify device compatibility separately. For gate changes run `python -I .github/workflows/tests/test_pr_gate.py`. Use [release fixtures](.github/workflows/release/README.md) for signing and asset checks.

The Fast Gate in [CI](.github/workflows/ci.yml) runs trusted baseline checks before its build steps. Parallel jobs cover desktops for Windows x86_64, Linux x86_64 and macOS arm64, Android debug packaging and unsigned iOS device builds. Branch protection requires Fast Gate, all three desktop jobs, the Android and iOS builds and `CI Complete`. Arrange independent review of the current change. The optional reviewer does not replace any required check. Review all applicable results and rerun on the updated combination after a base change. Obtain required reviews, including [code owners](.github/CODEOWNERS) where applicable, and resolve discussions before merging. Signing and release are separate operations. Report vulnerabilities [privately](SECURITY.md).

## Licensing

By contributing to AetherDesk, you agree that your contributions will be dual-licensed under **MIT OR Apache-2.0** (`LICENSE-MIT` and `LICENSE-APACHE`).
