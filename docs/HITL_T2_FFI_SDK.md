# HITL T+2 FFI / Android SDK 接口与 AAR 重建说明

任务：HITL-T2（源自 HITL-01 契约 T+2 阶段；上游 HITL-T1 已合并 `main@7b575e1` / PR #73）。
基线：`main@7b575e1`；工作分支：`feat/hitl-t2-ffi-sdk`（本地 commit，待独立只读复核 PASS 后再走 PR / CI / 合并）。

## 1. 实现范围

| 模块 | 文件 | 说明 |
| --- | --- | --- |
| T1 遗留 3 项 minor（远端 0x1C 白名单） | `crates/aether-core/src/tunnel.rs` | `handle_host_approval_decision` 改为显式允许 `!matches!(decision.mode, ApprovalMode::Deny \| ApprovalMode::Cancel) \|\| decision.channel == ConfirmationChannel::PhysicalConfirm`；远端提交 `ApproveOnce`/`Timeout`/`Expire` 均返回 `-32011 ApprovalBypassRejected` 并写审计。 |
| T1 遗留 3 项 minor（`open()` 失败直测 + `max_shards` 淘汰顺序） | `crates/aether-core/src/audit.rs` | 新增 `evict_oldest_non_active_shard` 按 `(last_seq, updated_at_unix_ms)` 升序淘汰最旧非活跃分片；延迟删除超额分片文件至 `persist_manifest` 提交成功之后；新增跨平台直测 `audit_open_failure_rolls_back_and_max_shards_evicts_oldest_first`（以目录路径触发真实 `OpenOptions::open()` 失败回滚，并测试乱序 `manifest.shards` 淘汰顺序）。 |
| Core 回调与元数据透传 | `crates/aether-core/src/agent_hub/adapters.rs`, `crates/aether-core/src/agent_hub/mod.rs` | 新增 `ApprovalObserver` 钩子（`on_approval_required`、`on_cancel_rpc`）与 `AgentHubService::{set_approval_observer, cancel_approval_by_task, audit_logger}`；在 `ApprovalRequired`（`-32005`）、`ApprovalMode::Cancel`（`-32009`）与 `cancel_local_task` / `cancel_approval_by_task` 时通知观察者；`A2aHttpProxyContext` 透传 `X-Aether-Caller-Agent`、`X-Aether-Caller-Kind`、`X-Aether-Risk-Tier`、`X-Aether-Canonical-Args-Sha256`、`X-Aether-Audit-Anchor`。 |
| Rust / UniFFI FFI 层 | `crates/aether-mobile-ffi/src/agent_hub_ffi.rs`, `crates/aether-mobile-ffi/src/lib.rs` | 保留既有 v1 `MobileAgentHostCallback` 与 `start_agent_hub_host`（默认注入 `<data_dir>/audit/audit.jsonl`）；新增 `MobileAgentHostCallbackV2`（`on_status`、`on_agent_rpc_v2`、`on_approval_required`、`on_cancel_rpc`）；新增 records（`MobileApprovalChallenge`、`MobileApprovalTicket`、`MobileApprovalDecision`、`MobileApprovalStatusEvent`、`MobileAgentRpcContextV2`、`MobileAgentRpcResponseV2`、`MobileAuditChainAnchor`、`MobileAuditVerifyResult`）；新增顶层 helper（`hitl_error_code_name`、`hitl_approval_ttl_ms`、`hitl_grant_ttl_ms`）；新增 `MobileAgentHostSession` 方法（`submit_approval_decision`、`query_approval_status`、`list_pending_approvals`、`cancel_approval_by_task`、`audit_log_path`、`audit_tail_anchor`、`verify_audit_chain`）；新增 `AetherMobileCore` / `MobileTunnelSession` 远端方法（`call_*_agent_rpc_v2`、`send_*_approval_decision`、`query_*_approval_status`、`start_agent_hub_host_v2`）。 |
| Android SDK（纯 Kotlin，零 Compose） | `apps/android/aether-client-sdk/src/main/java/com/aetherdesk/ffi/aether_mobile_ffi.kt`, `.../sdk/AetherHitlModels.kt`, `.../sdk/AetherAgentHubClient.kt`, `.../test/.../AetherHitlContractTest.kt` | 从新编译的 `arm64-v8a` `libaether_mobile_ffi.so` 直接重新生成 UniFFI Kotlin 绑定；新增 `AetherHitlConstants`、`AetherHitlErrorCode`、`AetherAgentHostCallbackV2` 以及 `AetherAgentHubClient` v2 方法，保留全部 v1 API 不变。 |
| 版本与契约快照 | `Cargo.toml`, `apps/android/aether-client-sdk/build.gradle.kts`, `apps/android/app/build.gradle.kts`, `package.json`, `packages/*/package.json`, `sdk/js/aether-agent-sdk/package.json`, `sdk/python/aether-client/pyproject.toml`, `sdk/linux/aether-client.pc.in`, `contracts/sdk-contract-snapshot.json` | 统一从 `0.8.4` 升至 `0.8.5`（Android app `versionCode = 85`）；通过官方 `scripts/verify_sdk_contracts.py --write` 仅同步真实新增符号与版本号，未削弱检查脚本；更新 `docs/CROSS_PLATFORM_SDK.md`、`docs/pico-spatial-sdk-contract.md`（修复遗留 `0.5.1` 漂移）、`docs/HITL_T1_IMPLEMENTATION.md`。 |

