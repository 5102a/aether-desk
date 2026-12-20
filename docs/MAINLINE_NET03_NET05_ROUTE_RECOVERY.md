# AetherDesk 主线 P1-3：NET-03 直连/中继切换与 NET-05 网络/中继中断恢复及幂等操作

- 基线：`origin/main c96305f511eda423a467516a2505fe6fd3c1c787`
- 分支：`feat/mainline-net03-05-route-failover`
- 范围：`aether-protocol`（wire 契约）、`aether-transport`（路径状态机与连接原语）、`aether-core`（路由恢复驱动、幂等操作账本与 Host/Client 处理）、loopback 集成测试、契约快照与文档。
- 范围口径（固定）：本切片交付的是**协议/核心层库能力**，`RouteRecoveryClient` 尚未接入 `apps/aether-host` / runtime 主循环，现有 runtime `ReconnectGate` 未改；不得表述为 NET-03/NET-05 产品级端到端闭环。后续切片再接线 runtime + 真机（#108）/真实中继（NET-04）。本切片未触碰真实中继、真实 Wi-Fi↔蜂窝切换、VPS、真机与 GUI。

## 1. 现状审计

改动前仓库已有以下相关基础，但缺少 NET-03/NET-05 所需的完整闭环：

| 能力 | 改动前现状 | 缺口 |
| --- | --- | --- |
| 直连升级 | `TunnelClient::try_upgrade_direct` (`crates/aether-core/src/tunnel.rs:3713`) 通过 `DirectUpgrade`(0x0C) 在 baseline 连接上建立 `DirectQuicLink`；`AetherConnection` 已支持直接链路挂载/查询与 baseline 回退 | 没有“direct 优先 → direct 失败切 baseline/中继 → direct 恢复后带冷却回切”的确定性策略与状态机 |
| 连接关闭/摘链 | `AetherConnection` 缺少非阻塞关闭查询和“只摘除直连链路、保留 baseline 会话”的显式原语 | 无法在不拆整条会话的前提下模拟/处理 direct 丢失并走 failback |
| 重连 | `crates/aether-desk-runtime/src/reconnect.rs:40` 有 `ReconnectGate`，但位于 runtime 层且未与隧道路径状态统一 | 无 `Reconnecting`/`Unavailable` 明确阶段、无指数退避上限、无取消/恢复语义 |
| 幂等查询 | 隧道只有 `Exec`/文件/PTY 等流，没有按 operation id 去重、查询与重放的 Host 账本 | 网络中断导致“已执行但回执丢失”时无法安全恢复；重复提交会重复产生副作用 |
| wire 契约 | `TunnelStreamKind` 已知标签止于 `ApprovalStatus = 0x1D` | 缺少操作提交/查询的稳定流标签与请求/响应结构 |

## 2. NET-03：直连优先、平顺切换与回切

### 2.1 状态机

纯逻辑实现位于 `crates/aether-transport/src/route_failover.rs`：

- 路径：`ActivePath::{Direct, Relay}`（`route_failover.rs:18`）
- 阶段：`RoutePhase::{Probing, DirectActive, RelayActive, Reconnecting, Unavailable}`（`:27`）
- 切换原因：`RouteSwitchReason`（`:42`），覆盖初始选择、`DirectFailed`/`DirectLost`/`RelayFailed`/`RelayLost`、`DirectRecovered`/`RelayRecovered`、`ReconnectedDirect`/`ReconnectedRelay`、`NoPathAtStartup`、`ConnectionLost`、`ReconnectExhausted`、`Cancelled`、`Resumed`
- 策略：`RoutePolicy`（`:61`），经 `sanitized()` 将阈值/次数下限钳制为 1、重连 base 下限钳制为 1 ms 且 `max >= base`，防止零阈值或忙等
- 动作：`RouteAction::{Keep, Activate{path, previous, reason}, Reconnect{attempt, delay_ms}, Unavailable{reason}}`（`:151`）
- 状态快照：`RouteStatus`（`:167`），包含当前阶段/路径/最近原因、`switch_count`、`reconnect_attempt`、`next_retry_delay_ms`、健康标记、失败/恢复连续计数与取消标记
- 入口：`RouteStateMachine::{new, status, is_cancelled, observe, path_lost, connection_dropped, cancel, resume}`（`:201` 起），非法转换返回 `RouteTransitionError`（例如对非活动路径调用 `path_lost`、取消后继续 `observe`）

