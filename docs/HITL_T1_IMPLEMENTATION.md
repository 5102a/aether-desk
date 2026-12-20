# HITL T+1 Rust 协议 / 审批 / 审计实现说明

任务：OKR-HITL-T1（GOAL-OKR-01，源自 HITL-01 冻结契约与首席 2026-12-19 裁决）。
基线：`main@1b5734e`；工作分支：`5102a/hitl-t1-impl`（本地未提交，待用户授权后再评审/合并）。

## 1. 实现范围

| 模块 | 文件 | 说明 |
| --- | --- | --- |
| 纯数据契约 | `crates/aether-protocol/src/approval.rs` | `AgentRpcRequestV2` / `AgentRpcResponseV2`、`ApprovalChallenge`、`ApprovalDecisionPayload`、`ApprovalTicket`、`ApprovalStatusEvent` / `ApprovalStatusQuery`、`AuditLogEntryV2`、`AuditChainAnchor`、`AuditManifest` / `AuditShardInfo`、`HitlErrorCode`、`RiskTier`、`ApprovalDisposition`、`CallerKind`、`ApprovalMode`、`ConfirmationChannel`、`ApprovalState`（含合法转移表）及冻结常量。零异步/I/O。 |
| 传输流类型 | `crates/aether-protocol/src/tunnel.rs` | 新增 `TunnelStreamKind`：`0x1B ApprovalRequest`、`0x1C ApprovalDecision`、`0x1D ApprovalStatus`；`PeerPermissions` 新增 `audit_read`（默认 `false`）。
| 审批闸门 | `crates/aether-core/src/agent_hub/approval.rs` | `RiskClassifier`（T0–T3 方法矩阵）、`ApprovalGate`（一次性 HMAC 票据签发/绑定校验/原子消费、有界 FIFO 队列、同任务单 pending、TTL 过期清理、取消清理、`decide` 状态机、`AuditSink` 联动）、`effective_auto_approve`、`detect_forbidden_bypass_flag`、`is_skills_path`。 |
| 审计 | `crates/aether-core/src/audit.rs` | `AuditLogger::record_v2`（4 MiB 分片轮转、≤8 分片、30 天保留、`manifest.json` 链尾哈希）、SHA-256 哈希链（`prev_hash` + canonical JSON）、`verify_audit_chain` / `verify_chain`、`ResilientAuditSink`（T2/T3 写失败 fail-closed `-32008`，T0 内存缓冲告警）、脱敏（ANSI/CR/LF 清理、私钥块/Bearer/常见 token 前缀/JWT/敏感字段黑名单、预览 ≤512 字符）、仅记录 `canonical_args_sha256`。`read_recent` / `read_recent_audit_entries` 兼容旧版 v1 JSONL 与 v2 混合文件。 |
| 服务编排 | `crates/aether-core/src/agent_hub/mod.rs` | `on_agent_rpc_v2`（v2 唯一入口，执行前完成风险分级/审批/审计）、`handle_local_a2a_rpc_v2`（受信任本地进程调用方）、`on_approval_decision`、`on_approval_status`、`caller_kind_for_peer`；A2A 任务 `ownerPeerId` 校验、`cancel` 联动清理 pending；A2aHttp 透传 `caller_peer/trace_id/hop_count/request_id`；`cancel_local_task` 同时取消 pending 审批。 |
| 隧道 Host/Client | `crates/aether-core/src/tunnel.rs` | 0x1B/0x1C/0x1D Host handler；`TunnelClient::call_agent_rpc_v2` / `send_approval_decision` / `query_approval_status`；Host 侧强制 `caller_peer = 已验证 QUIC peer`，远端 peer 只能提交 `deny/cancel`，禁止伪造 `ApproveOnce` 或 `PhysicalConfirm`；未知流类型仅关闭单条子流；`AuditQuery(0x15)` 要求 `PeerPermissions.audit_read`（默认拒绝并写审计）。 |
| HTTP 网关 | `crates/aether-core/src/agent_hub/gateway.rs` | 本地/远端网关统一走 v2 闸门；解析/编码 `X-Aether-Approval-Ticket`（hex JSON）、`X-Aether-Request-Id`、`X-Aether-Hop-Count`、`X-Aether-Caller-*`；规范化透传 `-32005..-32011` 错误码；保留 `gateway_post_raw` 兼容包装，新增 `gateway_post_raw_with_headers`。 |
| 适配器 | `crates/aether-core/src/agent_hub/adapters.rs` | `execute_cli_agent_approved` 仅在收到有效批准票据（`dangerous_cli_flags_allowed`）时注入 `--dangerously-skip-permissions` / `--mode auto` / `--permission-mode acceptEdits`；`extra_args` 中的绕过旗标一律拒绝（`PermissionDenied`）；新增 `A2aHttpProxyContext` 与 `proxy_http_a2a_with_context` 透传调用方/追踪头。 |
| 配置默认值 | `crates/aether-core/src/app_config.rs`、`apps/aether-desk/src/agent_hub_ui.rs`、`crates/aether-mobile-ffi/src/agent_hub_ffi.rs`、`packages/contracts/src/config.ts` | `auto_approve` 默认值由 `true` 翻转为 `false`（Rust 默认/preset、FFI 转换、TS Zod schema、桌面新建表单）。 |
| 本地调用方迁移 | `apps/aether-desk/src/main.rs`、`apps/aether-viewer/src/agent_cli.rs` | 进程内本地 A2A 调用改走 `handle_local_a2a_rpc_v2`，避免旧 v1 入口把本地 `message/send` 降级拒绝。 |
| 合约测试 | `crates/aether-protocol/tests/hitl_vectors.rs`、`crates/aether-protocol/tests/compat_vectors.rs`、`crates/aether-core/src/{agent_hub/approval.rs, agent_hub/adapters.rs, audit.rs, tunnel.rs}` | 见第 3 节。 |