## 2. 冻结契约对照

- **错误码 canonical（跨 Rust / FFI / Kotlin 一致）**：
  - `-32005` `APPROVAL_REQUIRED`（未审批，响应含 `taskState: "input-required"` 与 `challenge`）
  - `-32006` `APPROVAL_DENIED`
  - `-32007` `APPROVAL_EXPIRED`（含 TTL 到期与查无/过期挑战）
  - `-32008` `AUDIT_SINK_UNAVAILABLE`（T2/T3 审计失败 fail-closed，零副作用、无挑战、不触发 `on_agent_rpc_v2`）
  - `-32009` `REQUEST_CANCELED_OR_TIMED_OUT`
  - `-32010` `UPSTREAM_OR_CALLBACK_ERROR`
  - `-32011` `APPROVAL_BYPASS_REJECTED`（含伪造票据、重放、跨 peer、语音批准 T2/T3、远端 `0x1C` 非 Deny/Cancel 模式）
- **TTL / 单次票据 / 队列**：沿用 T1 冻结值（`T1/T2 = 120_000 ms`、`T3 = 60_000 ms`、`grant_ttl_ms = 15_000 ms`、`MAX_PENDING_APPROVALS_PER_DEVICE = 8`、同任务单 pending、FIFO、`approve_once` 原子消费）。
- **回调线程契约（实测线程名）**：
  - `MobileAgentHostCallbackV2` 全部回调（`on_status`、`on_agent_rpc_v2`、`on_approval_required`、`on_cancel_rpc`）统一经 `rt.spawn_blocking(...)` 分发；
  - `crates/aether-mobile-ffi/src/client_endpoint.rs` 创建运行时显式指定 `.thread_name("aether-mobile-rt")`；
  - 单测 `hitl_v2_ffi_roundtrip_negatives_and_background_thread_contract` 直接断言四类回调内的 `std::thread::current().name()` 均为 **`aether-mobile-rt`**（非 Android 主线程/UI 线程）。
  - **宿主约束**：回调内禁止无限阻塞或直接操作 Android UI / Compose 状态，需自行投递回主线程或 `StateFlow`。
- **审计注入与导出**：
  - `start_agent_hub_host`（v1）默认注入 `<data_dir>/audit/audit.jsonl`；
  - `start_agent_hub_host_v2` 支持传入自定义 `audit_log_path: Option<String>`（`None` 用默认路径，空字符串显式禁用以便 fail-closed 负例测试）；
  - 仅通过 `audit_tail_anchor(trace_id)` 对外暴露链尾哈希锚点，不泄露明文参数。
- **v1 兼容性**：保留 `MobileAgentHostCallback`、`start_agent_hub_host`、`call_remote_agent_rpc`、`call_agent_rpc` 等全部 v1 接口签名不变；v1 通道仍仅允许 T0 只读，T2/T3 返回 `-32011` 且不触发回调。

## 3. 合约测试与 Android AAR 重建

### Android `arm64-v8a` 制品（NDK `28.2.13676358`，未发布远端，未覆盖旧 `0.8.4`）

| 制品 | 路径 | 字节大小 | SHA-256 |
| --- | --- | ---: | --- |
| 原生动态库 | `apps/android/aether-client-sdk/src/main/jniLibs/arm64-v8a/libaether_mobile_ffi.so` | `21671072` | `3fc15c13e49649c9a8c90376def159374e5aee90d861fbd825664b1e099933fd` |
| Release AAR | `apps/android/aether-client-sdk/build/outputs/aar/aether-client-sdk-release.aar` | `9404490` | `186b8986becf787cf88a2486f9e9154f7c8d6ea6d5455a78143348d0b0039168` |

