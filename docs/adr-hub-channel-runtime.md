# ADR — Agent Hub 跨电脑通道运行时收口（M4）

Date: 2027-01-02
Status: Accepted (channel only; no orchestration)
Scope: `crates/aether-core/src/agent_hub/`, `crates/aether-core/tests/`, `docs/`

## 1. 边界（已定）

AetherDesk 的 Agent 能力只做**跨电脑标准化 Agent 通道**：设备身份与配对、E2EE 隧道、
Agent 目录与发现、跨设备消息送达与回执、审批票据绑定原请求（HITL）、幂等键。
**不做**编排、会话生命周期、任务看板、模型选择、并发上限、排队、派工策略（属 Orca 编排层）。

- 协议：A2A JSON-RPC 2.0 + SSE；本地 gateway 仅绑定 `127.0.0.1:<port>`，bearer token 写入
  `<config_dir>/agent-hub.json`（Unix `0600`），拒绝任何浏览器 `Origin` 请求。
- 跨设备只走现有 E2EE QUIC 隧道（`TunnelStreamKind::AgentCatalog/AgentRpc/AgentRpcStream/
  AgentArtifactFetch/Approval*`），不改中继协议、不改协议线标签。
- 调试只在本机 loopback/本地测试，不做跨设备、不付费、不发布。

## 2. 现状盘点（M4 前）

已接运行时：
- `aether-host`：独立模式与 `daemon` 模式都构造 `AgentHubService`，按配置启动本地 gateway，
  并把 `Arc<AgentHubService>` 注入 `TunnelHostContext`（目录发现、RPC、流、Artifact、审批）。
- `desktop-tauri`、`aether-desk-runtime`、`aether-mobile-ffi`、`aether-viewer`（`agent-cli`/MCP hub）
  均经 `AgentHubService`、本地 gateway 或隧道入口使用通道能力。
- `gateway.rs` 已实现 HTTP/1.1 + JSON-RPC + SSE、bearer 鉴权、健康探针与 well-known agent card。

仍是离线库：
- `sessions.rs`（KR1.9 SESSION-01..05）与 `tasks.rs`（KR1.10 TASK-01..05）：仅离线参考实现，
  运行时（host/viewer/GUI/CLI/FFI/隧道）无调用。`tasks.rs` 模块自述未接运行时。

M4 收口前仍存在的缺口：
- `AgentHubService::hub_sessions()` 把冻结的 `HubSessionRegistry` 暴露在运行时入口上。
- 本地 gateway 只允许 `http://127.0.0.1*` / `http://localhost*` 的 `Origin`，未完全拒绝浏览器来源。
- `dispatch.rs` 对远程目标固定返回 `Offline`（“offline dispatch path”），未真正经 E2EE 隧道送达；
  定向单聊/授权范围广播/逐收件回执没有 gateway 运行时入口。

## 3. 决定与改动

### 3.1 冻结 SESSION/TASK 编排语义
- `sessions.rs` 与 `tasks.rs` 模块头显式标记 **FROZEN / NON-MAINLINE**，仅作离线参考库供既有测试
  使用，后续可整体删除。
- 从 `AgentHubService` 删除 `hub_sessions` 字段、初始化与 getter；运行时入口不再暴露
  `HubSessionRegistry`。对应“暴露共享 session registry”的测试随契约移除。
- 运行时路径不调用 `sessions::*` / `tasks::*`；`agent_hub/mod.rs` 仅保留 `pub mod` 以维持既有
  离线测试编译。

### 3.2 通道最小闭环接到 `aether-host` 运行时
运行时入口（已存在，M4 补齐缺口）：
- `apps/aether-host/src/main.rs`：独立模式与 daemon 模式均 `AgentHubService::new(...)`，
  `start_local_gateway(...)` 启动 `127.0.0.1` gateway，`TunnelHostContext::with_agent_hub(...)`
  经现有 QUIC 隧道托管目录/RPC/审批。
- `gateway.rs`：
  - 任何带 `Origin` 头的请求一律 `403`（覆盖 GET/POST/SSE 路由，含 `localhost`/`127.0.0.1`）；
    bearer token 使用常量时间比较。
  - 新增 `POST /hub/v1/dispatch`：解析 `DispatchRequest`（非法 JSON 返回 `400`），强制
    `caller_peer = "local"`（loopback bearer gateway 是本地所有者信任边界，不接受自报对端身份），
    调用 `dispatch_targets` 返回 `DispatchReceipt` JSON。
  - 新增本机所有者审批入口：`GET /hub/v1/approvals/pending` 列出待审批 challenge，
    `POST /hub/v1/approvals/decision` 提交 `ApprovalDecisionPayload` 并返回
    `ApprovalStatusEvent`；仅 loopback bearer 网关可调用，远端 peer 仍不能签发/领取票据。