未实现（留给 T+2）：Android/iOS FFI 审批 API 暴露、Android AAR、PICO/Spatial 真机联调、TS 前端审批 UI、PICO 真机设备清单执行。

## 2. 与冻结契约对照

- **错误码 canonical**：`-32005 ApprovalRequired`、`-32006 ApprovalDenied`、`-32007 ApprovalExpired`、`-32008 AuditSinkUnavailable`、`-32009 RequestCanceledOrTimedOut`、`-32010 UpstreamOrCallbackError`、`-32011 ApprovalBypassRejected`（定义于 `HitlErrorCode`）。
- **风险分级**：按 2026-12-19 Spatial 方法矩阵落地（T0 只读 / T1 UI 写入 / T2 远端控制 / T3 破坏性），
  - 远端对 `a2a.discover_agents`、`skills.list/load` 返回 DENY；对 `web.search/fetch`、`mcp.list_servers`、`workspace.list_files/read_file` 返回 HARD_DENY。
  - `environment.switch(pico_system_env_picker)`、`input.configure(openSystemDialog=true)`、`stream.send_input(type_text|shortcut)`、`mcp.call_tool`、`workspace.write_file(skills/**)`、`workspace.delete_file` 均升级到 T2/T3。
  - 未分类方法默认 T2 需审批；`UnverifiedPeer` 非 T0 一律 HARD_DENY；不支持 v2 的 peer 非 T0 一律拒绝（不静默回退 `auto_approve=true`）。
- **TTL / 队列**：T1/T2=120s、T3=60s、批准票据 `grant_ttl_ms=15s`；过期返回 `-32007`；`MAX_PENDING_APPROVALS_PER_DEVICE=8`、同任务仅 1 条 pending、严格 FIFO、超限拒绝零副作用；T2/T3 需物理确认，语音/远端确认不构成批准；票据 `ApproveOnce` 一次性原子消费。
- **auto_approve 翻转**：所有默认值 `false`；`effective_auto_approve` 仅允许本地 `T1` 且显式配置为 `true` 时生效，远端/unverified/T2/T3 恒为 `false`。
- **审计 fail-closed**：T2/T3（及非 T0）审计写失败返回 `-32008` 且不产生副作用；T0 写失败进入内存告警缓冲。
- **AuditQuery(0x15) 鉴权**：要求对端具备 `audit_read` 权限（默认 `false`），无权时返回空列表并写一条拒绝审计。
- **跨端交换**：`AgentRpcResponseV2.audit_anchor_hash` / `AuditChainAnchor` 仅含 `trace_id` 与链尾哈希锚点，不交换完整审计内容。
- **v1 兼容**：旧 `handle_local_a2a_rpc` 仅允许 T0 只读，其余返回 `-32011`；`TunnelStreamKind` 保留 0x17/0x18 既有语义；`TunnelStreamKind::try_from` 对新标签向后兼容。建议保留窗口至少 1 个 minor/release（待 T+2 联调后再评估收紧）。
- **旧版 v1 遇 0x1B**：Host 收到未知流标签仅关闭单条 substream（`dispatch_host_stream`），不影响同一 `ALPN_AETHER_TUNNEL_V1` 连接上的 0x17/0x18；已加回归测试。

