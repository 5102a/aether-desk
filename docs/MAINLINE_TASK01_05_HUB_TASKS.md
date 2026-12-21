# MAINLINE TASK-01..05 — 全网任务、跨端派活/续聊、动作绑定远程审批、并发审批与卡点直达现场（离线协议/核心层）

> **范围与诚实边界（必读）**
>
> - 本切片交付的是 **`aether-core` 离线协议/核心层库能力**（`aether_core::agent_hub::tasks`）与合成夹具测试，**未接入** runtime 主循环、GUI、CLI、FFI、tunnel 传输或任何真实设备/服务；**不是产品级端到端功能**，不构成 `aether-host` / `aether-viewer` 的可运行入口。
> - 所有设备、实例、会话、任务、审批与场景跳转都是**进程内内存态**：`Mutex` 保护、无持久化、无重启恢复、无跨进程/跨设备同步，进程退出即丢失。并发语义仅指**单进程内**由 `Mutex` 串行化，不代表分布式一致性。
> - `actor` / session 身份当前由 registry 自报（`register_device` / `register_instance` / `bind_session` 记录），**尚未由传输层认证绑定**；在传输层完成对端身份认证前，权限/审批模型不能视为端到端成立。
> - 时钟使用可注入逻辑时钟 `Arc<dyn Fn() -> u64 + Send + Sync>`，测试不依赖墙钟；真实时间语义与单调性由未来运行时负责。
> - 审批票据签名/HMAC 使用进程内随机密钥，仅用于本进程内的完整性校验，不具备跨进程可验证性或持久密钥管理。
> - 本切片未改动协议标签、FFI 接口、SDK 契约快照或下游制品；集成到运行时、UI、CLI 与真实传输仍属后续切片。

## 1. 模块与 API 概览

模块路径：`crates/aether-core/src/agent_hub/tasks.rs`（由 `crates/aether-core/src/agent_hub/mod.rs` 导出 `pub mod tasks;`）。

核心结构：

- `TaskHub`：TASK-01 / TASK-02 / TASK-05 的内存态中心，内部 `Mutex<HubState>` + 可注入时钟。
- `ApprovalBroker`：TASK-03 / TASK-04 的内存态动作审批代理，内部 `Mutex<BrokerState>` + 进程内随机 HMAC 密钥 + 可注入时钟。
- `TaskHubError`：显式错误枚举（任务/设备/实例/会话不存在、离线、权限拒绝、幂等冲突、非法状态迁移、非执行端、迟到回执、审批过期/拒绝/绕过、目标/动作指纹不匹配、伪造/未知/已用票据、操作冲突、无执行回执等）。

公开投影/模型类型（只读视图，供未来 UI/运行时消费）：

- `TaskProjection`、`TaskField<T>`（`Known` / `Absent` / `Unknown{reason}`）、`TaskIntegrity`（`Valid` / `Partial{reason, missing_fields}` / `Orphan` / `Corrupt`）。
- `TaskStep`（`updated_at_ms: TaskField<u64>`）、`StepState`、`TaskBlocker`、`BlockerKind`、`TaskResult`（`completed_at_ms: TaskField<u64>`）、`HubTaskState`、`StateTransition`、`RejectedLateReceipt`、`LateReceiptKind`。
- `ActionDescriptor`、`ActionLiveContext`、`ApprovalRequestInput`、`ApprovalRequestView`、`BoundActionTicket`、`ActionExecutionReceipt`。
- `SceneScope`（`Desktop` / `Terminal` / `Files{path_prefix}`）、`SceneOpenRequest`、`SceneJumpGrant`、`SceneJumpView`、`SceneAction`、`StepPatch`、`SceneReturnRecord`。
- `HubAuditEvent`：统一的拒绝/成功审计事件（带 `allowed` 标记与脱敏预览）。

## 2. 五项能力与实现映射

### TASK-01 全网任务总览（跨端只读投影）

