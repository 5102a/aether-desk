# Mainline P2-1 / KR1.8 — HUB-01..05 Harness Onboarding (Offline Core Slice)

Baseline: `origin/main` at `c96305f511eda423a467516a2505fe6fd3c1c787`.
Scope: offline `aether-core` protocol/core layer only (harness discovery, agent selection/revocation,
adapter interoperability, single-chat/broadcast dispatch receipts, three-tier access enforcement).
No protocol wire-tag changes, no UniFFI/C-ABI signature changes (SDK snapshots unaffected), no GUI,
no real `aether-host`/`aether-viewer`, no external network, no real user HOME/logins/accounts.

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
| Discover 5 CLIs (Codex / Claude Code / Antigravity / Pi / OMP) with explicit statuses (`Available` / `NotInstalled` / `NotLoggedIn` / `ProbeFailed`) | `crates/aether-core/src/agent_hub/harness_discovery.rs:33` (`HarnessKind`), `:133` (`HarnessProbeStatus`), `:231` (`HarnessProbe`), `:250` (`discover_harnesses`), `:258` (`discover_harness`) | `crates/aether-core/tests/hub01_05_harness_onboarding.rs:352` (`hub01_discovery_multi_path_status_uninstall_readonly`) |
| Multi-path candidates, isolated HOME/XDG, env login markers, uninstall handling | `crates/aether-core/src/agent_hub/harness_discovery.rs:146` (`DiscoveryOptions`), `:176` (`isolated`), `:461` (`find_candidate_binaries`), `:503` (`detect_login_marker`), `:524` (`credential_marker_has_auth`) | same test: multi-path `candidate_paths`, first-path resolution, fallback to second path after uninstall, empty `{}` credential file is not logged in, HOME file listing unchanged before/after |
| Never invokes login/account-switch/credential-writing commands; only `--version` | `crates/aether-core/src/agent_hub/harness_discovery.rs:24` (`HARNESS_VERSION_FLAG`), `:27` (`FORBIDDEN_HARNESS_COMMANDS`), `:554` (`build_probe_command`), `:289` (probe call site) | same test: fake CLI invocation logs contain exactly `--version`, no forbidden command token in any recorded argv, second candidate never executed |

### HUB-02 — Selection, catalog visibility, and revocation

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Only selected harnesses listable/discoverable/routable | `crates/aether-core/src/agent_hub/mod.rs:431` (`set_agent_selection`), `:535` (`is_agent_selected`), `:581` (`build_exposed_catalog`), `:602`/`:640`/`:646` (catalog and agent-card filtering), `:559`/`:573` (selected agent list/card) | `crates/aether-core/tests/hub01_05_harness_onboarding.rs:502` (`hub02_selection_catalog_rejection_and_selective_revocation`) |
| Server-side rejection of unselected known agent id, peer execution count 0 | `crates/aether-core/src/agent_hub/mod.rs:567` (`selection_denial`), `:1039` (`authorize_and_execute_v2` check + `agent_hub_selection_denied` audit), `:1580` (`execute_authorized_rpc_with_meta` check) | same test: `beta` unselected → `-32006` "not selected", fake CLI log count 0 |
| Revoking one of two leaves the other working; existing tunnel connection unaffected until next request | `deselect_agent` / `select_agent` in `mod.rs` (same in-memory selection consulted per request), tunnel path via `execute_authorized_rpc_with_meta` | `crates/aether-core/tests/hub01_05_harness_onboarding.rs:1451` (`hub02_hub05_revocation_on_existing_tunnel_connection_next_request`): deselect `beta` over an open loopback QUIC tunnel → next request denied; `alpha` still executes; same tunnel remains usable |

