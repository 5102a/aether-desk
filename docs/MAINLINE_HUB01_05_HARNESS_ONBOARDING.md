# Mainline P2-1 / KR1.8 — HUB-01..05 Harness Onboarding (Offline Core Slice)

Baseline: `origin/main` at `c96305f511eda423a467516a2505fe6fd3c1c787`.
Scope: offline `aether-core` protocol/core layer only (harness discovery, agent selection/revocation,
adapter interoperability, single-chat/broadcast dispatch receipts, three-tier access enforcement).
No protocol wire-tag changes, no UniFFI/C-ABI signature changes (SDK snapshots unaffected), no GUI,
no real `aether-host`/`aether-viewer`, no external network, no real user HOME/logins/accounts.

This document covers the K1 round-1 remediation (F1–F9) on top of the initial slice commit
`53fabaa2f5a82688b5714db4d8486ca003d70e73`; that commit is left untouched and the remediation is a
new local commit.

## Requirement → Implementation → Test → Evidence

All evidence below was executed from the repository root in this worktree with:

```
CARGO_HOME=<isolated offline cargo home>
CARGO_TARGET_DIR=<repo-external target dir>
CARGO_BUILD_JOBS=2
```

### HUB-01 — Read-only multi-path CLI auto-discovery

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Discover 5 CLIs (Codex / Claude Code / Antigravity / Pi / OMP) with explicit statuses (`Available` / `NotInstalled` / `NotLoggedIn` / `ProbeFailed`) | `crates/aether-core/src/agent_hub/harness_discovery.rs` (`HarnessKind`, `HarnessProbeStatus`, `HarnessProbe`, `discover_harnesses`, `discover_harness`) | `crates/aether-core/tests/hub01_05_harness_onboarding.rs::hub01_discovery_multi_path_status_uninstall_readonly` |
| Multi-path candidates, isolated HOME/XDG, env login markers, uninstall handling | `DiscoveryOptions`, `isolated`, `from_process_env`, `find_candidate_binaries`, `detect_login_marker`, `credential_marker_has_auth` | same test: multi-path `candidate_paths`, first-path resolution, fallback to second path after removing the first binary, empty `{}` credential file is not logged in, temp HOME file listing unchanged before/after |
| Never invokes login/account-switch/credential-writing commands; only `--version` | `HARNESS_VERSION_FLAG`, `FORBIDDEN_HARNESS_COMMANDS`, `build_probe_command` | same test: fake CLI invocation logs contain exactly `--version`, no forbidden command token in any recorded argv, second candidate never executed while the first succeeds |
| Probe failures are explicit and candidate fallback is ordered (F7) | `run_version_probe` (non-zero exit / timeout / spawn failure), `discover_harness` loops candidates in PATH order and accepts the first successful version probe; all failures → `ProbeFailed`; `probed_commands` records every attempted command | `hub01_probe_failures_fallback_and_child_env_isolation`: exit code 7 → `ProbeFailed`; timeout 200 ms → `ProbeFailed`; broken first candidate + valid second → `Available` with second `resolved_path`, both invocations logged |
| Probe child environment isolation (F4) | `run_version_probe` creates a dedicated `aether-harness-probe-<pid>-<seq>` temp directory (`ProbeHomeGuard` removes it on drop), calls `env_clear()`, pins `HOME`/`USERPROFILE`/`APPDATA`/`LOCALAPPDATA`/`XDG_CONFIG_HOME`/`XDG_DATA_HOME`/`XDG_STATE_HOME`/`XDG_CACHE_HOME`/`TEMP`/`TMP` to it, and forwards only `PATH` plus minimal Windows runtime vars (`PATHEXT`, `SystemRoot`, `WINDIR`, `COMSPEC`). The real `opts.home_dir` is used read-only for login markers and search dirs. `from_process_env` documents this boundary. | `hub01_probe_failures_fallback_and_child_env_isolation`: fake Pi CLI logs its child env; asserts every pinned variable lives under a dedicated `aether-harness-probe-*` temp dir, is not the real HOME / read-only temp HOME, a sentinel process env var is absent (`LEAK=""`), the probe temp HOME is removed after the probe, and process `HOME`/`USERPROFILE` plus the read-only temp HOME file listing are unchanged |