### 公共 API 变更与影响

1. `LocalAgentConfig.auto_approve` 默认值 `true -> false`（Rust / FFI / TS / 桌面新建表单）：既有用户显式保存的 `true` 仍被读取，但仅对本地 T1 生效。
2. `PeerPermissions` 新增 `audit_read`（`#[serde(default)] = false`）：旧配置反序列化后默认拒绝 `AuditQuery`，需要显式授权；旧测试已同步更新授权。
3. `TunnelStreamKind` 新增 0x1B/0x1C/0x1D；`TunnelStreamKind::try_from` 对未知值仍报错。
4. `handle_local_a2a_rpc` 语义收紧为 v1 兼容（T0 只读）；新增 `handle_local_a2a_rpc_v2`，仓库内本地调用方已迁移（`apps/desktop-tauri` 在 workspace 之外未修改、未编译验证）。
5. `AuditLogger::record` 保持签名但改为写入 v2 哈希链；`read_recent` 同时兼容 v1/v2 行。
6. `execute_cli_agent` 保持签名（默认无批准，不注入危险旗标）；新增 `execute_cli_agent_approved`。
7. `proxy_http_a2a` 与 `gateway_post_raw` 保留原签名，内部委托新 `_with_context` / `_with_headers` 版本。
8. 本地 `message/send` / `message/stream` 通过新 v2 路径在 T+1 阶段会返回 `-32005` 审批挑战（等待 T+2 桌面审批 UI 接入）；这是契约要求的 T2 强审批行为，需在 T+2 前知会用户。

## 3. 合约测试覆盖

`aether-protocol`（`hitl_vectors.rs`、`compat_vectors.rs`、`src/tunnel.rs`）：
- 冻结常量与 canonical 错误码；审批状态机合法/非法转移；T0–T3 TTL 与物理确认契约。
- `AgentRpcRequestV2` / `AgentRpcResponseV2` / `ApprovalChallenge` / `AuditLogEntryV2` 的 JSON 与 postcard golden vector roundtrip。
- 旧版 v1 控制消息判别值、数据报头、流标签 0x01..0x1D 冻结；未知未来 kind 仅跳过。

`aether-core`：
- `agent_hub::approval`：风险矩阵与降级规则；未审批 T2/T3 返回 `-32005` 且零副作用/零票据；伪造/哈希不匹配/跨 peer/重放票据返回 `-32011`；票据与挑战过期 `-32007`；T2/T3 物理确认强制与语音无效；队列上限 8、同任务单 pending、FIFO；超时/取消清理无泄漏；故障 `AuditSink` 对 T2/T3 fail-closed `-32008`、T0 内存缓冲；绕过旗标检测。
- `audit`：哈希链与 manifest 轮转/裁剪验证；篡改文件/条目/manifest 链尾后 `verify_chain` 为 `false`；脱敏不落盘 token/私钥/敏感字段且预览 ≤512；v1/v2 混合 JSONL 读取兼容。
- `tunnel`：无 `audit_read` 权限的 `AuditQuery` 被拒绝并写审计；未知流标签仅关闭单子流且 0x17/0x18/0x01 保持可用；ANSI 清理。
- `agent_hub::adapters`：批准位门控危险 CLI 旗标（`auto_approve=true` 也无法绕过）；`extra_args` 绕过旗标在 spawn 前拒绝。
- `agent_hub` E2E：本地网关远端 A2A `message/send` 未审批返回 `-32005` + T2 challenge，物理确认后携带一次性票据成功执行，重放返回 `-32011`，hop 限制生效。

## 4. 独立复核整改（HITL-T1-FIX-1，F1–F8）

承接独立复核 `ctx_44fb27b9bed2`（`partial` 结论），逐条修复如下：

