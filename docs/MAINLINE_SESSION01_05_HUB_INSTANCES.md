# KR1.9 SESSION-01..05：常驻默认入口与多会话实例（离线协议/核心层）

## 1. 范围

本切片在 `aether-core` 的 Agent Hub 核心层新增离线会话/实例注册表，覆盖 KR1.9 SESSION-01..05：

| 验收项 | 能力 |
| --- | --- |
| SESSION-01 | 每个已配对端点在首次配对时创建唯一且稳定的默认实例与默认会话；未指定会话/实例的消息、空闲超时、断连重连、UI 关闭、重复配对都不替换默认上下文，历史消息持续保留并共享。 |
| SESSION-02 | 默认实例与默认会话不可被停止/移除/删除（任何调用者均返回 `PRIMARY_INSTANCE_PROTECTED` / `PRIMARY_SESSION_PROTECTED`）；端点吊销/解绑后双向流量与新建操作 fail-closed，默认上下文保留供重新授权/重新配对；受保护与拒绝操作写入审计。 |
| SESSION-03 | 默认实例下可创建带唯一 ID 与父级归属的子实例；子实例拥有独立会话与任务命名空间；停止/移除单个子实例只影响该子实例，默认实例与兄弟实例不受影响；停止/移除后的实例拒绝新消息/新会话。 |
| SESSION-04 | 新会话 `new_session`、附着 `attach_session`、恢复 `resume_session` 语义明确：附着到运行中的会话复用同一运行且不重复派发（幂等，执行计数不增）；恢复历史会话保留历史并仅派发一次新运行；默认会话身份/历史不被派生会话替换。 |
| SESSION-05 | 显式快照保存/加载（JSON + SHA-256 校验 + 结构不变量校验）；加载后执行崩溃恢复：运行中运行标记为中断，运行中动作标记为未知且不自动重跑，已完成动作执行计数不变，待处理动作可继续；未知动作必须使用匹配的幂等键显式确认完成或重试。 |

实现文件：

- `crates/aether-core/src/agent_hub/sessions.rs`：核心模块、状态模型、注册表、快照与校验。
- `crates/aether-core/src/agent_hub/mod.rs`：`pub mod sessions;` 与 `AgentHubService::hub_sessions()` 共享注册表句柄（构造时注入同一 `AuditLogger`）。
- `crates/aether-core/tests/session01_05_hub_instances.rs`：9 个集成测试（含并发交替发送、恢复与损坏快照探针）。

### 明确边界（本切片未做）

- **未新增或修改协议线缆标签**：未改动 `crates/aether-protocol`、`contracts/sdk-contract-snapshot.json` 或 tunnel/A2A 消息格式；本模块是核心层新增 API，现有协议与 SDK 契约保持不变。
- **未接线到运行时主循环 / GUI / CLI / FFI / tunnel handler**：`AgentHubService` 仅暴露共享注册表句柄；快照保存、加载与恢复由调用方显式驱动，没有后台自动持久化或真实进程重启逻辑。
- **未进行真实主机/服务/网络/GUI/截图/输入验证**：测试仅使用本机内存状态、临时目录与合成执行器，无真实 `aether-host`、计划任务、真实网络或真实 HOME 访问。
- **执行器为可注入接口**：`SessionExecutor::start_run` 仅记录/通知运行开始，不代表真实 Agent 运行进程；执行成功/失败状态需调用方通过 `complete_session_run` / 任务动作 API 驱动。

## 2. 状态模型与关键约定