### HUB-02 — Selection, catalog visibility, and revocation

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Only selected harnesses listable/discoverable/routable | `crates/aether-core/src/agent_hub/mod.rs` (`set_agent_selection`, `is_agent_selected`, `build_exposed_catalog`, catalog/agent-card filtering, selected agent list/card) | `hub02_selection_catalog_rejection_and_selective_revocation` |
| Server-side rejection of unselected known agent id, peer execution count 0 | `selection_denial` in `mod.rs`; `authorize_and_execute_v2` check + `agent_hub_selection_denied` audit; `execute_authorized_rpc_with_meta` check | same test: `beta` unselected → `-32006` "not selected", fake CLI log count 0 |
| Revoking one of two leaves the other working; existing tunnel connection unaffected until next request | `deselect_agent` / `select_agent` in `mod.rs` (in-memory selection consulted per request), tunnel path via `execute_authorized_rpc_with_meta` | `hub02_hub05_revocation_on_existing_tunnel_connection_next_request`: deselect `beta` over an open loopback QUIC tunnel → next request denied; `alpha` still executes; same tunnel remains usable |

### HUB-03 — Native A2A adapter vs HTTP bridge adapter interoperability

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Native adapter vs HTTP bridge adapter consistent semantics over a real loopback mock upstream | `crates/aether-core/src/agent_hub/interop.rs` (`InteropFramework`, `classify_jsonrpc_response`, `normalize_bridge_response`), wired in `mod.rs` | `hub03_interop_native_vs_http_bridge_unsupported_and_chat_only` (mock upstream `spawn_mock_bridge`) |
| Real capability matrix with support levels (F1) | `CapabilitySupport::{Native, ProxyPassthrough, Unsupported}` and `CapabilitySupportMatrix` in `interop.rs`; `CapabilityMatrix` keeps additive bool fields plus `support`. Local CLI adapters: `dialogue_only_detection=false` (`Unsupported`); `CustomCli` also `model_override=false`; other local capabilities `Native`. `A2aHttp`: `dialogue_only_detection=true` (`Native`), `model_override=false` (`Unsupported`), all other listed capabilities `ProxyPassthrough` (forwarded upstream, not native Hub guarantees). | `hub03_interop_native_vs_http_bridge_unsupported_and_chat_only`: asserts `CodexCli` dialogue detection is false/`Unsupported` and `all_supported()` is false; bridge dialogue detection is `Native`, task submit is `ProxyPassthrough`, model override is `Unsupported`; checks bool↔support consistency for every adapter and harness; `Pi`/`Omp` remain all-false/all-`Unsupported` |
| Missing capability returns explicit `unsupported` (not fake success) | `capability_matrix_for_adapter`, `capability_matrix_for_harness`, `unsupported_capability`; server checks in `mod.rs` return JSON-RPC `-32601` with `data.unsupported` | same test: `model_override` unsupported on `CustomCli` and `A2aHttp` → `-32601`, `data.unsupported == "model_override"`, native execution count/upstream request count unchanged; upstream error passes through as error |
| HTTP bridge proxy method boundary (F9) | `A2A_BRIDGE_ALLOWED_METHODS = ["message/send", "message/stream", "tasks/get", "tasks/cancel", "tasks/resubscribe"]`, `bridge_method_allowed`; `unsupported_capability` rejects non-allowlisted methods for `A2aHttp` as capability `"method"` before any upstream I/O | same test: allowlist unit assertions plus unknown method `admin/delete` → `-32601`, `data.unsupported == "method"`, upstream request count unchanged |
| "Chat-only is not takeover": dialogue-only reply recognized/flagged, not task takeover | `normalize_bridge_response` converts a dialogue-only result into `status.state = "failed"` + `metadata.dialogueOnly = true`, `takeover = false`, `failedReason = "dialogue_only_not_task_takeover"` | same test: bridge reply `{role, parts}` → result failed task, `metadata.dialogueOnly == true`, `metadata.takeover == false`, classified `TaskState::Failed` |