### HUB-03 — Native A2A adapter vs HTTP bridge adapter interoperability

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Native adapter vs HTTP bridge adapter consistent semantics over a real loopback mock upstream | `crates/aether-core/src/agent_hub/interop.rs:25` (`InteropFramework`), `:232` (`classify_jsonrpc_response`), `:288` (`normalize_bridge_response`), wired at `crates/aether-core/src/agent_hub/mod.rs:1686` | `crates/aether-core/tests/hub01_05_harness_onboarding.rs:740` (`hub03_interop_native_vs_http_bridge_unsupported_and_chat_only`), mock upstream at `:624` |
| Missing capability returns explicit `unsupported` (not fake success) | `crates/aether-core/src/agent_hub/interop.rs:50` (`CapabilityMatrix`), `:120` (`capability_matrix_for_adapter`), `:146` (`capability_matrix_for_harness`), `:156` (`unsupported_capability`); server checks at `mod.rs:1060` and `:1622` returning JSON-RPC `-32601` with `data.unsupported` | same test: `model_override` unsupported on `CustomCli` and `A2aHttp` → `-32601`, `data.unsupported == "model_override"`, native execution count/upstream request count unchanged; upstream error passes through as error |
| "Chat-only is not takeover": dialogue-only reply recognized/flagged, not task takeover | `crates/aether-core/src/agent_hub/interop.rs:288` (`normalize_bridge_response` converts dialogue result into `status.state = "failed"` + `metadata.dialogueOnly = true`, `takeover = false`, `failedReason = "dialogue_only_not_task_takeover"`) | same test: bridge reply `{role, parts}` → result failed task, `metadata.dialogueOnly == true`, `metadata.takeover == false`, classified `TaskState::Failed` |

Capability matrix (`crates/aether-core/src/agent_hub/interop.rs`):

| Adapter / harness | task_submit | task_query | task_cancel | streaming | auto_wake | model_override | file_parts | hitl_approval | task_takeover | dialogue_only_detection |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `CodexCli` | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes |
| `ClaudeCli` | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes |
| `AgyCli` | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes |
| `CustomCli` | yes | yes | yes | yes | yes | **no** | yes | yes | yes | yes |
| `A2aHttp` | yes | yes | yes | yes | yes | **no** | yes | yes | yes | yes |
| Harness `Pi` (discovery-only) | no | no | no | no | no | no | no | no | no | no |
| Harness `Omp` (discovery-only) | no | no | no | no | no | no | no | no | no | no |

### HUB-04 — Single-chat, broadcast, per-receiver receipts, idempotent replay

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| Single-chat to one specified instance/agent | `crates/aether-core/src/agent_hub/dispatch.rs:71` (`DispatchRequest`), `:151` (`build_dispatch_agent_request`), `:212` (`dispatch_targets`), `:318` (`dispatch_one`: `broadcast=false` requires exactly one target) | `crates/aether-core/tests/hub01_05_harness_onboarding.rs:985` (`hub04_single_chat_broadcast_receipts_and_idempotent_replay`): single target `Delivered`, executed, task `Completed`, other agent log 0; multi-target non-broadcast `Denied` with execution 0 |
| Broadcast within authorized scope; per-receiver `Delivered` / `Offline` / `Denied` / `Unsupported` receipts; offline/denied don't block others | `dispatch.rs:318` (`dispatch_one`), `:274` (`execute_dispatch`) | same test: broadcast to remote peer (Offline), out-of-scope/missing local (Denied), authorized alpha/beta (Delivered); alpha/beta execute independently, secret/remote execute 0 |
| Duplicate receipts/replays idempotent, execution count = 1 per target | `dispatch.rs:104` (`dispatch_idempotency_key`), `:212` cached receipt → `Duplicate` receipts, in-flight guard, `executed_count = 0` | same test: byte-identical replay returns cached `Duplicate` receipts for all 5 receivers, `executed_count == 0`, fake CLI logs unchanged |
| Per-receiver audit evidence | `dispatch.rs:288` (`record_audit("agent_hub_dispatch", ...)`, `allowed == (status == Delivered)`) | same test: 8 `agent_hub_dispatch` entries (2 invalid single + 1 single + 5 broadcast), allow/deny matching receiver status, peer id recorded |