| 编号 | 级别 | 修复位置 | 做法 | 对应回归测试 |
| --- | --- | --- | --- | --- |
| F1 | High | `crates/aether-core/src/tunnel.rs:773`, `crates/aether-core/src/agent_hub/mod.rs:921`, `crates/aether-core/src/agent_hub/approval.rs:576,1836` | 新增 `query_status_for_peer` / `on_approval_status_for_peer`，绑定已验证 QUIC `caller_peer`；仅挑战属主（或本机 `"local"` / `device_id`）可查询状态及取得已签名票据，非属主一律返回 `-32011 ApprovalBypassRejected`（`ticket=None`，不泄露 `task_id`/`trace_id`）并写入 `approval_status_rejected`（及 Host 侧 `approval_status`）审计，不改变挑战/票据状态。 | `agent_hub::approval::tests::non_owner_peer_cannot_query_status_or_decide_and_is_audited`、`tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation` |
| F2 | High | `crates/aether-core/src/tunnel.rs:714`, `crates/aether-core/src/agent_hub/mod.rs:882`, `crates/aether-core/src/agent_hub/approval.rs:576,1085` | 新增 `decide_for_peer` / `on_approval_decision_for_peer`，在校验队列顺序/状态迁移前强制验证 `caller_peer` 属主身份；非属主提交 `Deny`/`Cancel` 一律拒绝（`-32011`）并写入 `approval_decision_rejected`（及 Host 侧 `approval_decision`）审计，原挑战保持不变。 | `agent_hub::approval::tests::non_owner_peer_cannot_query_status_or_decide_and_is_audited`、`tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation` |
| F3 | Med | `crates/aether-core/src/tunnel.rs:376,454` | 新增 `extract_jsonrpc_error`；v1 `0x19 AgentRpcStream` 不再丢弃 `worker.await` 返回值或发空 `End`，而是检测到 JSON-RPC 错误后原样发射 `AgentStreamFrame::Error { message }`（保留 `-32011` 错误码与消息），join 失败亦发射 `-32010` 错误帧。 | `tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation` |
| F4 | Med | `crates/aether-core/src/agent_hub/a2a.rs:139,147`, `crates/aether-core/src/agent_hub/mod.rs:637,804` | 为 `TaskState` 增加 `hitl_error_code` / `from_hitl_error_code`，将 `TaskState::InputRequired` 双向映射到 `HitlErrorCode::ApprovalRequired (-32005)`（`RequestCanceledOrTimedOut` 映射到 `Canceled`）；`gate_error_response` 在 `error.data.taskState` 输出 `"input-required"`，`authorize_and_execute_v2` 仅在已存在任务时同步状态（保留未审批零副作用）。 | `agent_hub::a2a::tests::task_state_input_required_maps_to_hitl_approval_required`、`agent_hub::tests::p2p_quic_a2a_discovery_rpc_artifact_and_http_gateway_e2e`（`taskState == "input-required"` 断言） |
| F5 | Med | `docs/HITL_T1_IMPLEMENTATION.md`（本节与第 5 节） | 补全完整模型链与显式改派原因（非静默换模型）。 | 文档复核 |
| F6 | Low | `crates/aether-core/src/audit.rs:910,1028` | `OpenOptions::open` 失败分支补调用 `restore_rotation(&mut st)` 回滚轮转与 manifest；修正过期分片裁剪循环与注释一致（保留最新分片作为链锚，仅裁剪较旧的过期分片并移除阻断过期裁剪的 `kept.len() < max_shards - 1` 条件）。 | `audit::tests::audit_expired_pruning_keeps_newest_anchor_and_manifest_failure_rolls_back` |
| F7 | Low | `crates/aether-core/src/agent_hub/approval.rs:37,58,542,1002`, `crates/aether-core/src/agent_hub/gateway.rs:208`, `crates/aether-core/src/agent_hub/mod.rs:1085`, `crates/aether-core/src/tunnel.rs:376` | (1) `fill_random_hex` / `try_new_with_rng` 检查 CSPRNG 返回值，失败 fail-closed 返回 `-32010`（`ApprovalGate::new` 不再忽略失败继续用全零密钥）；(2) 移除模块级 `#![allow(clippy::result_large_err)]`，将 `GateError` 的 `challenge`/`audit_anchor` 与 `Lookup::NonOwner` 改为 `Box<...>`，零警告通过 clippy；(3) `gateway.rs` 非法 `x-aether-hop-count` 返回错误拒绝（`-32011`），不再回退为 `0`；(4) `approval_queue_full` 与 `agent_hub_v1_reject` 写入审计；(5) v1 `0x18 AgentRpc` 通过 `extract_jsonrpc_error` 将 JSON-RPC 错误置为 `ok=false, error=Some(msg)`。 | `agent_hub::approval::tests::csprng_failure_fails_closed_and_queue_full_writes_audit`、`agent_hub::gateway::tests::invalid_hop_count_header_is_rejected_instead_of_defaulting_to_zero`、`tunnel::tests::hitl_tunnel_ownership_0x1c_0x1d_and_v1_0x18_0x19_error_propagation` |
| F8 | Note | 分支 `5102a/hitl-t1-impl` | 本轮按指令不 commit/push/改名，PR 步骤前再将分支重命名为 `feat/hitl-t1-impl`。 | — |