- API：`register_device`、`set_device_online`、`register_instance`、`unregister_instance`、`set_instance_online`、`bind_session`、`import_external_task`、`project_task`、`list_overview(&TaskOverviewQuery)`、`audit_events`。
- 多端投影字段：任务状态、取消标记、来源/目标设备与实例、指令摘要、步骤列表、阻塞项、结果、更新时间、完整性。
- 确定性排序：`updated_at_ms` 降序（未知视为 0），再按 `task_id` 升序；`total_registered` 为过滤前总数；`device_id` 过滤匹配来源或目标设备。
- 外部导入完整性：缺字段 → `TaskField::Unknown{reason}` + `TaskIntegrity::Partial{reason, missing_fields}`；嵌套字段缺失/类型非法同样不得编造当前时间，`steps[i].updated_at_ms` 与 `result.completed_at_ms` 缺省或非法时分别置为 `TaskField::Unknown` 并把路径（如 `steps[0].updated_at_ms`、`result.completed_at_ms`）计入 `missing_fields`；引用未注册设备/实例（含任务导入后注销实例）→ `Orphan`；非法 JSON、非对象、缺 `task_id`、重复 `task_id` → `Corrupt` 记录（`task_id = "corrupt:corrupt-NNNN"`），不丢弃、仍出现在总览中。
- `corrupt:` 前缀保留：外部记录 `task_id` 去掉首尾空白后若以 `corrupt:` 开头 → `InvalidRequest` + `task.external_import_rejected` 审计，不插入外部表或损坏表，避免与自动生成的损坏记录 ID 冲突或重复。
- 失败路径：`project_task` 未知 id → `TaskNotFound`；`list_overview` 未知 `viewer_session` → `SessionNotFound`。

### TASK-02 跨端派活、续聊与文件回传（含取消与迟到回执）

- API：`dispatch_task`、`task_state`、`start_task`、`update_step`、`block_task`、`resume_task`、`complete_task`、`fail_task`、`cancel_task`、`confirm_cancel`、`publish_artifact`、`fetch_artifacts`、`attach_task`、`grant_task_participant`、`post_task_message`、`task_messages`、`task_transitions`、`rejected_late_receipts`。
- 派活幂等：作用域为 `(source_device, source_instance, idempotency_key)`，记录原始请求指纹（来源、目标、指令摘要、步骤）；同作用域同键同内容且调用方为参与者/执行端（或已 attach）时返回原任务 `reused=true`；同作用域同键同内容但调用方不可见 → `PermissionDenied` + `task.dispatch_replay_rejected` 审计（不泄露任务内容）；同作用域同键不同内容 → `IdempotencyConflict`；不同来源设备/实例的同名 key 各自独立创建任务。
- 执行端权威：仅目标实例绑定的会话可 `start_task` / `update_step` / `block_task` / `resume_task` / `complete_task` / `fail_task` / `confirm_cancel` / `publish_artifact`，否则 `NotExecutor`。
- 参与者授权与续聊：来源/目标设备上的会话、目标实例绑定执行端、已 attach 的参与者以及经 `grant_task_participant(task_id, granter_session, grantee_session)` 显式邀请的会话可 `attach_task`；`granter` 必须是参与者或执行端，否则 `PermissionDenied` + `task.participant_grant_rejected` 审计；成功邀请写 `task.participant_granted` 审计。`attach_task` 未授权 → `PermissionDenied` + `task.attach_rejected` 审计；attach 幂等（`already_attached`），共享同一份消息历史（同一存储、不复制）；附件发布计算 SHA-256。
- 读取与消息权限：`fetch_artifacts` / `task_messages` / `post_task_message` / `task_transitions` / `rejected_late_receipts` / `task_scene_returns` 仅参与者或执行端可读/写，未授权统一返回 `PermissionDenied`（其中元数据读取写 `task.metadata_read_rejected` 审计），不再使用 `SessionNotAttached`。
- 取消握手：`Queued` 状态取消立即 `Cancelled`（`confirmed=true`）；`Running`/`Blocked` 状态由非执行端发起只进入 `CancelRequested`（`confirmed=false`），只有执行端 `confirm_cancel` 后才进入 `Cancelled`；发起端不能单方标 `Cancelled`；非参与会话取消 → `PermissionDenied`；终态取消 → `InvalidTransition`。
- 迟到回执：任务进入 `CancelRequested`/`Cancelled` 后到达的 `complete_task` / `fail_task` / `publish_artifact` / `update_step` 返回 `LateReceiptAfterCancel`，任务状态保持不变，同时记录 `RejectedLateReceipt` 与 `task.late_receipt_rejected` 审计。
- 状态迁移审计：`task_transitions` 记录单调递增序号、前后状态、时间、执行会话/设备与原因。

### TASK-03 远程审批绑定原动作（单次票据、失效与执行回执）