Capability matrix (`crates/aether-core/src/agent_hub/interop.rs`). `N` = `Native`,
`P` = `ProxyPassthrough`, `-` = `Unsupported` (bool `false`).

| Adapter / harness | task_submit | task_query | task_cancel | streaming | auto_wake | model_override | file_parts | hitl_approval | task_takeover | dialogue_only_detection |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `CodexCli` | N | N | N | N | N | N | N | N | N | - |
| `ClaudeCli` | N | N | N | N | N | N | N | N | N | - |
| `AgyCli` | N | N | N | N | N | N | N | N | N | - |
| `CustomCli` | N | N | N | N | N | - | N | N | N | - |
| `A2aHttp` | P | P | P | P | P | - | P | P | P | N |
| Harness `Pi` (discovery-only) | - | - | - | - | - | - | - | - | - | - |
| Harness `Omp` (discovery-only) | - | - | - | - | - | - | - | - | - | - |

`all_supported()` remains available for callers but is not a universal truth: every local CLI has
`dialogue_only_detection=false` and discovery-only harnesses have no runtime capabilities, so
`all_supported()` is false for all of them.

### HUB-04 — Single-chat, broadcast, per-receiver receipts, idempotent replay

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Single-chat to one specified instance/agent | `DispatchRequest`, `build_dispatch_agent_request`, `dispatch_targets`, `dispatch_one` (`broadcast=false` requires exactly one target) in `crates/aether-core/src/agent_hub/dispatch.rs` | `hub04_single_chat_broadcast_receipts_and_idempotent_replay`: single target `Delivered`, executed, task `Completed`, other agent log 0; multi-target non-broadcast `Denied` with execution 0 |
| Broadcast within authorized scope; per-receiver `Delivered` / `Offline` / `Denied` / `Unsupported` receipts; offline/denied don't block others | `dispatch_one`, `execute_dispatch` | same test: broadcast to remote peer (Offline), out-of-scope/missing local (Denied), authorized alpha/beta (Delivered); alpha/beta execute independently, secret/remote execute 0 |
| Fingerprint-bound idempotency key (F3) | `dispatch_idempotency_key` binds peer + request id + task id (or body fingerprint when both ids are empty); `dispatch_request_fingerprint` binds method + canonical JSON `rpc_body` SHA-256 + broadcast flag + ordered targets + serialized approval tickets. Cache lookup, fingerprint comparison, and in-flight registration all happen under one `Mutex<DispatchState>`. | `hub03_dispatch_fingerprint_conflict_concurrency_and_cancel_cleanup`: identical concurrent requests → exactly one executes, the other `Duplicate` with 0 upstream calls; same key with different body while in flight → `Conflict`, zero execution, no receipt; same key/different content against cached receipt → `Conflict` with `task_id=None`, no stale receipt, zero execution |
| Duplicate receipts/replays idempotent, execution count = 1 per target | cached receipt → `Duplicate` receipts, `executed_count = 0`; `InFlightGuard` RAII clears in-flight registration on cancel/drop/panic | `hub04_single_chat_broadcast_receipts_and_idempotent_replay`: byte-identical replay returns cached `Duplicate` receipts for all 5 receivers, `executed_count == 0`, fake CLI logs unchanged. `hub03_dispatch_fingerprint_conflict_concurrency_and_cancel_cleanup`: aborting a dispatch future while the slow upstream is in flight clears the in-flight key (same-key replay is not `Duplicate`, is rejected by the consumed ticket, zero execution); a fresh request with a fresh ticket executes afterwards |
| Receipt cache bound and eviction (F6) | `MAX_DISPATCH_RECEIPTS = 1024`; `DispatchState::insert_receipt` evicts the oldest key (FIFO/insertion order) when full; replay of an evicted key is a cache miss and may execute again | `hub04_dispatch_receipt_cache_evicts_oldest_entry`: fills 1024 entries, confirms oldest cached, inserts one more, confirms oldest key replay is no longer `Duplicate` |
| Per-receiver audit evidence | `record_audit("agent_hub_dispatch", ...)`, `allowed == (status == Delivered)`; conflict audits `agent_hub_dispatch_conflict` | `hub04_single_chat_broadcast_receipts_and_idempotent_replay`: 8 `agent_hub_dispatch` entries (2 invalid single + 1 single + 5 broadcast), allow/deny matching receiver status, peer id recorded; conflict paths audited in F3 test |