转移规则：

| 当前阶段 | 观察/事件 | 结果 |
| --- | --- | --- |
| `Probing` | `direct_ok` | 激活 `Direct`，原因 `InitialDirect`，`switch_count += 1` |
| `Probing` | 仅 `relay_ok` | 激活 `Relay`，原因 `InitialRelay` |
| `Probing` | 两者皆否 | 进入 `Reconnecting`，原因 `NoPathAtStartup` |
| `DirectActive` | `direct_ok` | 保持 `DirectActive` |
| `DirectActive` | 连续 direct 失败达到阈值且 `relay_ok` | 切到 `Relay`，原因 `DirectFailed`（`path_lost(Direct)` 立即切到 `Relay`，原因 `DirectLost`） |
| `DirectActive` | direct 失败达到阈值且无 relay | 进入 `Reconnecting`，原因 `DirectFailed`/`DirectLost` |
| `RelayActive` | relay 连续失败达到阈值且 `direct_ok` | 切到 `Direct`，原因 `RelayFailed` |
| `RelayActive` | relay 失败达到阈值且无 direct | 进入 `Reconnecting`，原因 `RelayFailed` |
| `RelayActive` | direct 连续健康达到 `direct_recovery_threshold` 且冷却结束 | 回切 `Direct`，原因 `DirectRecovered` |
| `Reconnecting` | 任一路径恢复 | 激活对应路径，原因 `ReconnectedDirect`/`ReconnectedRelay` |
| `Reconnecting` | 再次失败且未超 `max_reconnect_attempts` | 递增 attempt，指数退避 `min(base * 2^(attempt-1), max)`（clamp 到 `max`） |
| `Reconnecting` | attempt 超过 `max_reconnect_attempts` | 进入 `Unavailable`，原因 `ReconnectExhausted`，显式失败，不伪造成功 |
| `Unavailable` | 路径观察恢复 | 激活对应路径，原因 `DirectRecovered`/`RelayRecovered` |
| `Unavailable` | `resume()` | 重置为 `Probing`，原因 `Resumed` |
| 任意非取消态 | `connection_dropped()` | `Probing`/`DirectActive`/`RelayActive` 进入 `Reconnecting`（attempt=1，原因 `ConnectionLost`）；已在 `Reconnecting`/`Unavailable` 时拒绝重复事件 |
| 任意非取消态 | `cancel()` | 进入 `Unavailable`，原因 `Cancelled`，清空活动路径与重连计数；`observe` 之后被拒绝 |

### 2.2 传输原语

`crates/aether-transport/src/iroh_backend.rs`：

- `AetherConnection::is_closed()`（`:1163`）：非阻塞判断 baseline 连接是否已有 close reason
- `AetherConnection::detach_direct_link(reason)`（`:1170`）：只关闭并摘除直连 `DirectQuicLink`（关闭 direct QUIC 连接/endpoint），保留 baseline 会话，返回是否确实摘除了一条直连链路

### 2.3 异步驱动与入口 API

`crates/aether-core/src/route_recovery.rs`：

- `RouteRecoveryClient::connect(endpoint, target, policy)`（`:97`）/`connect_with_direct(..., allow_direct)`（`:107`）：带 `connect_timeout` 拨号，按策略尝试 `try_upgrade_direct`，并以真实观察结果（`has_direct_link()` / `!is_closed()`）初始化状态机
- 身份与会话连续性：
  - `route_status()`（`:135`）：当前状态快照
  - `remote_id()`（`:144`）：对端 Host 的 `EndpointId`，在路径切换与重连后保持不变
  - `session_generation()`（`:154`）：同一连接上的 direct/relay 切换不递增；真正重建隧道连接时递增
  - `replace_endpoint(new_endpoint)`（调用 `Disconnect` 并关闭旧 endpoint）：模拟网络切换，保持本地持久 `SecretKey` 所对应的 `EndpointId`