- 默认实例 ID：`<endpoint_lower>::default`；默认会话 ID：`<endpoint_lower>::default::session`。
- 子实例 ID：`<endpoint>::child-NNNN`；派生会话 ID：`<endpoint>::session-NNNN`；任务 ID：`<endpoint>::task-NNNN`；动作 ID：`<task_id>::step-NN`；运行 ID：`<session_id>::run-N`。
- 状态容器 `HubSessionState` 使用 `BTreeMap` 保证确定性顺序，含 `schema_version = 1`、端点/实例/会话/任务、序列计数器与审计条目 `SessionAuditEntry`。
- 错误码 `SessionErrorCode`（`SCREAMING_SNAKE_CASE`）：`PRIMARY_INSTANCE_PROTECTED`、`PRIMARY_SESSION_PROTECTED`、`UNAUTHORIZED`、`ENDPOINT_NOT_PAIRED`、`ENDPOINT_REVOKED`、`DEFAULT_CONTEXT_MISSING`、`INSTANCE_NOT_FOUND`、`INSTANCE_STOPPED`、`INSTANCE_REMOVED`、`SESSION_NOT_FOUND`、`SESSION_NOT_RUNNING`、`SESSION_REMOVED`、`TASK_NOT_FOUND`、`ACTION_NOT_FOUND`、`ACTION_NOT_RETRYABLE`、`UNKNOWN_ACTION_REQUIRES_RESOLUTION`、`IDEMPOTENCY_KEY_MISMATCH`、`EXECUTOR_FAILED`、`INVALID_REQUEST`、`SNAPSHOT_IO`、`SNAPSHOT_CORRUPT`、`SNAPSHOT_INVARIANT_VIOLATION`。
- 所有变更与拒绝操作均记录 `SessionAuditEntry`；若注入 `AuditLogger`，同时写入既有哈希链审计日志（`allowed=false` 表示拒绝）。

## 3. 逐项实现与测试映射

### SESSION-01 常驻默认入口

- 实现：
  - `pair_endpoint`（`sessions.rs:670`）：首次配对创建默认实例+默认会话；重复配对复用现有默认上下文，缺失默认上下文时 fail-closed（`DEFAULT_CONTEXT_MISSING`）。
  - `send_message` / `send_message_from_connection`（`sessions.rs:1581` / `1593`）：无选择器或 `SessionSelector::Default` 路由到默认会话，返回 `routed_to_default=true` 与 `history_len`；`SessionSelector::Instance` 指向实例主会话。
  - 生命周期钩子：`disconnect_endpoint`（`:998`）、`reconnect_endpoint`（`:1049`）、`handle_idle_timeout`（`:1097`）、`handle_ui_closed`（`:1150`）均保留默认实例/会话/历史。
- 测试：`session01_unspecified_messages_share_default_context_and_survive_lifecycle_events`（测试文件 `:77`）覆盖多连接无选择器共享默认上下文、选择器等价、空闲/UI 关闭/断连重连、重复配对与历史保留。

### SESSION-02 默认入口保护与吊销 fail-closed

- 实现：
  - `stop_instance`（`sessions.rs:1381`）与 `remove_instance`（`:1479`）：`is_default` 实例无论调用者是谁都返回 `PRIMARY_INSTANCE_PROTECTED` 并记拒绝审计。
  - `remove_session`（`sessions.rs:2453`）：端点默认会话或实例主会话返回 `PRIMARY_SESSION_PROTECTED`。
  - `revoke_endpoint`（`:882`）/ `unpair_endpoint`（`:940`）：仅 owner/local 可操作；吊销/解绑保留默认上下文；收发消息、创建子实例、新建会话均 fail-closed。
  - `authorize_endpoint`（`:822`）/ 重新 `pair_endpoint`：恢复授权且不重建默认上下文。
- 测试：
  - `session02_primary_instance_and_default_session_delete_requests_are_rejected`（`:182`）覆盖 local/远端/其他角色对默认实例/会话的停止、移除、删除请求全部被拒并留审计；移除子实例后默认历史完整。
  - `session02_revocation_and_unpairing_block_traffic_and_reauth_restores_default`（`:271`）覆盖吊销后双向拒绝、子实例拒绝、新建拒绝、默认保护仍优先、重新授权/重新配对恢复历史。

### SESSION-03 子实例与隔离

- 实现：
  - `create_child_instance`（`sessions.rs:1205`）：仅 owner/local 且端点已授权；父级固定为默认实例；生成唯一子实例 ID 与独立主会话。
  - `list_instances`（`:1315`）/ `list_sessions`（`:1344`）/ `list_tasks`（`:1362`）：按端点/会话查询，默认实例排在首位。
  - `stop_instance` / `remove_instance`：子实例停止仅改状态；移除会将其会话标记为已移除并把运行中运行标记为中断；默认与兄弟实例不变。
  - 消息与任务路由按实例/会话 ID 隔离，未知/已停止/已移除目标返回明确错误。