Derived dispatch task/request/trace ids use an ASCII-only 16-hex hash helper (`ascii_short_hash`) so
`a2a-http` bridge forwarding never puts a non-ASCII `short_id` ellipsis into an HTTP header.

### HUB-05 — Three permission tiers, default fail-closed, and revocation enforcement

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| `read_only` / `dispatch` / `approve` tiers, ordered server-side enforcement | `crates/aether-core/src/agent_hub/access.rs` (`AccessTier`, `CallerAccess`, `AccessDenial`, `required_tier_for_method`, `grant_access`, `check_caller_access`, `check_approval_decision_access`, `check_approval_status_access`); checks in `mod.rs` | `hub05_three_tiers_enforced_with_zero_peer_execution` |
| Default permissions fail-closed for remote peers (F2) | `caller_access`: without an explicit grant, trusted local caller (`"local"` or own endpoint id) keeps legacy `Approve` over all selected agents; any remote/unrecognized peer defaults to `ReadOnly` over all selected agents. Explicit grants override; `revoke_access` denies all methods/agents. `ALL_AGENTS` is the named empty-slice constant meaning all selected agents. | `hub05_default_remote_is_read_only_and_local_legacy`: asserts local default `Approve` and remote default `ReadOnly`; unauthorized remote `message/send` → `-32006` mentioning `read_only` with 0 executions; unauthorized remote approval decision → `-32006`; unauthorized remote dispatch receipt `Denied` with 0 executions; audits `agent_hub_access_denied` / `agent_hub_approval_decision_denied`; fresh hub after restart preserves local legacy flow and remote default denial; `ALL_AGENTS` allows arbitrary agent ids |
| Unauthorized denied with peer execution count 0 | tier/scope/revocation decisions in `access.rs`; denial audits in `mod.rs` | `hub05_three_tiers_enforced_with_zero_peer_execution`: `read_only` `tasks/get` allowed; a real approval ticket cannot bypass a downgrade to `read_only` → `-32006`, alpha log unchanged; `dispatch` out-of-scope `beta` denied, beta log unchanged; approval decisions denied for `read_only`/`dispatch` via `on_approval_decision_for_peer` |
| Approval decision/status respect agent scope and selection (F7) | `check_approval_decision_access` and `check_approval_status_access` look up the challenge's agent (`challenge_agents` recorded when a challenge is emitted) and enforce the caller's allowlist and current Host selection; empty allowlist = all selected agents | `hub05_approval_decision_and_status_enforce_scope_and_selection`: challenge for `beta`; narrowing allowlist to `alpha` denies both decision and status with "outside the caller authorized scope"; restoring allowlist but deselecting `beta` denies both with "not selected"; restoring selection makes status `Pending` and allows the owner's decision to reach the gate; audits `agent_hub_approval_decision_denied` / `agent_hub_approval_status_denied` |
| Atomic task claim + owner validation (F5) | `claim_managed_task` under the tasks write lock performs owner validation, equivalent-duplicate dedupe and non-terminal conflict rejection atomically before artifact materialization/execution (see unified duplicate-taskId semantics below); remote caller cannot set `ownerPeerId` to `"local"` or another peer (must match caller); local caller may set owner; task is inserted with `authorizations: []` before artifact materialization/execution | `hub05_task_claim_atomic_concurrency_and_owner_spoof`: two separately approved non-equivalent requests for the same `taskId` run concurrently with a slow fake CLI → exactly one succeeds, the other `-32006` "already in progress", 1 execution; two concurrently approved equivalent requests converge on the same task id with 1 execution and an `agent_hub_task_deduplicated` audit; remote spoof `ownerPeerId=local` and `ownerPeerId=other-peer` → `-32006`, no task persisted, 0 executions, audited `agent_hub_task_denied`; `ownerPeerId` equal to caller peer executes |
| Revocation effective on existing connection at next request | `revoke_access`, per-request checks in `mod.rs` | `hub05_three_tiers...`: `revoked` response `-32006` "revoked", status query denied; `hub02_hub05_revocation_on_existing_tunnel_connection_next_request`: revoke over open QUIC tunnel → next request denied, status query denied, re-grant works on the same still-open connection |