### HUB-05 — Three permission tiers and revocation enforcement

| Requirement | Implementation | Test evidence |
| --- | --- | --- |
| `read_only` / `dispatch` / `approve` tiers, ordered server-side enforcement | `crates/aether-core/src/agent_hub/access.rs:24` (`AccessTier`), `:90` (`CallerAccess`), `:96` (`AccessDenial`), `:127` (`required_tier_for_method`), `:150` (`grant_access`), `:210` (`check_caller_access`), `:234` (`check_approval_decision_access`); checks at `mod.rs:1021` and `:1561`, approval checks at `:1222` and `:1283` | `crates/aether-core/tests/hub01_05_harness_onboarding.rs:1155` (`hub05_three_tiers_enforced_with_zero_peer_execution`) |
| Unauthorized denied with peer execution count 0 | `access.rs:210` tier/scope/revocation decisions; denial audit at `mod.rs:1025`/`:1565`/`:1222` | same test: `read_only` `tasks/get` allowed; a real approval ticket cannot bypass a downgrade to `read_only` → `-32006`, alpha log unchanged; `dispatch` out-of-scope `beta` denied, beta log unchanged; approval decisions denied for `read_only`/`dispatch` via `on_approval_decision_for_peer` |
| Revocation effective on existing connection at next request | `access.rs:168` (`revoke_access`), per-request check in `mod.rs:1021`/`:1561`/`:1283` | `hub05_three_tiers...`: `revoked` response `-32006` "revoked", status query denied; `hub02_hub05_revocation_on_existing_tunnel_connection_next_request`: revoke over open QUIC tunnel → next request denied, status query denied, re-grant works on the same still-open connection |

Default/legacy policy (explicitly documented): a peer with **no** explicit grant entry keeps the
pre-existing behavior (`Granted(Approve, all agents)`) so existing tunnel/HITL flows are unchanged.
Once `grant_access` is called for a peer, only that grant (tier + agent allowlist, empty = all) applies;
`revoke_access` writes `Revoked` and denies every method/agent until `clear_access` or re-grant.

## Commands and Exit Codes (executed after final edits)

| Command | Exit code | Result |
| --- | --- | --- |
| `cargo test --offline -p aether-core --test hub01_05_harness_onboarding -- --test-threads=1` | `0` | 6 passed, 0 failed |
| `cargo test --offline -p aether-core --lib agent_hub -- --test-threads=1` | `0` | 26 passed, 0 failed (existing agent_hub tests + 2 new harness_discovery unit tests) |
| `cargo test --offline -p aether-core --lib tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation -- --test-threads=1` | `0` | 1 passed, 0 failed |
| `cargo clippy --offline -p aether-core --tests -- -D warnings` | `0` | clean |
| `cargo fmt --all -- --check` | `0` | clean |
| `scripts/verify.py --static-only` (after staging/commit) | `0` | 0 violations |
| `scripts/meta_gate.py --base origin/main --head HEAD --branch feat/mainline-hub01-harness-onboarding` | `0` | pass |

Non-cargo environment for all cargo commands: offline isolated `CARGO_HOME`, repo-external
`CARGO_TARGET_DIR`, `CARGO_BUILD_JOBS=2`.

## Red Checks (mutation → failing test → revert)

1. **HUB-02 selection bypass.** Mutated `is_agent_selected` selection branch to always return `true`
   (`crates/aether-core/src/agent_hub/mod.rs:547`). Command:
   `cargo test --offline -p aether-core --test hub01_05_harness_onboarding hub02_selection_catalog_rejection_and_selective_revocation -- --nocapture --test-threads=1`
   → exit `101`, panic at `crates/aether-core/tests/hub01_05_harness_onboarding.rs:513`
   (`left: ["alpha", "beta"]`, `right: ["alpha"]`). Reverted; full integration test exit `0`.