## 5. 验证命令与真实退出码（`CARGO_BUILD_JOBS=1`，单进程串行）

### 模型链（显式改派，非静默换模型）

1. `omp opendesign-neon/opendesign-gemini-4-neon`（effort: `high`）— 触发 `usageLimitReached`，显式改派。
2. `omp opendesign-ds/deepseek-v4.1-flash`（effort: `high`）— 触发 `usageLimitReached`，显式改派。
3. `antigravity gemini-helium`（effort: `high`）— 首席批准，Antigravity 5h 额度于 `06:34` 重置后启动；独立复核（`ctx_44fb27b9bed2`）与本轮整改（`HITL-T1-FIX-1`）均在此模型上显式完成。

### 本轮复验结果（`gemini-helium` / `high`，`approval.rs` 已移除 `#![allow(clippy::result_large_err)]` 并改为 `Box` 化大字段）

| 命令 | 退出码 | 关键结果 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | `0` | 全部格式检查通过 |
| `python -B scripts/verify.py --static-only` | `0` | `PASS [static-guards] 0 violations` |
| `cargo check --workspace --all-targets` | `0` | 覆盖全部 13 个 workspace 成员，9.31s |
| `cargo test --locked -p aether-protocol -p aether-core` | `0` | `aether-core` 单测 **73 通过 / 0 失败 / 1 忽略**（新增 6 项回归测试 + 增强 1 项 E2E），`session_recovery` 2 通过，`update_recovery` 1 通过；`aether-protocol` 单测 5 通过，`compat_vectors` 4 通过，`hitl_vectors` 5 通过；doc-tests 0 通过 |
| `cargo clippy --locked -p aether-core --all-targets -- -D warnings` | `0` | 零警告零错误，6.77s（已移除 `result_large_err` allow） |
| `cargo clippy --locked -p aether-protocol --all-targets -- -D warnings` | `0` | 零警告零错误，0.16s |

## 6. PR #73 CI 失败整改（HITL-T1-CI-FIX，run 50551732907）

承接 PR #73（分支 `feat/hitl-t1-impl`，已合并 `origin/main@eb476af`）run `50551732907` 失败，逐条修复如下：