- API：`request_approval(ApprovalRequestInput)`、`query_approval`、`list_approvals`、`decide(request_id, approver_id, mode, channel)`、`execute_approved_action(operation_id, ticket, live, executor)`、`query_execution`、`query_execution_by_request`、`audit_events`。
- 绑定原动作：请求与执行两侧都先对 `request_id`、`device_id`、`instance_id`、`session_id`、`impact` 以及动作的 `action_type` / `target` / `summary` 做首尾空白 trim 规范化（`params` 原样保留），再计算指纹、保存视图与票据；`target_fingerprint = sha256(canonical JSON{device_id, instance_id, session_id, target})`，`action_fingerprint = sha256(canonical JSON{device_id, instance_id, session_id, action_type, target, params})`；参数 JSON 按规范化键序计算，与输入键序无关。请求带首尾空白、执行时传入 clean 值（或反之）视为同一动作；真正改目标/参数仍分别触发 `TargetMismatch` / `ActionMismatch`。
- 票据：仅 `ApproveOnce + PhysicalConfirm` 签发一次 `BoundActionTicket`（含随机 nonce、签发/过期时间、fingerprint 与 HMAC-SHA256 签名，常量时间比较）；`VoiceHintOnly` 尝试批准 → `ApprovalBypassRejected` 并写审计；`Deny` / `Cancel` / `Timeout` / `Expire` 不签发票据。
- 状态机：`Pending → Approved | Denied | Expired | Canceled`，`Approved → Consumed | Expired | Canceled`；终态幂等（重复 `decide` 返回 `newly_decided=false` 且无票据）；`Expired` 再裁决 → `ApprovalExpired`。
- 执行校验顺序：未知票据 → `UnknownTicket`；签名/内容不符 → `ForgedTicket`；同 `operation_id` 且同票据/同请求 → 返回已存回执（不重执行，即使票据后来过期也能取回丢失的回执）；同 `operation_id` 绑定不同票据/请求 → `OperationIdConflict`；票据/请求过期 → `ApprovalExpired`（无执行并写 `approval.ticket_expired`）；已用票据重复执行 → `TicketAlreadyUsed`；已失效票据（目标/动作不匹配后被作废）→ `ApprovalNotApproved`；目标不匹配（跨设备/跨实例/跨会话/目标变更）→ `TargetMismatch`；参数/动作不匹配 → `ActionMismatch`；后两者将票据置为失效、请求置为 `Canceled`、写审计并拒绝执行。
- 执行回执：执行成功将票据置 `Consumed`、请求置 `Consumed`、调用 executor 一次并保存 `ActionExecutionReceipt`（`operation_id`、`request_id`、`ticket_id`、`state=Consumed`、`result`、`executed_at_ms`）；`query_execution` 与 `query_execution_by_request` 返回同一回执；未知操作 → `OperationNotFound`，已批准但未执行 → `RequestHasNoExecution`，未知请求 → `UnknownApprovalRequest`。

### TASK-04 并发审批与丢失回执恢复

- 单进程并发裁决：`decide` 在 `Mutex` 内完成状态检查与票据签发，多个竞争调用中恰有一个返回 `newly_decided=true`，其余返回 `newly_decided=false` 且无票据；`approval.decided` 审计恰一条。混合 `ApproveOnce` 与 `Deny` 竞争时同样恰一个终态：若批准胜出则恰一张票据、executor 仅执行一次；若拒绝胜出则零票据且无法执行。
- 超时/到期：`Timeout`/`Expire` 或 `ttl_ms`/`grant_ttl_ms` 到期只进入 `Expired`，绝不调用 executor。
- 重复提交：同一 `operation_id` 重复或并发提交时 executor 仅执行一次（`AtomicUsize` 计数验证为 1），后续调用返回同一回执，不重复执行。
- 丢失回执恢复：按 `operation_id` 或 `request_id` 查询已保存回执，重放安全。
- 已知实现边界：`executor` 回调在 broker 的 `Mutex` 持锁期间同步调用；长耗时回调会阻塞其他审批操作，回调 panic 会毒化锁。当前仅作为进程内离线模型，真实接入时需将执行移出锁或改为异步两阶段。

### TASK-05 从卡点直达现场（描述符 only + 返回上下文保留）