- 路径切换：
  - `refresh_route()`（`:265`）：`ping` 探活真实会话；探活失败关闭会话并转 `Reconnecting`；direct 摘除后以真实观察切 `Relay`；direct 连续恢复达到阈值时回切 `Direct`
  - `promote_direct()`（`:301`）：重新尝试 `DirectUpgrade`，失败/超时如实保持 `RelayActive`
  - `detach_direct_link(reason)`（`:205`）：故障注入/摘链入口
  - `spawn_supervisor()`（`:443`）：后台周期探活，`RelayActive` 时尝试提升直连，`Reconnecting`/`Unavailable` 且无会话时按退避重连；`RouteSupervisor::stop()` 取消并等待（最多 2 s 后 abort），`Drop` 也会 abort，避免后台任务泄漏
- 恢复与取消：
  - `disconnect()`（`:213`）关闭当前会话并进入 `Reconnecting`
  - `reconnect()`（`:335`）：按状态机 `next_retry_delay_ms` 逐次退避拨号，退避等待与拨号阶段通过 `select` 响应取消；超过尝试上限返回 `network unavailable` 错误并将状态留在 `Unavailable`
  - `recover_once()`（`:414`）：供后台监督器在 `Unavailable` 后以受控频率探测路径是否恢复
  - `cancel()`（`:224`）/`resume()`（`:235`）：取消进入明确的 `Unavailable(cancelled=true)`，并在有界等待边界内生效（重连退避/拨号通过 `select` 取消；操作 RPC 通过 `select` 取消并受 `query <= probe_timeout`、`submit <= operation_timeout` 超时上界约束，见 §3.4）；`resume` 回到 `Probing`
  - `shutdown()`（`:244`）：关闭会话与本地 endpoint，幂等

## 3. NET-05：网络/中继中断恢复与幂等操作

### 3.1 Wire 契约（`crates/aether-protocol/src/tunnel.rs`）

- `TunnelStreamKind` 新增稳定标签：`OperationSubmit = 0x1E`（`:84`）、`OperationQuery = 0x1F`（`:86`），`TryFrom<u8>` 与协议单测覆盖 `0x01..=0x1F`；`crates/aether-protocol/tests/compat_vectors.rs` 的 `tunnel_stream_kind_tags_remain_frozen` 同步冻结这两个标签。
- `MAX_OPERATION_ID_LEN = 128` 与 `is_valid_operation_id`（`:513`、`:517`）：仅允许非空、≤128 字节、`[A-Za-z0-9-_.:]`，在进入账本/流之前拒绝空白或控制字符。
- 消息类型：
  - `OperationAction::{Exec{command,args,cwd}, AppendFile{path,contents}}`（`:527`）
  - `OperationSubmitRequest{operation_id, action}`（`:540`）
  - `OperationQueryRequest{operation_id}`（`:547`）
  - `OperationStatus::{Running, Succeeded, Failed}`（`:553`）
  - `OperationRecord{operation_id, status, exit_code, stdout, stderr, error, execution_count}`（`:561`）
  - `OperationResponse{ok, found, replayed, record, error}`（`:575`）
- 契约快照 `contracts/sdk-contract-snapshot.json` 已通过 `scripts/verify_sdk_contracts.py --write` 同步新增 `OperationSubmit`/`OperationQuery`；`verify_sdk_compat.py --check` 确认相对 0.8.4 基线无破坏性移除/重定义。

### 3.2 Host 幂等账本（`crates/aether-core/src/operation_ledger.rs`）

- 按 `(peer_id.to_ascii_lowercase(), operation_id)` 分区，避免不同对端互相覆盖或复用 key。
- `OperationLedger::{new, with_capacity, claim, complete, query, submit_attempts, wait_terminal}`（`:60` 起），默认容量 1024（`:15`）。
- `claim`（`:96`）：
  - 首次 claim 插入 `Running` 记录且 `execution_count = 1`，返回 `ClaimOutcome::Execute`；
  - 重复 claim 仅递增 `submit_attempts` 并返回 `ClaimOutcome::Existing{record}`，绝不授权再次执行；
  - 容量满时只淘汰已完成条目（`evict_completed`）；全部为未完成条目时返回 `ClaimOutcome::Full`，明确拒绝而非覆盖在制操作。
- `complete`（`:134`）发布终态并通过 `watch` 通知 `wait_terminal`（`:169`）等待者；`wait_terminal` 带超时，超时返回当前快照。

### 3.3 Host 处理与安全边界（`crates/aether-core/src/tunnel.rs`）