- 测试：`session03_child_instances_are_isolated_and_removal_targets_only_one`（`:372`）覆盖双子实例隔离消息/任务、停止与移除局部性、移除后新子实例可加入、远端非 owner 拒绝。

### SESSION-04 新建/附着/恢复与不重复执行

- 实现：
  - `new_session`（`sessions.rs:1863`）：校验参与者与端点授权、目标实例归属及 Active 状态；分配新会话 ID 并通过 `SessionExecutor::start_run` 派发一次运行（失败返回 `EXECUTOR_FAILED` 且不落状态）；不修改端点默认会话。
  - `attach_session`（`:2011`）：要求会话属于端点、实例 Active、会话 Active 且当前运行为 `Running`；复用现有运行/上下文，不调用执行器、不增加执行计数；重复附着幂等。
  - `resume_session`（`:2147`）：运行中会话按附着处理（可追加提示，不派发）；非运行历史会话保留历史、递增执行计数、生成新运行 ID 并调用执行器一次；默认会话恢复后身份/ID 不变。
  - `complete_session_run`（`:2331`）：正常结束运行，幂等。
- 测试：
  - `session04_new_attach_resume_semantics_and_no_duplicate_execution`（`:624`）用计数执行器断言新会话仅 1 次执行、两次附着后计数仍为 1、完成后恢复 +1 次且历史保留、运行中恢复不再派发、默认会话身份/历史不被替换。
  - `session04_parallel_sessions_isolated_under_interleaved_and_concurrent_use`（`:768`）覆盖两个派生会话交替消息/任务隔离，以及双线程各 20 条并发发送后历史长度、来源与归属正确。

### SESSION-05 崩溃恢复、未知动作显式消解与快照完整性

- 实现：
  - `create_task`（`sessions.rs:2561`）、`execute_action`（`:2859`）、`begin_action`（`:2977`）、`complete_action`（`:3066`）：动作支持 `Pending -> Running -> Completed`；重复执行 `Completed` 动作幂等且执行计数不增；`Running`/`Unknown` 动作不可直接重跑。
  - `continue_pending_actions`（`:3166`）：仅执行 `Pending` 动作一次，已完成/未知动作保持不变。
  - `resolve_unknown_action`（`:3230`）：仅 `Unknown` 动作可消解；`ConfirmedCompleted` 不增加执行计数；`Retry { idempotency_key }` 必须与动作记录键完全匹配，否则返回 `IDEMPOTENCY_KEY_MISMATCH` 且无状态变更。
  - `recover_after_crash`（`:3362`）：仅 `local`/`system` 可调用；校验状态不变量后把 `Running` 运行改为 `Interrupted`、`Running` 动作改为 `Unknown`、`Pending` 保持可重试、`Completed` 计数不变；输出 `RecoveryReport` 并写审计。重复恢复幂等。
  - `snapshot_envelope`（`:3472`）/ `save_snapshot`（`:3488`）/ `load_snapshot`（`:3548`）/ `restore_from_envelope`（`:3567`）：`SessionSnapshotEnvelope { schema_version, checksum_sha256, state }`；`checksum_sha256` 为 `sha256_hex(serde_json::to_vec(&state))`；保存采用临时文件 + `sync_all` + 原子替换；加载校验 schema、校验和（常量时间比较）与 `validate_state`（`:3681`）不变量（端点键一致、每端点恰好 1 个默认实例与 1 个默认会话、默认 ID/标志/Active 状态正确、子实例父级为默认实例、会话/任务/实例双向引用一致、移除实例的会话均为移除态、任务动作 ID 唯一且幂等键非空）。