| 编号 | 失败 Job | 根因与修复位置 | 做法 | 对应验证 |
| --- | --- | --- | --- | --- |
| CI-1a | Fast Gate | `contracts/sdk-contract-snapshot.json:152-155` | HITL-T1 新增 `TunnelStreamKind::{ApprovalRequest=0x1B, ApprovalDecision=0x1C, ApprovalStatus=0x1D}` 未写入基线快照，触发 `verify_sdk_contracts.py --check` 3 项漂移。使用官方脚本 `python -I -B scripts/verify_sdk_contracts.py --write` 重生成快照（仅追加 3 个已冻结的预留流标签，不改动 `scripts/verify_sdk_contracts.py` 及其 `planned_reservations`）。 | `python -I -B scripts/verify_sdk_contracts.py --check`（退出码 `0`，`tunnel_tags=29`） |
| CI-1b | Fast Gate（被前置失败掩盖） | `scripts/tests/test_sdk_contracts.py:125-144` | 负例 `test_tunnel_stream_kind_reserved_tag_collision_fails` 原先锚定 `"    AgentArtifactFetch = 0x1A,\n}"`，新增 `0x1B..=0x1D` 后替换静默失效。改为按枚举结构正则插入 `CustomCollidingStream = 0x1B,` 并显式断言 `count == 1` 与包含新变体，确保负向碰撞检查（退出码 `1`、`reserved tag 0x1B`）不再静默空跑。 | `test_sdk_contracts.SdkContractGateTests.test_tunnel_stream_kind_reserved_tag_collision_fails`（通过） |
| CI-1c | Fast Gate（被前置失败掩盖） | `scripts/tests/test_spatial_wp00_contracts.py:63,270-310` | 原 `test_hitl_is_still_planned_not_implemented_in_source` 锁死 T+1 之前的 4 条断言（无 `ApprovalRequest`、`auto_approve: true`、`jsonl.prev`、无 `canonical_args_sha256`）。经协调器批准重命名为 `test_hitl_t1_implemented_while_ffi_v2_remains_pending`，将该 4 条更新为 T+1 正向证据（`0x1B..=0x1D`、`ApprovalGate`、`auto_approve: false`、`prev_hash`、`manifest.json`、`canonical_args_sha256`），断言总数增加且完整保留 `planned_reservations`、`fn on_agent_rpc(`、非 `on_agent_rpc_v2`、`spawn_blocking`、`-32010` 约束。未修改 `scripts/verify_sdk_contracts.py`。 | `python -I -B -m unittest discover -s scripts/tests -p "test_*contracts.py" -v`（29/29 通过，退出码 `0`） |
| CI-2 | Build & Test ×3 OS | `crates/aether-mobile-ffi/src/agent_hub_ffi.rs:1007-1174` | `mobile_agent_host_and_client_roundtrip_over_quic` 通过 v1 `0x18 AgentRpc`（`call_remote_agent_rpc`）发送 T2 `message/send`；HITL-T1 正确拒绝非 T0 的 v1 调用（返回 `-32011 ApprovalBypassRejected`），且 `tunnel.rs:433-436` 将 JSON-RPC 错误如实透传为 `ok=false`，导致旧断言 `assert!(rpc_resp.ok)` 在三平台一致失败。按批准口径不绕过审批、不放宽 `caller_peer`、不新增 v2 FFI：为 `EchoHostCallback` 增加 `rpc_calls: Arc<AtomicUsize>`，断言 T2 `message/send` 返回 `!ok` + 精确 `-32011` + `error.is_some()` + `rpc_calls == 0`；并追加 T0 只读 `workspace.get_state` 走同一 QUIC 链路返回 `ok` + `"mobile:spatial-assistant:ok"` + `rpc_calls == 1`。 | `cargo test --locked -p aether-mobile-ffi --lib`（14 通过 / 0 失败，退出码 `0`） |

> 冻结契约变更理由：`0x1B ApprovalRequest`、`0x1C ApprovalDecision`、`0x1D ApprovalStatus` 为 `docs/HITL_CONTRACT_T0.md` 预先冻结并保留的 `TunnelStreamKind` 标签，此次仅是 T+1 实现落地后的正式入快照同步（向后兼容增量，未重排或修改既有 `0x01..=0x1A` 标签）。`v2` FFI 方法（如 `on_agent_rpc_v2` / `call_agent_rpc_v2`）与 `agent_hub_ffi.rs` 注入 `audit_logger` 仍属 **T+2 范畴，当前未实现也未验证**。

### 第 2 轮复验命令与真实退出码（`CARGO_BUILD_JOBS=1`，单进程串行）

| 命令 | 退出码 | 关键结果 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | `0` | 全部格式检查通过 |
| `python -B scripts/verify.py --static-only` | `0` | `PASS [static-guards] 0 violations` |
| `python -I -B scripts/verify_sdk_contracts.py --check` | `0` | `PASS [verify-sdk-contracts] version=0.8.4 tunnel_tags=29 c_abi=21 ffi_funcs=9` |
| `python -I -B scripts/verify_design_system_contracts.py --check` | `0` | `PASS [verify-design-system-contracts] schema=2.0.0 edition=final-aetherdesk-v2 files=16` |
| `python -I -B -m unittest discover -s scripts/tests -p "test_*contracts.py" -v` | `0` | `Ran 29 tests — OK` |
| `cargo check --workspace --all-targets` | `0` | 全 workspace 检查通过，9.99s |
| `cargo test --locked -p aether-mobile-ffi --lib` | `0` | 14 通过 / 0 失败 / 0 忽略（含 `mobile_agent_host_and_client_roundtrip_over_quic`） |
| `cargo test --locked -p aether-protocol -p aether-core` | `0` | 见下表（与全量 workspace 一致） |
| `cargo test --locked --workspace` | `0` | 合计 **228 通过 / 0 失败 / 6 忽略**（`aether-c-abi` 3、`aether-core` lib 83/1 ignored + `session_recovery` 2 + `update_recovery` 1+1、`aether-desk` 7/2 ignored、`aether-desk-runtime` 10/1 ignored、`aether-host` 1、`aether-media` 9/1 ignored、`aether-mobile-ffi` 14、`aether-platform` 20、`aether-protocol` 5+4+5、`aether-renderer` 1、`aether-transport` 54/1 ignored、`aether-uniffi-bindgen` 0、`aether-viewer` 8；doc-tests 全 0 通过） |
| `cargo clippy --locked -p aether-protocol --all-targets -- -D warnings` | `0` | 零警告零错误，4.57s |
| `cargo clippy --locked -p aether-core --all-targets -- -D warnings` | `0` | 零警告零错误，15.42s |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | `0` | 零警告零错误，42.82s |