- `TunnelHostContext` 增加共享账本字段与只读访问方法 `operation_ledger()`（`:133`）。
- `dispatch_host_stream` 分发 `TunnelStreamKind::OperationSubmit`（`:329`）/`OperationQuery`（`:332`）。
- `handle_host_operation_submit`（`:1961`）/`submit_host_operation`（`:1978`）：
  - 校验 operation id 合法性；
  - 权限门禁：`Exec` 要求 `caps.allow_remote_terminal`；`AppendFile` 要求 `caps.allow_file_transfer && perms.file_transfer`，拒绝时写结构化审计并返回 `ok=false`，不创建账本、不执行；负向测试见 §4.1（`net05_operation_submit_exec_denied_without_remote_terminal_permission`、`net05_operation_submit_append_file_denied_by_capability_or_peer_permission`），验证 `PermissionDenied`、审计 `DENY`、账本无条目且无文件/命令副作用；
  - `claim` 为 `Execute` 时写审计/日志并 `tokio::spawn` 后台执行 `execute_operation_action`（`:1822`），完成后 `ledger.complete`；
  - 无论新提交还是重放，都 `wait_terminal`（120 s 上限，`OPERATION_WAIT_TIMEOUT` `:1741`）等待终态后返回 `OperationResponse`：新执行 `replayed=false`，重复提交 `replayed=true`，`record.execution_count` 恒为 1；
  - `Exec` 通过 `run_operation_exec`（`:1868`）执行：stdin 置空、stdout/stderr 各自由 `read_pipe_capped_into` 读取并**各上限 1 MiB**（`MAX_OPERATION_OUTPUT_BYTES`，`:1739`）、单命令超时 60 s（`OPERATION_EXEC_TIMEOUT`，`:1743`）；超时/等待失败会 kill 并回收子进程、abort 读取任务；子进程退出后对两个 reader 任务执行有界 join（`OPERATION_READER_JOIN_TIMEOUT`，`:1748`，2 s），超时则 abort 任务并继续完成操作记录，保留超时前已读输出，避免孙进程持有管道句柄导致操作永久 `Running`；
  - `AppendFile` 使用 `OpenOptions::create(true).append(true)` 追加并 flush；路径沿用既有 `expand_tilde`（`tunnel.rs:5126`）。
- `handle_host_operation_query`（`:2063`）：按 peer + operation_id 返回当前记录或 `found=false`，不触发执行；peer 隔离由 `net05_operation_ledger_is_scoped_per_peer_for_query_and_replay` 覆盖。
- 新增的 `#[allow]`/`#[ignore]`：无。

### 3.4 Client API 与 query-before-retry 恢复协议

`TunnelClient`（`crates/aether-core/src/tunnel.rs`）：

- `query_operation(operation_id)`（`:4228`）：打开 `OperationQuery` 流，发送 `OperationQueryRequest`，读取一个 framed `OperationResponse`；
- `submit_operation(request)`（`:4250`）：打开 `OperationSubmit` 流，发送 `OperationSubmitRequest`，读取一个 framed `OperationResponse`。

`RouteRecoveryClient::run_operation(operation_id, action)`（`route_recovery.rs:496`）恢复协议：

1. 本地校验 operation id；若本地已有终态缓存则直接返回（零网络提交）；
2. 每个恢复轮次先确保连接：当前会话存活则复用，否则以同一本地 endpoint 身份（必要时先 `replace_endpoint` 后的新 endpoint）执行带退避的 `reconnect()`；
3. **先 `query_operation`**（`query_operation_bounded`，`route_recovery.rs:631`）：RPC 由 `tokio::select!` 与取消信号竞速，并受 `probe_timeout_ms` 超时约束（默认 1.5 s）：
   - `found=true`：记录已存在（可能仍 `Running`），等待其终态（`wait_for_terminal`，`route_recovery.rs:675`）：轮询间隔为有界退避 **20 → 50 → 100 → 250 ms（上限 250 ms）**，每次查询 RPC 取 `min(剩余 operation_timeout, probe_timeout)` 并同样响应取消；整体受 `operation_timeout_ms` 约束；不重新提交；
   - `found=false` 或查询失败（连接错误而重连后）：仅在明确 `found=false` 时提交一次 `submit_operation`（`submit_operation_bounded`，`route_recovery.rs:653`，受 `operation_timeout_ms` 超时约束并响应取消）；
   - 提交响应成功拿到记录后同样等待终态；