- 测试：
  - `session05_crash_recovery_preserves_defaults_history_and_actions`（`:909`）覆盖：运行中快照落盘 → 新内存对象加载 → 恢复报告（中断运行、2 个未知动作、1 个可重试、1 个已完成）→ 重复恢复幂等 → 默认实例/会话唯一且历史保留 → 恢复后消息仍进入原默认会话 → 已完成动作重放不增计数 → `continue_pending_actions` 仅执行待处理 → 错误幂等键拒绝且无副作用 → 匹配键重试 +1 → `ConfirmedCompleted` 不增计数 → 恢复后历史会话可恢复并派发新运行一次。
  - `session05_corrupt_and_invariant_violating_snapshots_fail_closed`（`:1196`）覆盖：重复加载独立且默认唯一；截断 JSON / 校验和篡改返回 `SNAPSHOT_CORRUPT`；有效校验和下的重复默认实例、缺失默认会话、重复默认会话标记均返回 `SNAPSHOT_INVARIANT_VIOLATION`（不会静默重建默认上下文）；直接 `restore_from_envelope` 正常。
  - `hub_service_exposes_shared_session_registry_with_audit_logger`（`:1320`）覆盖 `AgentHubService::hub_sessions()` 共享句柄与 `AuditLogger` 落盘。

## 4. 残余风险与后续接线点

1. **调用方驱动持久化**：`save_snapshot` 需由上层在状态变更后或关闭前调用；当前没有后台定时快照、WAL 或双写，进程被强制终止时可能丢失最后一次快照之后的变更。
2. **未接入真实运行与 UI**：`SessionExecutor` 目前仅作为核心层回调；真实 Agent 运行生命周期、GUI/CLI/FFI 命令、tunnel RPC 路由尚未接入本模块，需在后续切片中接线并补充端到端测试。
3. **执行器失败语义**：`new_session`/`resume_session` 在 `start_run` 返回错误时保持状态不变（不创建/不递增执行计数）；若真实执行器在返回成功后崩溃，依赖快照恢复把运行标记为 `Interrupted`、动作标记为 `Unknown`。
4. **审计日志与内存审计分离**：`AuditLogger` 写入失败不阻塞内存审计条目；`AuditLogger::record` 的落盘语义由既有审计模块负责。
5. **授权模型**：参与者授权允许任何未吊销且已配对的端点向其他已授权端点发送/创建会话；owner 专属操作（配对、吊销、解绑、子实例创建/停止/移除、删除非默认会话）仅限 `local` 或该端点自身。如后续需要更细粒度权限，需扩展授权层。

## 5. 验证记录（本地离线）

验证环境：Rust 1.100.1，`cargo --offline`，仅编译/测试 `aether-core`，临时目录位于系统临时目录并在测试结束时清理。

| 命令 | 退出码 | 结果 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | 0 | 通过 |
| `cargo check --offline -p aether-core --tests` | 0 | 通过 |
| `cargo clippy --offline -p aether-core --tests -- -D warnings` | 0 | 通过 |
| `cargo test --offline -p aether-core --test session01_05_hub_instances` | 0 | 9 passed, 0 failed |
| `cargo test --offline -p aether-core --test session01_05_hub_instances -- --test-threads=1` | 0 | 9 passed, 0 failed |
| `cargo test --offline -p aether-core --lib agent_hub` | 0 | 24 passed, 0 failed |
| `python -I -B scripts/verify.py --static-only` | 0 | 0 violations |
| `python -I -B scripts/verify_sdk_contracts.py --check` | 0 | 通过（版本/ALPN/控制变体/tunnel 标签/C ABI/FFI 未变） |
| `python -I -B scripts/verify_sdk_compat.py --check` | 0 | 通过（0.8.4 → 0.8.5 无破坏性变更） |
| `python -I -B scripts/verify_downstream_contracts.py --check` | 0 | 通过（1 个下游契约） |

红检查（临时变异后恢复，均返回退出码 101）：

1. 关闭 `stop_instance` 默认实例保护分支 → `session02_primary_instance_and_default_session_delete_requests_are_rejected` 在测试 `:192` 失败（期望错误却返回 `Ok(HubInstance { state: Stopped })`）。
2. 在 `attach_session` 中额外调用一次执行器 → `session04_new_attach_resume_semantics_and_no_duplicate_execution` 在测试 `:666` 失败（执行计数 3 ≠ 1）。
3. 关闭恢复时 `Running -> Unknown` 动作转换 → `session05_crash_recovery_preserves_defaults_history_and_actions` 在测试 `:1023` 失败（未知动作数 0 ≠ 2）。