- API：`request_scene_jump(task_id, session, scope)`、`scene_jump(jump_id, viewer_session)`、`return_from_scene(jump_id, actor_session, action)`、`task_scene_returns(task_id, viewer)`、`grant_scene_access`、`revoke_scene_access`。
- 现场打开请求：仅对存在 blocker 的 `Blocked` 任务生成 `SceneJumpGrant`（含 `open_request`：任务与 blocker 引用、目标设备/实例/会话、能力标识 `aether.scene.desktop` / `aether.scene.terminal` / `aether.scene.files`、作用域、签发/过期时间与“descriptor only, 不真实打开窗口”说明），并写 `scene.jump_opened` 审计；本层不实际打开任何窗口或终端。请求方授权（来源/目标设备会话、目标执行端或显式 `grant_scene_access`）在 blocker/作用域/实例/设备/离线检查之前判定，未授权会话对无卡点或离线目标任务统一得到 `PermissionDenied`（不泄露任务状态或目标在线情况）。
- 返回记录：`return_from_scene` 要求显式 `actor_session`，仅跳转请求方、目标会话、任务参与者或执行端可调用；记录返回前后投影快照（`before`/`after`）、`actor_session`、`blocker_preserved`、`context_points_to_task`、动作与 `returned_at_ms`；只更新动作中显式列出的步骤补丁，**不改变任务状态与 blocker**；同一跳转重复返回 → `SceneJumpAlreadyReturned`，未知跳转 → `SceneJumpNotFound`。
- 身份与过期：未授权 actor 返回 → `PermissionDenied` + `scene.return_rejected` 审计；`now >= expires_at_ms` 的过期跳转返回 → `SceneJumpExpired` + `scene.return_rejected` 审计，且不改任务、不标 returned；`scene_jump(jump_id, viewer_session)` 仅请求方、目标会话、参与者或执行端可查询，未授权 → `PermissionDenied` + `scene.jump_query_rejected` 审计。
- 终态保护：仅 `Blocked` 任务可接受返回；任务处于 `CancelRequested`/`Cancelled` 时返回 `LateReceiptAfterCancel`，其他非 `Blocked` 终态返回 `InvalidTransition`，同时记录 `RejectedLateReceipt`（`kind=StepUpdate`, `attempted_state=Blocked`）与 `task.late_receipt_rejected` 审计；任务步骤、`updated_at_ms` 与跳转 returned 状态均保持不变。
- 校验与拒绝（写 `scene.jump_rejected` 审计）：无卡点任务 → `NoBlocker`；`Files` 作用域为空或含 `..` 路径穿越 → `InvalidRequest`；目标设备离线 → `DeviceOffline`；目标实例离线 → `InstanceOffline`；目标实例已注销 → `InstanceNotFound`；请求方设备既非来源/目标设备也无显式 `grant_scene_access` 授权 → `PermissionDenied`；`return_from_scene` 中任一 `step_id` 不存在 → `StepNotFound`，且整批步骤更新原子回滚（不留下部分修改、不标记跳转已返回）。

## 3. 测试映射

- 集成测试：`crates/aether-core/tests/task01_05_hub_tasks.rs`（20 项，覆盖 TASK-01..05 正向、负向/边界及复核整改第 1 轮回归）。