4. 任何查询/提交/等待终态期间的连接错误或 RPC 超时：关闭当前会话并转入重试轮次（最多 `max_operation_recovery_rounds`），下一轮仍先查询再决定是否提交；
5. 权限类 Host 拒绝（错误文本含“权限”）映射为 `CoreError::PermissionDenied`，其余拒绝为 `CoreError::Tunnel`。取消（`cancel()`）不再表述为“立即中止”：取消在有界等待边界内生效并返回明确错误——重连退避/拨号由 `select` 唤醒；操作 RPC 由 `select` 取消（可即时唤醒），即使未取消，单次 query RPC 最坏等待 `probe_timeout_ms`（默认 1.5 s），单次 submit RPC 最坏等待 `operation_timeout_ms`（默认 30 s），等待终态循环每次 sleep 与 query 均受剩余 `operation_timeout_ms` 与 `probe_timeout_ms` 约束。

由此保证“已提交但回执丢失”的恢复路径只做查询重放，不盲目重发；即使重复提交到达 Host，也会由账本重放且 `execution_count` 保持 1。

## 4. 测试与验证

### 4.1 测试清单

纯逻辑与协议单测：

- `crates/aether-protocol/src/tunnel.rs`：`tunnel_stream_kinds_and_payloads_roundtrip`（0x01..=0x1F 往返、operation 消息往返、`is_valid_operation_id`）
- `crates/aether-protocol/tests/compat_vectors.rs`：`tunnel_stream_kind_tags_remain_frozen`（新增 0x1E/0x1F 冻结断言）
- `crates/aether-transport/src/route_failover.rs`（7 个）：
  - `direct_preferred_then_fallback_then_failback_with_thresholds_and_cooldown`
  - `relay_only_startup_bounded_reconnect_exhaustion_and_path_recovery`
  - `backoff_is_exponential_and_clamped_to_max`
  - `path_lost_transitions_and_illegal_transitions_are_rejected`
  - `direct_loss_with_relay_available_and_relay_loss_with_direct_available_switch_immediately`
  - `connection_dropped_resets_active_path_and_cancel_resume_roundtrip`
  - `policy_is_sanitized_against_zero_thresholds_and_busy_retry_delays`
- `crates/aether-core/src/operation_ledger.rs`（4 个）：
  - `claim_executes_once_and_replays_existing_record`
  - `ledger_is_scoped_by_peer_and_handles_capacity_eviction`
  - `wait_terminal_wakes_when_completion_is_published`
  - `wait_terminal_timeout_returns_running_snapshot_and_unknown_returns_none`

loopback 集成测试 `crates/aether-core/tests/net03_05_route_recovery.rs`（仅 `127.0.0.1` 动态端口、临时目录唯一且在结束时删除、每个测试最外层 `tokio::time::timeout`；共 11 个用例）：

