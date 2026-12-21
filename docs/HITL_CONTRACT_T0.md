# HITL T+0 契约冻结摘要（规划稿 — 待 T+1 实现）

> **状态声明**：本文档为 **HITL（Human-in-the-Loop）跨设备 Agent 审批 T+0 契约冻结要点**。截至基线 `main@1b5734e`（`0.8.4`），以下审批状态机、v2 回调、审计分片轮转、默认关闭 `auto_approve` 及 `TunnelStreamKind` 预留标签均属于 **T+1 待实现规划**，**不得在对外文档或验收中声称当前源码已实现**。

---

## 1. 当前源码核实基线（`0.8.4` / `1b5734e`）

| 组件 | 源码位置 | 当前真实状态 |
| --- | --- | --- |
| Mobile A2A 回调 | `crates/aether-mobile-ffi/src/agent_hub_ffi.rs` | 仅定义 `MobileAgentHostCallback::on_agent_rpc(&self, agent_id: String, jsonrpc_body: String) -> String`；**无 `on_agent_rpc_v2`** |
| `auto_approve` 默认值 | `crates/aether-mobile-ffi/src/agent_hub_ffi.rs:594` | 当前硬编码 `auto_approve: true`（**T+1 计划改为 `false`**） |
| `audit_logger` 注入 | `crates/aether-mobile-ffi/src/agent_hub_ffi.rs:651` | 当前向 `AgentHubService::new(...)` 传入 `None`（**T+1 计划接入持久化审计与 T2/T3 fail-closed**） |
| Rust 审批模块 | `crates/aether-core/src/agent_hub/` | 当前仅有 `a2a.rs`、`adapters.rs`、`artifacts.rs`、`gateway.rs`、`mod.rs`；**无 `approval.rs`** |
| 现有 JSON-RPC 错误码 | `crates/aether-core/src/agent_hub/mod.rs` | 已使用 `-32001`（Hub 禁用）、`-32002`（Agent/Task 不存在）、`-32003`（未对远端暴露）、`-32004`（超出最大 hop）、`-32010`（当前提示 `upstream A2A proxy failed`） |
| `TunnelStreamKind` 最大标签 | `crates/aether-protocol/src/tunnel.rs` | 当前已定义 `0x01`–`0x1F`：`0x1B`–`0x1D` 已实现 HITL 审批流（`ApprovalRequest` / `ApprovalDecision` / `ApprovalStatus`），`0x1E OperationSubmit` / `0x1F OperationQuery` 为 NET-03/05 新增；`AgentArtifactFetch = 0x1A` |

---

## 2. 风险分级与 A2A `input-required` / `ownerPeerId` 语义

| 分级 | 典型动作 | 默认策略（T+1 目标） | 物理确认要求 |
| --- | --- | --- | --- |
| **T0** | 只读查询、目录/状态枚举、无副作用摘要 | 可按策略放行（`unverified-peer` 仅允许 T0 安全子集） | 否 |
| **T1** | 低风险可逆变更 / 普通调用 | 需审批（TTL = `120s`） | 逻辑确认 |
| **T2** | 高影响写入 / 命令执行 / 文件变更 / 端口转发 | 需审批（TTL = `120s`），审计 fail-closed | **必须物理确认** |
| **T3** | 不可逆或高危操作（远端电源、提权、敏感控制等） | 需审批（TTL = `60s`），审计 fail-closed | **必须物理确认** |

- **A2A 任务状态**：需人工审批时任务进入 **`input-required`**（已在 `packages/contracts/src/agent-hub.ts` 的 `A2aTaskStateSchema` 中存在同名枚举值），不得在未获授权前继续执行副作用。
- **`ownerPeerId` 归属**：审批请求与裁决绑定发起/归属设备身份 **`ownerPeerId`**（Ed25519 `EndpointId`），仅授权所有者设备可提交对应裁决；跨对端伪造或绕过审批一律返回 `-32011 ApprovalBypassRejected`。
- **上游交付前的 Spatial 策略**：在 T+1 审批链路上游交付前，Spatial 端对 **`unverified-peer`** 仅放行 **T0 子集**，其余分级（T1–T3 及未分类请求）一律 **`HARD_DENY`**。

---

## 3. TTL、队列与单次授权规则（冻结）

- **审批等待 TTL**：
  - `T1` / `T2`：`120s`
  - `T3`：`60s`
- **授权令牌有效期**：`grant_ttl_ms = 15000`（`15s`）
- **队列容量与幂等性**：
  - `MAX_PENDING_APPROVALS = 8` / 设备
  - 同一任务最多保留 **1 条** `pending` 审批记录
  - 调度顺序：**FIFO**