- **16 KB 页对齐核验**（`llvm-readelf -lW` 全部 4 个 `LOAD` 段均为 `0x4000`）：
  - `LOAD 0x000000 ... R   0x4000`
  - `LOAD 0x5a9540 ... R E 0x4000`
  - `LOAD 0x14074f0 ... RW  0x4000`
  - `LOAD 0x14a2b40 ... RW  0x4000`
- **AAR 内容核验**：包含 `jni/arm64-v8a/libaether_mobile_ffi.so (21671072B)`，**零** `androidx.compose.*` 条目。
- **Gradle 单测**（`:aether-client-sdk:testDebugUnitTest`，退出码 `0`）：**22 / 22 通过**（`AetherHitlContractTest` 2、`AetherStreamStateTest` 17、`AndroidKeyToHidMapperTest` 3）。
- **契约门禁**（退出码 `0`）：
  - `python -I -B scripts/verify_sdk_contracts.py --check`（`version=0.8.5 tunnel_tags=29 c_abi=21 ffi_funcs=12`）
  - `python -I -B scripts/verify_design_system_contracts.py --check`（`schema=2.0.0 edition=final-aetherdesk-v2 files=16`）
  - `python -I -B -m unittest discover -s scripts/tests -p "test_*contracts.py" -v`（29 / 29 通过）
  - `python -I -B scripts/verify.py --static-only`（0 violations）
- **可复现构建命令**：`.\scripts\android-build-sdk.ps1 -PublishLocal:$false`（仅产出到 worktree `build/outputs/aar/`，不覆盖 `sdk/android/maven/.../0.8.4/`）。

### Rust Workspace 全量校验（退出码均 `0`）

| 命令 | 退出码 | 关键结果 |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | `0` | 全部格式检查通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | `0` | 全 13 个 workspace 成员零警告零错误 |
| `cargo test --workspace` | `0` | **232 通过 / 0 失败 / 6 忽略**（较 T1 的 228 新增 +4：`audit_open_failure_rolls_back_and_max_shards_evicts_oldest_first` + `hitl_error_code_and_ttl_helpers_match_frozen_contract` + `hitl_v2_ffi_roundtrip_negatives_and_background_thread_contract` + `hitl_v2_ffi_audit_unavailable_fails_closed_32008`；doc-tests 全 0 通过） |
| `aether-core` 专项 | `0` | `audit::tests` 9/9 + `tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation` 1/1 |
| `aether-mobile-ffi` 专项 | `0` | 17/17 通过（含 v1 `mobile_agent_host_and_client_roundtrip_over_quic` 与全部 v2 正/负例及 `aether-mobile-rt` 线程名断言） |

## 4. 未验证项与遗留风险

- **PICO / Android 真机未验证**：本机仅完成 Rust 单测、QUIC loopback、arm64-v8a `libaether_mobile_ffi.so` 交叉编译、Gradle 单测与 Release AAR 打包；未在 PICO OS 6 / Android 真机上验证真实 UniFFI JVM 回调线程、眼手物理确认防误触、安装与运行时行为。
- **远端发布未执行**：按任务边界，本轮仅本地 commit，未 push、未建 PR、未发布至 MavenLocal/Maven Central/GitHub Release，仓库内既有 `sdk/android/maven/com/aetherdesk/aether-client-sdk/0.8.4/` 保持原样未覆盖。
- **`apps/desktop-tauri` 与 TS 前端审批 UI**：`apps/desktop-tauri` 位于 Cargo workspace 之外未修改/未验证；桌面与前端 HITL 审批弹窗 UI 不在本轮 T+2 FFI/SDK 范围内。
- **旧文档陈旧说明**：`docs/E2E_MATRIX.md`、`docs/SDK_CONTRACT_SUMMARY.md`、`docs/USER_PATHS.md` 中仍保留对历史 `0.5.1` 漂移的引用记录与 `0.8.4` 基线说明（`scripts/verify-ux-docs.mjs` 与 `scripts/e2e/e2e.test.mjs` 仍锚定旧 `0.8.4` 制品校验），不在本轮改动，待后续发版时一并清理。