| 用例（行号） | 覆盖点 |
| --- | --- |
| `net03_direct_preferred_relay_fallback_and_failback_preserve_session_and_operations`（`:142`） | (a) direct 可用优先选 direct；(b) 禁用/摘除 direct 后真实探活切 relay，ping/幂等操作在 relay 完成且会话代数与 Host 身份不变；(c) direct 恢复需连续健康阈值（第 1 次仍 `RelayActive`，第 2 次 `DirectRecovered`），回切后会话代数不变、旧操作缓存/账本不重复执行 |
| `net03_supervisor_promotes_recovered_direct_path_and_stops_cleanly`（`:686`） | 后台监督器在 relay 模式下探活并提升恢复的 direct 路径；`stop()` 干净停止 |
| `net05_network_switch_rebinds_same_identity_and_recovers_session`（`:309`） | 本地 endpoint 以同一 `SecretKey` 重绑（`EndpointId` 不变）后重连成功，`session_generation` 递增、Host 身份不变、操作可执行且仅执行一次 |
| `net05_no_backup_path_enters_reconnecting_then_unavailable_and_recovers`（`:396`） | Host 关闭且无 direct 备用路径：`Reconnecting` → 有界重连 → `Unavailable(ReconnectExhausted, active_path=None, switch_count 不变)`，不假成功；同一 Host key 在新端口恢复后 `recover_once` 切回 `RelayActive(RelayRecovered)` 并可执行业务操作 |
| `net05_cancel_is_bounded_and_resume_allows_recovery`（`:493`） | 5000 ms 重连退避期间 `cancel()` 立即唤醒并结束重连任务（<1 s），状态为 `Unavailable(Cancelled)`；`resume()` 回 `Probing(Resumed)`，路径恢复后重连成功 |
| `net05_operation_query_prevents_duplicate_side_effects_after_receipt_loss`（`:559`） | 提交在途时中止任务并断开连接（Host 已执行并写文件）：恢复流程重连后先查询拿到原记录，文件行数=1、`execution_count=1`、Host `submit_attempts=1`；直接重复提交返回 `replayed=true` 且不重复追加（行数仍 1，`submit_attempts=2`）；本地缓存后续调用零提交；新 `Exec` 操作捕获 stdout；非法 operation id 本地拒绝且账本无条目 |
| `net05_operation_submit_exec_denied_without_remote_terminal_permission`（`:816`） | `allow_remote_terminal=false` 时 Exec 0x1E 被拒绝并映射 `CoreError::PermissionDenied`；命令未执行（marker 不存在）、账本无条目且 `submit_attempts=0`、审计收到 `[DENY] operation_submit ... op-denied-exec exec denied` |
| `net05_operation_submit_append_file_denied_by_capability_or_peer_permission`（`:888`） | (a) `allow_file_transfer=false` 与 (b) 能力开启但 `PeerPermissions.file_transfer=false` 两种情况下 AppendFile 均被拒绝（`PermissionDenied`）、文件未创建、账本无条目、审计 `DENY`；(c) 恢复权限后正向对照 AppendFile 成功且仅写入一次 |
| `net05_operation_ledger_is_scoped_per_peer_for_query_and_replay`（`:1028`） | 两个 peer 共用同一 operation_id：peer A 执行后 peer B `query_operation` 返回 `found=false`；peer B 以同一 id 提交会独立执行自己的操作（两文件各 1 行）；peer A 仍只读到自己的记录；peer B 重复提交 `replayed=true` 且只影响自己的账本（`submit_attempts` A=1 / B=2） |
| `net05_cancel_bounds_in_flight_operation_rpc`（`:1134`） | 对端接受连接但永不响应操作流（静默黑洞），`probe_timeout_ms=5000` 时 `cancel()` 在 1 s 内结束在途 `run_operation`（返回 cancelled 错误，状态 `Unavailable(cancelled=true)`），证明 `select` 取消不被 5 s RPC 超时阻塞 |
| `net05_operation_query_timeout_is_bounded_on_silent_peer`（`:1191`） | 静默黑洞对端下 `probe_timeout_ms=150`、`max_operation_recovery_rounds=1`：`run_operation` 在约 150 ms 后返回 `operation query timed out after 150 ms`，不会无限挂起（断言耗时 ≥100 ms 且 <2 s） |

新增单元测试：

- `crates/aether-core/src/tunnel.rs:6194` `operation_reader_join_is_bounded_preserves_partial_output_and_aborts_task`：模拟永不 EOF 的 reader 任务（孙进程持有管道），以 50 ms 有界 join 超时后 abort 并验证已写入的 partial output 保留、任务被 drop；生产路径使用 `OPERATION_READER_JOIN_TIMEOUT = 2 s`。
- `crates/aether-core/src/route_recovery.rs:878` `operation_poll_backoff_is_bounded`：验证终态轮询退避序列为 `20, 50, 100, 250, 250, 250` ms。

### 4.2 命令与退出码