- `dispatch.rs`：
  - 远程目标不再固定 `Offline`。目标 `peer_id` 必须能在 `saved_hosts`（已配对设备）中解析且
    `agent_discovery_enabled == true`；未配对返回 `Offline`，禁用 discovery 返回 `Denied`。
  - 经 `call_remote_agent_rpc_v2_with_request_id` 走现有 E2EE QUIC 隧道，复用
    `build_dispatch_agent_request` 的确定性 `request_id`/`trace_id`/逐目标 taskId 与按
    `instance_id` 绑定的 HITL 票据。连接失败映射 `Offline`，远端返回按统一映射产出
    `Delivered/Offline/Denied/Unsupported/Failed` 回执。
  - 远端 Host 仍独立执行 PeerAcl、HUB-05 权限分层、HUB-02 选择/暴露、能力矩阵与 HITL 审批；
    本层只负责经隧道送达并把响应映射为逐收件回执。幂等缓存/冲突检测/广播不变（同一
    `Mutex<DispatchState>`）。
  - HITL 闭环：远端 `-32005 ApprovalRequired`（以及同一 pending challenge 的 `-32011`）在回执上
    标记 `approval_required=true` 并回传 `challenge_id`，不视为终态 `Duplicate`。该幂等键的缓存
    保留已终结收件结果、允许重放同一请求：本机所有者经 Host 网关审批后，重试同一
    `DispatchRequest`（同 `request_id`/同内容）由 Host 消费其持有的绑定票据并只执行待审批收件；
    已终结收件不重复执行。为本地票据重试，`base_fingerprint` 忽略票据字段，仅当缓存仍处于
    `approval_required` 时允许带新票据重试，body/target 变化仍返回 `Conflict`。
- 未修改协议线标签、中继协议、M2 的 CLI/SDK 契约文件、M0 文档。

## 4. 本机验证

工作目录：本 M4 独立工作树；`cargo test --offline -p aether-core` 相关目标：

| 命令 | 结果 |
| --- | --- |
| `cargo test --offline -p aether-core --test m4_hub_channel_runtime` | 2 passed, 0 failed |
| `cargo test --offline -p aether-core --test hub01_05_harness_onboarding -- --test-threads=1` | 12 passed, 0 failed |
| `cargo test --offline -p aether-core --lib agent_hub` | 30 passed, 0 failed |
| `cargo test --offline -p aether-core --test session01_05_hub_instances -- --test-threads=1` | 15 passed, 0 failed |
| `cargo test --offline -p aether-core --test task01_05_hub_tasks -- --test-threads=1` | 20 passed, 0 failed |
| `cargo test --offline -p aether-core --test hitl02_approval_isolation -- --test-threads=1` | 4 passed, 0 failed |

`m4_hub_channel_runtime` 覆盖：
1. gateway 鉴权与 Origin：无/错 bearer → `401`；任意 `Origin`（含 `localhost` 与 `127.0.0.1`）
   → `403`；`agent-hub.json` Unix 权限 `0600`；无效 dispatch JSON → `400`。
2. 双实例 loopback QUIC 隧道：经本地 gateway `POST /hub/v1/discover` 发现远端暴露 Agent。
3. HITL 闭环仅经 gateway：`POST /hub/v1/dispatch` 首次返回 `Denied + approval_required +
   challenge_id`（未执行、重试仍可重试）；经 Host 本机 gateway `GET /hub/v1/approvals/pending`
   与 `POST /hub/v1/approvals/decision` 审批后，重放同一请求得到 `Delivered` 且远端 CLI 只执行 1 次；
   相同请求再重放为 `Duplicate`、0 次重执行；同幂等键改内容为 `Conflict`、0 次执行。
4. 拒绝越权：远端仅授权 `alpha`，对 `beta` 的定向派发得到 `Denied`，`beta` CLI 执行 0 次。
5. 授权范围广播：首次 `approval_required + Denied + Offline`，审批后同一幂等键重试仅执行待审批
   收件，终态 `Delivered + Denied + Offline`；全终态后重放全 `Duplicate`。

## 5. 剩余切片 / 已知边界

- 仅本机 loopback 双实例验证；真实跨电脑/公网/中继路径未实测（M4 明令不做跨设备）。
- `DispatchState` 回执与 in-flight 状态为进程内内存态，无持久化/重启恢复。
- `message/stream` 派发当前仍按 unary 结果生成回执，未做逐收件 SSE 增量事件。
- `sessions.rs` / `tasks.rs` 仍随 `aether-core` 编译以保持既有离线测试；后续可整体删除。
- 未改动 M2 CLI/SDK 契约文件，因此 CLI/SDK 尚未新增 dispatch 调用封装；通道运行时入口为
  `POST /hub/v1/dispatch` 与 `AgentHubService::dispatch_targets`。
- 未做真实模型/多 Agent 高并发压测与持久审计取证；沿用现有内存态审计与 HITL 限制。
