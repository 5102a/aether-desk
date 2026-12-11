# Contributing to AetherDesk

Thank you for your interest in contributing to AetherDesk!

## Prerequisites

- **Rust**: `>= 1.91` (`rustfmt` and `clippy` components installed via `rustup`).
- **Python 3**: used by local verification (`scripts/verify.py`), meta-gate (`scripts/meta_gate.py`), and license notice generation.
- **Platform SDKs**:
  - **Windows**: Visual Studio 2022 Build Tools (MSVC + Windows 10/11 SDK).
  - **macOS**: Xcode Command Line Tools (`ScreenCaptureKit`, `VideoToolbox`, `Metal`, `CGEvent`).
  - **Linux**: `pkg-config`, `libasound2-dev`, X11/Wayland/Vulkan development headers (see `.github/workflows/ci.yml`).
  - **Android**: JDK 17, Android SDK 35, NDK r27, `cargo-ndk`.
  - **iOS**: macOS + Xcode 16+ (for `apps/ios`).

## Development Workflow

1. Fork the repository and create a feature branch from `main`.
2. Follow the UI design tokens and guidelines in `AGENTS.md` and `design/DESIGN.md` for desktop/mobile UI changes.
3. Keep changes scoped and atomic. Do not mix product feature changes with CI/governance/gate changes in the same PR.
4. Run the zero-argument local verification entrypoint before opening a PR:

   ```bash
   python scripts/verify.py
   ```

   This executes formatting checks (`cargo fmt --all -- --check`), strict linting (`cargo clippy --workspace --all-targets -- -D warnings`), locked workspace tests (`cargo test --workspace --locked`), and static boundary/leakage checks.
5. For PRs targeting `main`, CI also enforces `python3 scripts/meta_gate.py --base origin/main` to prevent test weakening, unapproved suppression attributes, boundary bypasses, and accidental secret leakage.

## Coding Standards

- Keep `Cargo.lock` updated whenever `Cargo.toml` dependencies change, and verify with `--locked`.
- Do not add `#[allow(...)]` or `#[ignore]` without a clear justification comment explaining why the exception is necessary.
- Never commit private keys (`*.key`, `*.pem`, `*.p12`), `.env` files, personal VPS/LAN IPs, or local absolute paths.
- Follow conventional commit prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).

## Licensing

By contributing to AetherDesk, you agree that your contributions will be dual-licensed under **MIT OR Apache-2.0** (`LICENSE-MIT` and `LICENSE-APACHE`).