环境：`CARGO_HOME=C:/Users/lc5102a/orca/workspaces/aether-desk-private/cargo-home-net`、`CARGO_TARGET_DIR=C:/Users/lc5102a/orca/workspaces/aether-desk-private/ad-mainline-net0305-target`、`CARGO_BUILD_JOBS=2`、`--offline`。

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo check --offline -p aether-protocol -p aether-transport -p aether-core --tests` | exit 0 |
| `cargo clippy --offline -p aether-protocol -p aether-transport -p aether-core --tests -- -D warnings` | exit 0 |
| `cargo test --offline -p aether-protocol` | exit 0（lib、compat_vectors、hitl_vectors、doc-tests 全通过） |
| `cargo test --offline -p aether-transport route_failover` | exit 0，7 passed |
| `cargo test --offline -p aether-core --lib operation_ledger` | exit 0，4 passed |
| `cargo test --offline -p aether-core --lib tunnel` | exit 0（含 `operation_reader_join_is_bounded_preserves_partial_output_and_aborts_task`） |
| `cargo test --offline -p aether-core --lib route_recovery` | exit 0（含 `operation_poll_backoff_is_bounded`） |
| `cargo test --offline -p aether-core --test net03_05_route_recovery`（并行） | exit 0，11 passed（5.89 s） |
| `cargo test --offline -p aether-core --test net03_05_route_recovery -- --test-threads=1` | exit 0，11 passed（34.21 s） |
| `python -I -B scripts/verify_sdk_contracts.py --check` | 首轮 exit 1（恰好报 `OperationSubmit`/`OperationQuery` 两项漂移）；`--write` 后及整改后复跑 exit 0（tunnel_tags=31） |
| `python -I -B scripts/verify_sdk_compat.py --check` | exit 0，无破坏性变更 |
| `python -I -B scripts/verify.py --static-only` | exit 0，`0 violations` |
| `python -I -B scripts/meta_gate.py --base origin/main --head HEAD --branch feat/mainline-net03-05-route-failover` | 见整改回执（提交后运行） |

### 4.3 红检查/变异证据

在最终恢复原代码前，对关键逻辑做过定向变异并运行对应测试：

1. **破坏幂等 claim 去重（630f5e2 首轮）**：在 `crates/aether-core/src/operation_ledger.rs` 的 `claim` 中移除已存在条目的 `return ClaimOutcome::Existing{...}`，让重复提交重新授权执行。运行
   `cargo test --offline -p aether-core --test net03_05_route_recovery net05_operation_query_prevents_duplicate_side_effects_after_receipt_loss -- --nocapture`
   退出码 101；在 `630f5e2` 上实际断言失败行号为 `crates/aether-core/tests/net03_05_route_recovery.rs:633`（本整改提交新增 imports/用例后该断言行平移至 `:636`）：`assertion failed: replay.ok && replay.found && replay.replayed`（重复提交被再次执行，`replayed=false`）。
2. **破坏 direct 优先（630f5e2 首轮）**：在 `crates/aether-transport/src/route_failover.rs` 的 `observe` `Probing` 分支把 `relay_ok` 判断放在 `direct_ok` 之前。运行
   `cargo test --offline -p aether-core --test net03_05_route_recovery net03_direct_preferred_relay_fallback_and_failback_preserve_session_and_operations -- --nocapture`
   退出码 101；在 `630f5e2` 上失败行号 `crates/aether-core/tests/net03_05_route_recovery.rs:156`（本整改提交后当前行号为 `:157`）：`left: RelayActive, right: DirectActive`。
3. **破坏 Host 0x1E Exec 权限门禁（整改第 1 轮新增）**：在 `crates/aether-core/src/tunnel.rs` 将 `if !caps.allow_remote_terminal` 临时改为 `if false && !caps.allow_remote_terminal`，运行
   `cargo test --offline -p aether-core --test net03_05_route_recovery net05_operation_submit_exec_denied_without_remote_terminal_permission -- --nocapture`
   退出码 101；在 `crates/aether-core/tests/net03_05_route_recovery.rs:847` 的 `expect_err` 失败：`Exec must be denied when allow_remote_terminal=false: OperationRecord { ... status: Succeeded ... }`（门禁删除后 Exec 被执行）。已恢复原门禁并复跑通过。

三次变异均已恢复原实现，随后重新通过全套定向测试。

## 5. 已验证与未验证边界

已验证（本机离线 loopback + 合成故障注入）：

- direct 优先选择（loopback 真实建立 `DirectQuicLink`）、direct 摘除/阻断后切换 baseline（离线场景下等价 relay 路径）、阈值+冷却驱动 failback；
- 同一会话内路径切换不改变 Host `EndpointId` 与会话代数；本地 endpoint 以同一身份重绑后可重连；
- 全链路中断时进入有界 `Reconnecting`，耗尽后显式 `Unavailable`，路径恢复后可恢复；取消可在有界等待边界内打断重连退避/拨号与在途操作 RPC（`select` 取消 + query/submit 超时上界），`resume` 后可恢复；
- operation id 校验、按 peer 隔离账本（含跨 peer query 返回 `found=false` 与独立重放）、并发/重复提交只执行一次、回执丢失场景 query-before-retry 不重复副作用、缓存与重放响应、输出上限/超时/非法命令路径、Host 0x1E 权限拒绝（Exec 无 `allow_remote_terminal`、AppendFile 无 `allow_file_transfer` 或 `perms.file_transfer=false`，均验证 `PermissionDenied`、审计 `DENY`、账本无条目且无副作用）、终态轮询有界退避、Exec reader join 有界超时（合成 pending reader 单测）；
- wire 兼容向量与 SDK 契约快照/兼容检查。

未验证（明确不在本切片离线测试能力内）：

- **产品级端到端闭环**：本切片只交付协议/核心层库能力，`RouteRecoveryClient` 未接入 `apps/aether-host` / runtime 主循环，现有 `ReconnectGate` 未改；
- 真实公网中继服务器/VPS、真实 NAT 打洞成功/失败时序、真实 Wi-Fi↔蜂窝网卡切换；
- 真实 `aether-host` 进程/系统服务、GUI、真机、真实多设备联调；
- NET-04（标题之外的后续网络优化项）与 #108 真机验收；
- 断开连接后客户端长时间离线的跨进程/跨重启恢复（账本不持久化，见下）。

## 6. 残余风险与后续接线

- **账本仅内存且随 Host 重启丢失**：`OperationLedger` 默认 1024 条，只保留在 `TunnelHostContext` 生命周期内；Host 重启后同一 `operation_id` 会被视为新操作，存在重复副作用风险，需要后续持久化（例如落盘/数据库）才能覆盖 Host 重启场景。
- **账本内存上限**：Exec 的 stdout/stderr **各**上限 1 MiB（每条记录理论上限约 2 MiB），默认 1024 条 → 理论上限约 **2 GiB** 常驻内存，且无 TTL；这是上限而非实测常驻值，生产前应评估降低默认容量或增加总字节预算/条目过期（本轮仅如实披露）。
- **淘汰后的迟到重放窗口**：`evict_completed` 淘汰已完成条目后**不保留墓碑**；若客户端本地终态缓存丢失（重启/换端）或跨端以同一 `operation_id` 迟到重放，`claim` 会把它当作新操作重新执行。后续可评估轻量墓碑或仅淘汰超龄条目；本轮仅披露该去重窗口边界。
- **Host 容量满时拒绝新操作**：只淘汰已完成条目；全部为在制条目时返回 `Full` 错误，客户端需上层重试/告警。
- **`AppendFile` 无目录白名单**：沿用既有 `expand_tilde` 路径处理，仅受 `allow_file_transfer && perms.file_transfer` 门禁；未新增沙箱目录限制，生产暴露前应结合 Host 文件访问策略评估。
- **`Exec` 输出上限（stdout/stderr 各 1 MiB）、超时 60 s、提交等待 120 s、reader join 2 s**：超限输出会被截断，长命令会被终止并记录失败；子进程退出后若孙进程仍持有管道句柄，reader join 最多等待 2 s 后 abort 并保留已读输出（不再永久 `Running`），但孙进程本身不会被清理，仍可能残留；需要上层按业务调整策略或改用流式 `Exec`。
- **loopback 下 baseline 等价 Relay**：离线测试用 baseline iroh 连接代表 relay 路径，未验证真实中继断开时的信令/重连时延。
- **未接入 `apps/aether-host` 与 runtime 主循环**：本切片交付的是协议/核心层库能力，`RouteRecoveryClient` 目前是库层 API，尚未接入 `apps/aether-host` / runtime 主循环，现有 runtime `ReconnectGate` 未改；不是 NET-03/NET-05 产品级端到端闭环。后续切片需接线 runtime 并按产品策略暴露重连/取消/恢复入口，再补真机（#108）与真实中继（NET-04）验证。
- **direct 升级失败/超时真实网络行为**：loopback 上打洞成功较快，真实弱网/对称 NAT 下 `direct_timeout_ms` 与重试节奏仍需真机调参与验证。