2. **HUB-05 tier/scope bypass.** Mutated `check_caller_access`
   (`crates/aether-core/src/agent_hub/access.rs:217`) to return `Ok(grant)` before tier/scope checks.
   Command: `... hub05_three_tiers_enforced_with_zero_peer_execution -- --nocapture --test-threads=1`
   → exit `101`, panic at `crates/aether-core/tests/hub01_05_harness_onboarding.rs:1238`
   (`assertion failed: !denied_dispatch.ok`). Reverted; full integration test exit `0`.
3. **HUB-04 replay idempotency bypass.** Mutated `dispatch_targets`
   (`crates/aether-core/src/agent_hub/dispatch.rs:223`) to ignore the cached receipt.
   Command: `... hub04_single_chat_broadcast_receipts_and_idempotent_replay -- --nocapture --test-threads=1`
   → exit `101`, panic at `crates/aether-core/tests/hub01_05_harness_onboarding.rs:1112`
   (`assertion failed: replay.duplicate`). Reverted; full integration test exit `0`.

## Existing-Surface Audit (minimal additive changes)

| File | Change | Risk control |
| --- | --- | --- |
| `crates/aether-core/src/agent_hub/mod.rs` | New modules wired (`access`, `dispatch`, `harness_discovery`, `interop`); 4 new in-memory fields initialized; selection filter in catalog/card; per-request access + selection + capability checks; approval decision/status checks; bridge response normalization; ownership check now only blocks resuming an **existing** task owned by another peer (lets a remote caller create a brand-new explicit task) | Default selection `None` = legacy all enabled; default access = legacy `Granted(Approve, all)`; all existing tests (26 agent_hub + tunnel HITL) pass unchanged; no wire tags or public SDK signatures changed |
| `crates/aether-core/src/agent_hub/harness_discovery.rs` | New module (740 lines) | std-only, no new deps; never writes to HOME/XDG; only `--version` probes |
| `crates/aether-core/src/agent_hub/access.rs` | New module (252 lines) | pure in-memory policy helpers |
| `crates/aether-core/src/agent_hub/interop.rs` | New module (343 lines) | pure classification/normalization helpers |
| `crates/aether-core/src/agent_hub/dispatch.rs` | New module (583 lines) | local-only dispatch execution; remote peers reported `Offline` without network |
| `crates/aether-core/tests/hub01_05_harness_onboarding.rs` | New integration test (1646 lines) | loopback dynamic ports, temp dirs + `Drop` cleanup, fake CLI scripts, mock upstream only |
| `docs/MAINLINE_HUB01_05_HARNESS_ONBOARDING.md` | This evidence doc | no governance paths touched |

## Honest Limits / Unverified Surface

- All CLI harnesses in tests are fake `.cmd`/shell scripts under temp dirs; real Codex / Claude Code /
  Antigravity / Pi / OMP installations, real login flows, account switching, and credential refresh
  were **not** exercised. `Pi` and `Omp` are discovery-only in this slice (no runtime adapter).
- The HTTP bridge test uses a minimal loopback mock upstream, not a real remote A2A service, TLS,
  or authentication middleware.
- The offline dispatch path executes local Host instances only; remote peer targets are reported
  `Offline` without attempting a live transport. Broadcast is local-scope + explicit Offline receipts.
- Access grants and selections are in-memory runtime state (not persisted to app config); restarting
  the Host returns to legacy defaults (`all enabled selected`, `Approve` all agents). Existing
  in-flight tasks/streams are not killed by revocation; enforcement applies at the next request.
- Chat-only normalization is implemented for the HTTP A2A bridge adapter response shape; local CLI
  adapters still return their ordinary task result shape.
- Real `aether-host`/`aether-viewer` binaries, GUI surfaces, physical devices, relay, and external
  networks were not launched or tested. No real account state was read or modified.