> **T+2 后续进展**：FFI v2 回调/审批/审计暴露、Android SDK `0.8.5` 升级及 T1 复核遗留 3 项非阻塞 minor（远端 `0x1C` `Deny`/`Cancel` 显式白名单、`open()` 失败直测、`max_shards` 淘汰顺序）已在分支 `feat/hitl-t2-ffi-sdk` 合入，详见 [HITL_T2_FFI_SDK.md](HITL_T2_FFI_SDK.md)。

## 7. 未验证项

- **v2 FFI 方法（T+2）**：`MobileAgentHostCallback::on_agent_rpc_v2`、UniFFI `call_agent_rpc_v2` 及 `agent_hub_ffi.rs` `audit_logger` 注入均属 T+2，未实现且未验证（移动 Host 当前对 T2/T3 保持 fail-closed）。
- `apps/desktop-tauri`（在 `Cargo.toml` 的 `workspace.exclude` 中）未修改、未编译验证，其本地 A2A 调用仍走旧 v1 入口。
- `packages/contracts` TS 侧构建/测试未在本次运行（仅在 T+1 改了 `auto_approve` 默认值为 `false`）。
- T+2：Android AAR / 调试 APK 真机验证、iOS 未签名构建运行、PICO 真机与 Spatial 联调、TS 前端审批 UI、二维码/共享链接审批流。
- 真实桌面/GUI/host/viewer/输入/媒体路径未运行（遵循本机黑屏红线，仅编译与单测）。

## 8. 遗留风险与后续

1. **本地 T2 审批 UI 缺口**：`message/send`、`message/stream` 等 T2 调用在 T+1 缺少桌面审批弹窗，本地 GUI/CLI 会收到 `-32005` 挑战（`error.data.taskState = "input-required"`）；需在 T+2 接入本地审批 UI 或物理确认面板。
2. **v1 兼容窗口**：`handle_local_a2a_rpc` 与非 v2 远端对端仅允许 T0；拒绝时已写 `agent_hub_v1_reject` 审计并正确回传 `-32011`（`0x18 ok=false`、`0x19 Error` 帧）；需与 Spatial/Android 侧约定下线窗口（建议 ≥1 minor/release）。
3. **`audit_read` 权限迁移**：既有配对设备反序列化后默认无审计查询权限；升级说明需提示用户重新授权。
4. **`apps/desktop-tauri` 未迁移也未编译验证**：如该构建仍在发布链路中，需要在可编译环境同步迁移到 `handle_local_a2a_rpc_v2`。
5. **票据签名密钥**：`ApprovalGate` 进程内随机 HMAC 密钥（`SystemRandom` fail-closed）仅本机校验，重启后旧票据全部失效（符合一次性短期票据设计）；跨进程/重启持久化不在 T+1 范围。
6. **审计分片裁剪与回滚**：按 30 天/8 分片裁剪过期分片时保留最新分片作为链锚；`open`/`append`/`persist_manifest` 任一步失败都会调用 `restore_rotation` 回滚；若需第三方离线验链，应配合跨端锚点/外部备份。
7. **审计打开失败专项测试**：当前回归测试已覆盖过期裁剪保锚与 `manifest.json` 阻塞导致的 `restore_rotation` 回滚；`open()` 独立失败路径（例如目录权限拒绝）在跨平台单测中未加生产注入钩子，仅经代码审查确认与 `append`/`persist_manifest` 共享同一 `restore_rotation` 函数。
8. **分支命名（F8）**：当前分支为 `5102a/hitl-t1-impl`（未 commit/push/merge）；提交 PR 前按约定改名为 `feat/hitl-t1-impl`。