- **确认与授权粒度**：
  - `T2` / `T3` 必须经过本机**物理确认**（防止纯远端自动化或重放点击）
  - 授权模式为 **`approve_once`**（单次消费，不自动扩展为永久白名单）

---

## 4. Canonical JSON-RPC 错误码（首席裁决）

| 错误码 | 规范名称 | 语义说明 | 与现有源码关系 |
| ---: | --- | --- | --- |
| `-32005` | `ApprovalRequired` | 需要人工审批，任务应进入 `input-required` | T+1 新增 |
| `-32006` | `ApprovalDenied` | 所有者明确拒绝该审批请求 | T+1 新增 |
| `-32007` | `ApprovalExpired` | 超过 T1/T2（120s）或 T3（60s）TTL，或 `grant_ttl_ms`（15s）失效 | T+1 新增 |
| `-32008` | `AuditSinkUnavailable` | 审计存储不可用；T2/T3 按 fail-closed 阻断执行 | T+1 新增 |
| `-32009` | `RequestCanceledOrTimedOut` | 请求被取消或等待响应超时 | T+1 新增 |
| `-32010` | `UpstreamOrCallbackError` | 上游 Agent 或宿主回调异常 | 现有 `agent_hub/mod.rs:579` 已占 `-32010`（HTTP 代理失败），T+1 统一语义与文案 |
| `-32011` | `ApprovalBypassRejected` | 检测到绕过审批、重放、`ownerPeerId` 不匹配或伪造 `approve_once` 授权 | T+1 新增 |

> 现有 `-32001`（Hub 禁用）、`-32002`（Agent/Task 未找到）、`-32003`（未暴露给远端）、`-32004`（hop 超限）保持不变，避免冲突。

---

## 5. 审计持久化与 Fail-Closed 约束（冻结）

- **轮转与保留上限**：单分片 **`4 MiB`** 轮转；保留策略为 **`30 天`** 或最多 **`8 分片（总计 ≤ 32 MiB）`**。
- **完整性清单**：维护 `manifest` 记录分片索引与校验摘要。
- **参数摘要**：审计记录必须包含 **`canonical_args_sha256`**（对规范化参数计算的 SHA-256），避免原始敏感参数明文扩散同时保证可核验防篡改。
- **Fail-Closed**：对于 **T2 / T3** 分级操作，若审计写入不可用（磁盘满、权限失败、manifest 损坏等），必须拒绝执行并返回 **`-32008 AuditSinkUnavailable`**，严禁静默放行。

---

## 6. 回调线程模型（冻结）

- Rust/UniFFI 入站回调由后台线程通过 **`spawn_blocking`** 分发，**不在主线程（UI 线程）执行**。
- 宿主端（Kotlin / Spatial）需按后台线程上下文处理状态更新与 UI 投递。
- 具体线程命名约定在 **T+1 实现后** 回填实测值。

---

## 7. `TunnelStreamKind` 暂定保留位（T+1 待实现）

经协调者核对 `main` 与 `ad-01-stream` 分支当前均无占用，以下标签作为 **HITL T+0 暂定保留**（尚未写入 `crates/aether-protocol/src/tunnel.rs`，仅在 `contracts/sdk-contract-snapshot.json` 的 `planned_reservations` 中登记并做防碰撞检查）：

| Tag | 暂定名称 | 方向与用途（规划） | 实现状态 |
| --- | --- | --- | --- |
| `0x1B` | `ApprovalRequest` | 下发/上报待审批请求（含 `canonical_args_sha256`、`ownerPeerId`、TTL） | T+1 待实现 |
| `0x1C` | `ApprovalDecision` | 提交人工审批裁决（`approve_once` / `deny` 及物理确认凭证） | T+1 待实现 |
| `0x1D` | `ApprovalStatus/Event` | 推送审批状态迁移与过期/取消事件（最终枚举名于 T+1 定稿） | T+1 待实现 |

---

## 8. 未就绪项与验收限制

- **PICO 真机尚未就绪**：当前仅具备协议/文档/静态契约与桌面/宿主侧规划基线；**模拟器结果不能替代 PICO 真机验收**（含物理确认交互、眼手防误触与真实 UniFFI 后台回调线程行为）。
- **T+1 实现清单（均未开始）**：`on_agent_rpc_v2`、`auto_approve = false`、`agent_hub_ffi.rs` 接入 `audit_logger`、Rust `approval.rs`、`TunnelStreamKind` `0x1B..=0x1D` 实现、下游 `spatial-workbench` 与 AAP 联调验收。