Default policy summary: a peer with no explicit grant entry gets `Approve` + all selected agents
only when it is the trusted local caller; every remote/unrecognized peer gets `ReadOnly` + all
selected agents. Once `grant_access` is called for a peer, only that grant (tier + agent allowlist;
empty = all selected agents via `ALL_AGENTS`) applies; `revoke_access` writes `Revoked` and denies
every method/agent until `clear_access` or re-grant.

### Unified duplicate-taskId semantics (PR7 integration with SDK-04 task authorization)

When `message/send` supplies a `taskId` that already exists in the managed task store, the atomic
claim under the tasks write lock applies this order:

1. **Owner check first.** A non-local caller that is neither the recorded owner nor the owner of the
   existing task is rejected with `ApprovalDenied` (`caller peer is not the owner of this task`) and
   an `agent_hub_task_denied` audit record (`record_task_access_denied`). Remote `ownerPeerId` that
   does not match the caller is also rejected and audited. The local trusted caller (`"local"` or
   own endpoint id) is always treated as owner.
2. **Equivalent duplicate → idempotent snapshot.** Same owner + equivalent request (same target
   agent, same `taskId`, same message role/parts/context/metadata; per-request `message_id` and
   JSON-RPC `id` are ignored) returns the existing `A2aTask` snapshot (`ok`, including the current
   `authorizations` list) and records an allowed `agent_hub_task_deduplicated` audit. No artifact
   re-materialization and no second agent launch occur; this also holds for equivalent submissions
   that are still in flight.
3. **Non-equivalent non-terminal conflict → reject.** Same owner but different request content/params
   against a non-terminal task is rejected with `ApprovalDenied` (`task is already in progress;
   concurrent update rejected`) and does not overwrite the existing task.
4. A non-equivalent request against an existing terminal task supersedes it (the previous terminal
   entry is replaced by the new claim) so a completed task id can be resumed explicitly.

The SDK-04 three-peer task authorization / cancel / denial / idempotent-launch test
(`sdk04_three_peer_task_authorization_cancel_denial_and_idempotent_launch`) exercises case 2 for a
completed owned task (duplicate `message/send` with the same content must return the same completed
task with its revoked authorization intact and launch the agent exactly once) and keeps all its
original ownership/authorization assertions unchanged.

### Two-layer permission model (PR7 integration with PeerAcl)

Remote requests must pass **both** independent layers; the strictest effective decision wins and
neither layer relaxes the other:

- **Hub layer (`CallerAccess`, fail-closed):** `check_caller_access` in
  `crates/aether-core/src/agent_hub/access.rs` enforces the per-caller tier and agent allowlist on
  every v2/v1 RPC entry and approval decision/status. Without an explicit `grant_access`, remote or
  unrecognized peers default to `ReadOnly` (so `message/send`, `tasks/authorize`, `tasks/cancel`,
  `tasks/resubscribe` need at least `Dispatch`; approval decisions need `Approve`), while the trusted
  local caller keeps the legacy `Approve` default. Production defaults are unchanged.
- **Tunnel layer (`PeerAcl`):** tunnel-host connections still require the peer's `PeerAcl`
  `PeerPermissions` grant (for example `agent_hub: true`) before a request reaches the Hub at all.
- Test fixtures that intentionally drive remote peers through Hub flows (for example the SDK-04
  test and the tunnel HITL ownership test) carry explicit, minimal `grant_access` calls alongside
  their `PeerAcl` fixture; only fixtures were adapted, never the ownership/tier/revocation
  assertions or production defaults.

## Commands and Exit Codes (executed after final edits)

