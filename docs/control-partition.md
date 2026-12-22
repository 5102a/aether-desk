# AetherDesk Engineering Control Partition

This document defines the boundary between AetherDesk's **protected state/security kernel** and **replaceable application shells**, along with risk routing and Red/Green/Dispute rules.

## 1. Kernel vs. Replaceable Black-Box Partition

### Protected Kernel (White-Box, `CODEOWNERS`-Gated)

Changes to these paths can break wire compatibility, weaken cryptographic ACLs, escalate OS privileges, leak credentials, or alter supply-chain/gate enforcement:

| Domain | Protected Paths | Core Invariants |
| --- | --- | --- |
| Wire & Protocol | `crates/aether-protocol/` | Wire v1 discriminants, tags, and v2 skippable envelopes remain backward compatible. |
| Transport & ACL | `crates/aether-transport/src/{identity,session,iroh_backend,direct_p2p,relay_dialer}.rs` | Empty allowlist denies all peers; Ed25519 keys stay local; DNS anti-hijack resists Fake-IP/ULA. |
| Core State & Security | `crates/aether-core/src/{app_config,audit,daemon_ipc,negotiation,service_install,updater}.rs` | `app-config.json` preserves schema migration reversibility; `relay_token` is never re-serialized in plaintext; updates verify SHA-256. |
| Privileged Platform | `crates/aether-platform/src/{windows_sddl,windows_service,privacy,input_map}.rs` | Windows `SYSTEM` service DACL/SDDL restricts tampering; local emergency escape always works on privacy curtain. |
| Mobile FFI & Supply Chain | `crates/aether-mobile-ffi/`, `Cargo.toml`, `Cargo.lock`, `packaging/licenses/` | Locked dependency resolution (`--locked`); UniFFI ABI and 16 KB ELF alignment preserved. |
| Engineering Gates | `.github/workflows/`, `.github/CODEOWNERS`, `docs/control-partition.md`, `scripts/verify.py`, `scripts/meta_gate.py` | Isolated from business/product PRs; fail-closed enforcement. |

### Replaceable Shells (Black-Box, Contract-Tested)

- Desktop GUI presentation & diagnostics (`apps/desktop-tauri/src/`), CLI UX (`apps/aether-viewer/src/`), mobile UIs (`apps/android/`, `apps/ios/`), and design tokens (`design/`).
- **Hard Boundary Rule**: Black-box shells (such as `apps/desktop-tauri/src/`) MUST NOT directly read or write `app-config.json`, `device.key`, or `cli.key`; all configuration and key persistence must go through `aether_core::app_config::DeskAppConfig`. Exported diagnostic bundles must pass through sanitization (`crates/aether-desk-runtime/src/diagnostics.rs`).

## 2. Risk Routing Table

| Tier | Scope | Required Automated Gates | Review Requirement |
| --- | --- | --- | --- |
| **L0 (Docs / Design)** | Non-code docs, templates, design tokens | `python scripts/verify.py` (static hygiene) | Standard review |
| **L1 (Black-Box Shell)** | UI panels, CLI formatting, mobile screens | `python scripts/verify.py` + `fast-gate` + `meta_gate.py` | Standard review |
| **L2 (Protected Kernel)** | Protocol, transport ACL, config schema, SDDL/service, updater, FFI, `Cargo.lock` | Full workspace CI (`--locked`) + `fast-gate` + `meta_gate.py` + targeted regression tests | Mandatory `CODEOWNERS` review |
| **L3 (Governance / Gates)** | `.github/workflows/`, `CODEOWNERS`, `scripts/verify.py`, `scripts/meta_gate.py`, `packaging/licenses/` | Isolated governance commit (`chore(harness):` / `ci:` / `build(gate):`) with zero mixed product code | Mandatory `CODEOWNERS` review |

## 3. Red / Green / Dispute Convention

- **Green**: `python scripts/verify.py` and CI `fast-gate` + `check-and-test` exit `0` with `--locked`, zero Clippy warnings, and zero `meta_gate.py` violations.
- **Red**: Any failure in formatting, Clippy `-D warnings`, locked tests, boundary anti-bypass checks, or `meta_gate.py` blocks merge (fail-closed). Never silence a failure by adding bare `#[allow(...)]`, adding `#[ignore]`, or deleting test assertions.
- **Dispute**: If a gate flags a legitimate exception, do not weaken the gate inside a product PR. Open a dedicated governance change (`chore(harness):` / `ci:` / `build(gate):`) or record an explicit inline justification comment (`// reason: ...`) reviewed by `@5102a`.