| 测试函数 | 覆盖 |
| --- | --- |
| `task01_overview_projects_all_devices_deterministically` | TASK-01 多端投影字段、确定性排序、`device_id` 过滤与 `total_registered`、未知 viewer |
| `task01_external_import_missing_orphan_and_corrupt_records_visible` | TASK-01 外部导入缺字段/孤儿/损坏/重复记录仍在总览、实例注销后变孤儿、未知 id |
| `task02_dispatch_attach_resume_messages_and_artifact_flow` | TASK-02 派活幂等复用与冲突、执行端权威、阻塞/恢复、跨端 attach、共享消息历史、附件 SHA-256 与取回、完成与非法终态迁移 |
| `task02_cancel_handshake_rejects_late_receipts` | TASK-02 队列取消、非执行端取消请求、仅执行端确认、权限拒绝、取消后迟到完成/附件/步骤回执拒绝、失败终态拒绝取消与审计 |
| `task02_validation_and_permission_guards` | TASK-02 空字段/目标实例缺失/设备离线/实例离线/非执行端/非法迁移/空消息/未知任务等拒绝路径 |
| `task03_approval_query_ticket_single_use_and_lost_receipt_lookup` | TASK-03 审批视图字段、语音提示拒绝、一次性票据、规范化参数指纹、重复 `operation_id` 幂等、票据重放拒绝、按操作/请求查询回执、操作冲突 |
| `task03_deny_expire_forged_and_fingerprint_mismatch_never_execute` | TASK-03 拒绝幂等、请求/票据过期、超时、伪造票据、未知票据、目标/动作/跨会话不匹配、失效后拒绝执行且 executor 零调用 |
| `task04_concurrent_decide_has_single_winner_state_and_audit` | TASK-04 四线程并发裁决恰一胜者、唯一票据、`approval.decided` 审计恰一条、胜者票据执行一次 |
| `task04_duplicate_submit_executes_once_and_receipt_is_recoverable` | TASK-04 四线程并发重复提交同一 `operation_id` executor 仅执行一次、回执一致、按操作/请求恢复回执及错误路径 |
| `task05_scene_jump_from_blocker_and_return_with_context` | TASK-05 阻塞任务现场打开请求描述符、返回前后快照、blocker 保留、上下文回指任务、重复/未知返回拒绝、无效步骤补丁原子回滚 |
| `task05_scene_jump_rejects_invalid_targets_and_unauthorized_devices` | TASK-05 无卡点、设备/实例离线、实例注销、非法 Files 作用域、未授权设备、显式授权/撤销、审计计数与任务状态不变 |
| `fix1_m1_attach_authorization_and_participant_only_reads` | M-1 未授权 attach 拒绝与审计、参与者显式邀请、来源/目标设备与执行端授权、未授权读取/消息/迁移/迟到回执/现场返回查询统一 `PermissionDenied` |
| `fix1_m2_approval_normalizes_whitespace_before_fingerprinting` | M-2 请求与执行两侧 trim 规范化后指纹一致、视图字段 clean、改目标/参数仍触发不匹配 |
| `fix1_m3_scene_return_and_query_require_authorized_session_and_unexpired_grant` | M-3 未授权返回/查询拒绝与审计、过期跳转 `SceneJumpExpired` 且任务与 returned 状态不变 |
| `fix1_m4_scene_return_rejected_after_cancel_without_mutation` | M-4 `CancelRequested` 与 `Cancelled` 下返回均 `LateReceiptAfterCancel`、步骤/更新时间/returned 不变、迟到回执与审计记录 |
| `fix1_m5_external_missing_nested_timestamps_are_unknown_and_partial` | M-5 外部步骤/结果嵌套时间戳缺失或非法为 `TaskField::Unknown`、`Partial.missing_fields` 含路径、合法记录仍为 `Valid` |
| `fix1_m1_corrupt_prefix_import_rejected_and_overview_ids_unique` | m-1 `corrupt:` 前缀外部任务导入拒绝与审计、损坏记录仍可见且总览 ID 不重复 |
| `fix1_m2_scene_jump_authorization_checked_before_task_state` | m-2 未授权会话对无卡点/离线目标任务均先得 `PermissionDenied`，授权后才暴露 `DeviceOffline` |
| `fix1_m3_dispatch_idempotency_scoped_to_source_and_visible_on_replay` | m-3 跨来源设备/实例同名 key 独立、同作用域复用与冲突、不可见重放 `PermissionDenied`、邀请并 attach 后复用成功 |
| `fix1_m4_mixed_approve_and_deny_race_has_single_terminal_state` | m-4 多轮混合 `ApproveOnce`/`Deny` 并发恰一终态、票据数 0/1 与执行次数一致、`approval.decided` 审计恰一条 |

## 4. 尚未验证 / 未接入的边界

- 未接入 runtime 主循环、GUI 面板、CLI 命令、FFI 桥接、tunnel 传输；不存在跨设备真实网络调用或端到端联调。
- 未做真实设备/真实窗口/真实文件系统抓取；`SceneOpenRequest` 仅为描述符，`publish_artifact` 的字节仅保存在内存并计算摘要。
- 未验证持久化、重启恢复、崩溃一致性、跨进程并发、时钟回拨/墙钟漂移；HMAC 密钥不持久化。
- 未验证恶意构造的大规模/深层 JSON 输入的资源上限；审批与任务映射当前无容量淘汰策略。
- 未修改协议标签、FFI、SDK 契约快照与下游制品；未验证与既有隧道/会话生命周期代码的联调行为。

## 5. 残余风险

- **身份未绑定**：registry 自报的设备/实例/会话身份在接入传输层前可被伪造，权限与审批的端到端安全性不成立。
- **内存态无持久化**：审批票据、执行回执、任务、消息与现场返回记录均在进程内存中，重启即丢失。
- **进程内锁**：`Mutex` 仅保证单进程串行化；不会提供多节点一致性或防重放窗口的全局保证。
- **时钟可注入**：到期判断依赖注入时钟；生产接入时必须保证单调时间源并对时钟异常采取保守策略。
- **未评估吞吐/延迟**：总览全量投影与列表查询未做索引优化，规模上限与性能未验证。
- **审批回调持锁**：`execute_approved_action` 的 `executor` 回调在 broker `Mutex` 持锁期间执行；长耗时或 panic 会阻塞/毒化锁，真实接入前需重构为锁外执行或两阶段提交。
- **嵌套字段未知时完整性降级**：外部记录 `steps[i].updated_at_ms` / `result.completed_at_ms` 缺失或类型非法时保留记录并标 `Unknown` + `Partial`，不阻止导入；消费者需按 `TaskIntegrity` 判断可用性。