| Command | Exit code | Result |
| --- | --- | --- |
| `cargo test --offline -p aether-core --test hub01_05_harness_onboarding -- --test-threads=1` | `0` | 12 passed, 0 failed |
| `cargo test --offline -p aether-core --test hub01_05_harness_onboarding` (parallel) | `0` | 12 passed, 0 failed |
| `cargo test --offline -p aether-core --lib agent_hub -- --test-threads=1` | `0` | 26 passed, 0 failed |
| `cargo test --offline -p aether-core --lib tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation -- --test-threads=1` | `0` | 1 passed, 0 failed |
| `cargo check --offline -p aether-core --tests` | `0` | clean |
| `cargo clippy --offline -p aether-core --tests -- -D warnings` | `0` | clean |
| `cargo fmt --all -- --check` | `0` | clean |
| `PYTHONDONTWRITEBYTECODE=1 python -I -B scripts/verify.py --static-only` (after staging/commit) | `0` | 0 violations |
| `PYTHONDONTWRITEBYTECODE=1 python -I -B scripts/meta_gate.py --base origin/main --head HEAD --branch feat/mainline-hub01-harness-onboarding` | `0` | pass |
| `PYTHONDONTWRITEBYTECODE=1 python -I -B scripts/verify_sdk_contracts.py --check` | `0` | pass (no wire/FFI signature changes) |
| `PYTHONDONTWRITEBYTECODE=1 python -I -B scripts/verify_sdk_compat.py --check` | `0` | pass (no breaking removals) |
| `PYTHONDONTWRITEBYTECODE=1 python -I -B scripts/verify_downstream_contracts.py --check` | `0` | pass |
| `git diff --check` | `0` | clean |

Non-cargo environment for all cargo commands: offline isolated `CARGO_HOME`, repo-external
`CARGO_TARGET_DIR`, `CARGO_BUILD_JOBS=2`.

## Red Checks (mutation → failing test → revert)

The exact commands, exit codes, and failing assertions for this remediation round are recorded in
the fix receipt `ad-mainline-hub01-receipt-fix1.md` (repo-external) and summarized here:

1. **F1 capability matrix / local dialogue flag.** Mutating local CLI `dialogue_only_detection` back
   to `true` fails `hub03_interop_native_vs_http_bridge_unsupported_and_chat_only`
   (`assert!(!codex_matrix.dialogue_only_detection)` at `tests/hub01_05_harness_onboarding.rs:1163`), exit `101`; reverted.
2. **F2 remote default fail-closed.** Changing the default remote tier back to `Approve` fails
   `hub05_default_remote_is_read_only_and_local_legacy` (default tier assertion and remote denial
   with zero execution; failing assertion at `tests/hub01_05_harness_onboarding.rs:2197` `left: Approve, right: ReadOnly`), exit `101`; reverted.
3. **F3 fingerprint conflict / replay.** Ignoring the fingerprint mismatch in the cached-receipt
   branch fails `hub03_dispatch_fingerprint_conflict_concurrency_and_cancel_cleanup`
   (`assertion failed: cached_conflict.conflict && !cached_conflict.duplicate` at `tests/hub01_05_harness_onboarding.rs:1564`), exit `101`; reverted.
4. **F5 owner spoof / atomic claim.** Skipping the remote `ownerPeerId` caller-match check fails
   `hub05_task_claim_atomic_concurrency_and_owner_spoof` (`spoofed owner must be rejected` at
   `tests/hub01_05_harness_onboarding.rs:2587`), exit `101`; reverted.
5. **F7 probe failure fallback.** Removing the candidate loop fallback (stopping after first
   candidate) fails `hub01_probe_failures_fallback_and_child_env_isolation` (`left: ProbeFailed,
   right: Available` at `tests/hub01_05_harness_onboarding.rs:656`), exit `101`; reverted.

Initial slice red checks (selection bypass, tier/scope bypass, replay idempotency bypass) remain
covered by the same integration tests; exact current line numbers are in the fix receipt.

## Existing-Surface Audit (minimal additive changes)

| File | Change | Risk control |
| --- | --- | --- |
| `crates/aether-core/src/agent_hub/mod.rs` | New modules wired (`access`, `dispatch`, `harness_discovery`, `interop`); selection filter in catalog/card; per-request access + selection + capability checks; approval decision/status checks including challenge agent scope/selection; bridge response normalization and method boundary; atomic task claim/owner validation; dispatch state shared via `Mutex<DispatchState>`; challenge→agent map | Default selection `None` = legacy all enabled; local default = legacy `Approve`; remote default = `ReadOnly` (explicitly fail-closed); all existing agent_hub/tunnel tests pass with explicit grants where remote execution is intended; no wire tags or public SDK signatures changed |
| `crates/aether-core/src/agent_hub/harness_discovery.rs` | Discovery + isolated version probe with temp HOME cleanup, candidate fallback, `ProbeFailed` on non-zero/timeout, `from_process_env` isolation boundary | std-only, no new deps; probe child `env_clear` + temp HOME/XDG/AppData; real HOME read-only; only `--version` probes |
| `crates/aether-core/src/agent_hub/access.rs` | Three-tier policy + `ALL_AGENTS` + approval scope/selection checks + fail-closed remote default | pure in-memory policy helpers |
| `crates/aether-core/src/agent_hub/interop.rs` | Real capability matrix with `CapabilitySupport` levels; local CLI dialogue detection false; HTTP bridge proxy boundary + method allowlist; classification/normalization helpers | pure classification/normalization helpers |
| `crates/aether-core/src/agent_hub/dispatch.rs` | Fingerprint-bound idempotency, conflict receipts, in-flight RAII cleanup, 1024-entry receipt cache eviction, ASCII-only derived ids; M4 adds paired-host remote dispatch over the E2EE QUIC tunnel | loopback dispatch tests in this slice only; remote transport covered by `docs/adr-hub-channel-runtime.md` |
| `crates/aether-core/src/tunnel.rs` | Existing HITL tunnel test grants explicit remote `Approve` on `["echo"]` to exercise HITL ownership flow under the new fail-closed default | test-only change; no production tunnel logic changed |
| `crates/aether-core/tests/hub01_05_harness_onboarding.rs` | Integration tests expanded to 12 tests covering HUB-01..05 and F1–F9 | loopback dynamic ports, temp dirs + `Drop` cleanup, fake CLI scripts, mock upstream only; no real HOME/logins |
| `docs/MAINLINE_HUB01_05_HARNESS_ONBOARDING.md` | This evidence doc | no governance paths touched |

## Honest Limits / Unverified Surface

- All CLI harnesses in tests are fake `.cmd`/shell scripts under temp dirs; real Codex / Claude Code /
  Antigravity / Pi / OMP installations, real login flows, account switching, and credential refresh
  were **not** exercised. `Pi` and `Omp` are discovery-only in this slice (no runtime adapter).
- The HTTP bridge test uses a minimal loopback mock upstream, not a real remote A2A service, TLS,
  or authentication middleware. The proxy allowlist is a Hub-side boundary only; upstream services
  remain responsible for their own authorization and method handling.
- This HUB-01..05 slice's dispatch tests execute local Host instances only; remote peer targets are
  reported `Offline` without attempting a live transport. Broadcast is local-scope + explicit Offline
  receipts. M4 runtime channel dispatch to paired saved hosts over the E2EE QUIC tunnel is documented
  in `docs/adr-hub-channel-runtime.md` (`POST /hub/v1/dispatch`, per-receiver receipts, HITL binding).
- Access grants and selections are in-memory runtime state (not persisted to app config); restarting
  the Host returns to the defaults documented above (local `Approve`, remote `ReadOnly`; all enabled
  selected). Existing in-flight tasks/streams are not killed by revocation; enforcement applies at
  the next request.
- Dispatch receipt idempotency cache is bounded at 1024 entries; evicted keys may execute again on
  replay. Cancellation clears in-flight registration, but an approval ticket consumed before the
  cancellation is not reissued, so replaying the same cancelled request with that ticket is rejected
  (a new request key + fresh approval is required to retry).
- Chat-only normalization is implemented for the HTTP A2A bridge adapter response shape; local CLI
  adapters declare `dialogue_only_detection=false` and return their ordinary task result shape.
- Real `aether-host`/`aether-viewer` binaries, GUI surfaces, physical devices, relay, and external
  networks were not launched or tested. No real account state was read or modified.
- M4 froze `sessions.rs` / `tasks.rs` as non-mainline offline libraries and removed the
  `AgentHubService::hub_sessions` runtime exposure; see `docs/adr-hub-channel-runtime.md`.
