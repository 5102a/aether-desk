# AetherDesk 主线 POWER-01–04 离线状态机与协议契约

- **基线**：`origin/main` `c96305f511eda423a467516a2505fe6fd3c1c787`
- **分支**：`feat/mainline-power-state-machine`
- **范围**：KR1.7 POWER-01–04 的离线可测状态机、单测、隔离 loopback 集成测试、向后兼容的 `0x14` 协议扩展与诚实边界说明。
- **非目标**：本切片不执行任何真实 OS 锁屏/睡眠/休眠/重启/关机命令，不启动真实 `aether-host`/`aether-viewer`/服务/计划任务，不发送真实 WOL 包或调用云管理接口，不修改治理路径或引入外部依赖。

## 1. 现有实现审计与缺口

| 入口 | 现有行为 | 缺口 |
| --- | --- | --- |
| `crates/aether-protocol/src/control.rs`（`RemotePowerAction`、`ControlMessage::PowerAction`） | 4 个动作：锁屏/睡眠/重启/关机；`ControlMessage::PowerAction` 的 wire kind id 为 16，feature flag `POWER_ACTION` | 只有裸动作，无 `operation_id`、影响确认、取消、过期或结果分类 |
| `crates/aether-protocol/src/tunnel.rs`（`TunnelStreamKind::PowerAction = 0x14`、`PeerPermissions.power_control`） | `PeerPermissions.power_control` 默认 `false` | 旧 payload 为裸 `RemotePowerAction`，无法承载幂等键与恢复语义 |
| `crates/aether-core/src/tunnel.rs`（`handle_host_power_action`） | 读取裸动作，检查 `allow_power_control` 与 `peer_permissions.power_control`，通过后立即调用 `execute_power_action`，返回 `TunnelStatusResponse` 并审计 `power_action` | 无幂等、取消、过期、影响确认、结果分类；执行失败与未知结果未区分 |
| `crates/aether-core/src/desktop_session.rs`（`ControlMessage::PowerAction`、`HostSessionPolicy::power_allowed`、`lock_on_disconnect`） | 控制消息路径检查 `power_allowed()` 后调用 `execute_power_action`；断连锁屏直接执行 | 仍为旧路径，没有接入 POWER-03 协调器；本切片保持其既有行为 |
| `crates/aether-platform/src/privacy.rs`（`execute_power_action`、`SystemShortcut::LockScreen`） | 直接触发平台锁屏/睡眠/重启/关机命令 | 测试不得调用；真实执行需要隔离在可注入边界之后 |
| `apps/aether-desk/src/main.rs`、`ui_panels.rs` | 控制端调用电源动作并显示 toast；确认弹窗只做 UI 提示 | 没有控制端锁屏/退后台/恢复状态机，没有恢复后先查询再提交、旧帧/旧状态丢弃 |
| `apps/aether-viewer/src/cli_mgmt.rs`、`apps/aether-mobile-ffi/src/lib.rs`、`crates/aether-desk-runtime/src/tunnel_backend.rs` | 通过隧道或控制消息发送裸电源动作 | 未使用新的 v2 幂等/取消/过期字段 |
| `crates/aether-core/src/audit.rs`（`send_wol_magic_packet`、`detect_local_primary_mac`） | 发送真实 UDP WOL 广播、探测本机 MAC | 没有唤醒路径可用性判断、无路径提前告知、响应等待与超时语义 |
| `crates/aether-core/src/tunnel.rs` 帧队列 | 已有帧队列与 stale 丢弃计数，但未与电源/锁屏恢复生命周期绑定 | POWER-01 需要独立的 epoch/序列/恢复时间/帧龄判定 |

未找到既有 `operation_ledger`/`route_recovery` 模块；POWER-01 与 POWER-03 的离线状态机为本切片新增。

## 2. 新增代码位置

| 路径 | 内容 |
| --- | --- |
| `crates/aether-protocol/src/tunnel.rs` | `PowerActionWire`、`PowerActionRequest`、`PowerActionImpact`、`PowerActionDisposition`、`PowerOutcome`、`PowerActionResponse`；协议字节兼容单测 |
| `crates/aether-core/src/power.rs` | `PowerActionExecutor` / `SystemPowerExecutor`、`PowerActionCoordinator`、`ViewerPowerStateMachine`、`LockScreenAuthMachine`、`resolve_wake_path`、`WakeStateMachine` 及 13 个确定性单测 |
| `crates/aether-core/src/tunnel.rs` | `TunnelHostContext` 注入 `power_executor` 与 `power_coordinator`；`handle_host_power_action` 兼容 legacy 并处理 v2；`TunnelClient::power_action_v2` |
| `crates/aether-core/src/lib.rs` | 导出 `pub mod power` |
| `crates/aether-core/tests/power_tunnel.rs` | 3 个隔离 loopback 集成测试（未授权拒绝、幂等/取消/过期/审计、legacy 兼容） |

## 3. 状态机与转换表

### 3.1 POWER-01 控制端锁屏/退后台/恢复

状态机：`ViewerPowerStateMachine`（`crates/aether-core/src/power.rs`）。

- `Active` --`lock()`/`background()`--> `Locked`/`Backgrounded`：返回 `remote_work_continues = true`、`local_input_suspended = true`，**不停止远端任务**，不清空已跟踪工作。
- 锁定/退后台期间 `submit_work(...)` 返回 `DeferredUntilResume`，只登记到延迟列表，不向远端提交。
- `resume(now)`：presence 回到 `Active`，`epoch += 1`，重置帧/状态序列计数，返回 `ResumePlan`：
  - `queries`：所有未完成（非 `Completed`）的已跟踪任务/未处理事项；
  - `deferred`：锁屏/退后台期间被延迟的提交。
- 恢复后必须先查询：`apply_remote_query(work_id, state)`：
  - `Completed`/`InProgress` -> `DoNotResubmit`（从延迟列表移除，不重复提交）；
  - `Unknown` -> `WaitForQuery`（继续等待真实状态，不提交）；
  - `Failed`/`NotFound` -> `EligibleForResubmit`/`SubmitDeferred`。
- `drain_ready_submissions()`：只对查询确认 `Failed`/`NotFound` 的项返回一次重提交，并把状态置回 `Unknown`；重复调用返回空，不重复提交。
- `submit_work` 在活动态遇到 `Completed`/`InProgress` 返回 `BlockedDuplicate`；遇到已提交但状态 `Unknown` 的项返回 `BlockedWaitForQuery`（必须先查询）。
- 画面/状态新鲜度：
  - `admit_frame` / `admit_state_snapshot` 共享判定顺序：
    1. `epoch != 当前 epoch` -> `DropStale(EpochMismatch)`；
    2. `sequence == 0` 或 `<= 上次接受序列` -> `DropStale(SequenceReplay)`；
    3. `captured_at < resumed_at` -> `DropStale(PreResumeCapture)`；
    4. `now - captured_at > max_frame_age_ms` -> `DropStale(TimestampExpired)`；
    5. 否则接受并更新对应序列。
  - 旧画面/旧状态不会当作实时画面/当前状态；丢弃计数可观测。

### 3.2 POWER-02 锁屏认证

状态机：`LockScreenAuthMachine`（`crates/aether-core/src/power.rs`）。

- `LockKind` 分离 `NormalSessionLock` 与 `PreBootDiskAuth`。
- `Unlocked` --`lock(kind)`--> `Locked`（重置失败计数，审计记录 kind）。
- `Locked` --`attempt_unlock(credential, verifier)`-->：
  - 验证失败：`AuthFailed`，保持 `Locked`，`failed_attempts += 1`，审计只记录失败次数/原因，**不记录凭据**；
  - 验证成功：`Unlocked`，`failed_attempts = 0`；
  - 未锁定时返回 `AlreadyUnlocked`，不调用 verifier。
- 凭据契约：状态机没有凭据字段，`stores_password()` 与 `STORES_PASSWORD` 恒为 `false`；凭据仅瞬态传给 `LockCredentialVerifier`。
- 普通锁屏与启动前磁盘认证使用不同 `LockKind` 与独立 verifier；测试证明一种认证不能解锁另一种。

### 3.3 POWER-03 远端电源操作

协议：`PowerActionWire`（`crates/aether-protocol/src/tunnel.rs`）。

- 向后兼容：`PowerActionWire` 的前 4 个 unit variant 与旧 `RemotePowerAction` 的 postcard 编码字节完全一致；`V2(PowerActionRequest)` 为第 5 个 variant。旧客户端 -> 新 Host 仍走 legacy；新客户端 v2 -> 旧 Host 会因未知 variant 被拒绝（不做静默降级）。
- `TunnelClient::power_action(action)` 保持原签名与旧返回语义；`power_action_v2(request)` 返回 `PowerActionResponse`。
- `ControlMessage::PowerAction`、`TunnelStreamKind`、feature flag 和 FFI 导出未改，因此 `contracts/sdk-contract-snapshot.json` 无需变更。
- 服务端 `handle_host_power_action` 对 legacy 与 v2 都校验 `allow_power_control && peer_permissions.power_control`；拒绝时不执行并审计（legacy 为 `power_action`，v2 为 `power_action_v2`）。
- 协调器 `PowerActionCoordinator` 转换：

| 当前状态 | 输入 | 结果 | 是否执行 executor |
| --- | --- | --- | --- |
| 无记录 | 未授权 | `Rejected`，审计 allowed=false | 否 |
| 无记录 | `operation_id` 为空 | `Rejected` | 否 |
| 无记录 | 已过期（`now >= expires_at_unix_ms` 且非 0） | `Expired` | 否 |
| 无记录 | `cancel=true` | 记录 `Canceled` 墓碑并返回 `Canceled` | 否 |
| 无记录 | 未确认影响说明 | `Rejected` | 否 |
| 无记录 | 已授权、未过期、已确认影响 | `Pending` -> 立即 `confirm` -> `Executed` | 是，一次 |
| `Completed` | 相同 `operation_id` + 相同动作 | `Duplicate`，返回原 `outcome`/detail | 否 |
| `Completed` | 相同 `operation_id` + 不同动作 | `Conflict` | 否 |
| `Completed` | 取消请求 | `Conflict`（已执行，不回滚） | 否 |
| `Pending` | 取消请求 | `Canceled` | 否 |
| `Canceled` | 同 id 后续提交/确认 | `Canceled`（墓碑阻止执行） | 否 |
| `Expired`/`Rejected` | 同 id 后续请求 | 返回原结果或 `Conflict` | 否 |
| 任意 `Pending` | `confirm` 时已过期 | `Expired` | 否 |

- 结果分类 `PowerOutcome`：
  - `PowerObservation::ConfirmedRecovered` -> `Recovered`；
  - `PowerObservation::ConfirmedInterrupted` 或 executor 返回 `Err` -> `Interrupted`；
  - `PowerObservation::Unconfirmed` -> `NeedsVerification`（不乐观成功）。
- 生产适配器 `SystemPowerExecutor` 只封装既有 `aether_platform::privacy::execute_power_action`，并把平台成功派发统一标为 `Unconfirmed`（多数平台只返回“已发送指令”），因此生产默认结果为 `NeedsVerification`，需要真实响应/重连核对才能升级为 `Recovered`。测试只注入 `FakePowerExecutor`，不会调用 OS 命令。
- 每次决策记录 `PowerAuditEvent`（operation_id、action、allowed、disposition、outcome、detail），不包含凭据。

### 3.4 POWER-04 睡眠/休眠/关机区分与唤醒路径

状态机/函数：`PowerMode`、`resolve_wake_path`、`WakeStateMachine`（`crates/aether-core/src/power.rs`）。

- `PowerMode` 明确区分 `Awake`、`SleepSuspend`、`Hibernate`、`Shutdown`、`Rebooting`；`from_remote_action`/`remote_action` 给出与 `RemotePowerAction` 的映射（`Sleep` 默认映射 `SleepSuspend`，调用方可按主机配置选择 `Hibernate`）。
- `resolve_wake_path(mode, available_paths)`：
  - `Awake`/`Rebooting` -> `NotNeeded`；
  - 优先级：`AlwaysOnlineProxy`（常在线节点代发） > `CloudManagement`（云管理接口） > `WakeOnLan`；
  - `Shutdown` 仅有 `WakeOnLan` -> `Unavailable`，明确说明关机后仅靠 WOL 无法保证上电；
  - 无任何路径 -> `Unavailable`，明确返回原因，**不静默失败、不假装成功**；
  - 睡眠/休眠 + WOL -> `Available`，但仍需等待实际响应。
- `WakeStateMachine`：
  - `start` 只在路径可用时进入 `AwaitingResponse { kind }`，**不直接返回成功**；
  - `complete(request_id, Confirmed/Rejected)` -> `Confirmed`/`Failed`；未知请求 -> `UnknownRequest` 且不破坏进行中的请求；
  - `timeout(request_id)` -> `NeedsVerification`，明确“不当作成功”。

## 4. 验证命令与结果（2026-12-21，离线，Windows）

环境：`CARGO_HOME=C:/Users/lc5102a/orca/workspaces/aether-desk-private/cargo-home-net`、`CARGO_TARGET_DIR=C:/Users/lc5102a/orca/workspaces/aether-desk-private/ad-mainline-power-target`、`CARGO_BUILD_JOBS=2`，全部 `--offline`。

| 命令 | 结果 | 退出码 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | 无 diff | `0` |
| `cargo clippy --offline -p aether-protocol -p aether-core --tests -- -D warnings` | 无警告 | `0` |
| `cargo test --offline -p aether-protocol` | 15 passed（4 suites） | `0` |
| `cargo test --offline -p aether-core --lib power::tests` | 13 passed | `0` |
| `cargo test --offline -p aether-core --test power_tunnel -- --test-threads=1` | 3 passed（4.68s） | `0` |
| `cargo test --offline -p aether-core --lib tunnel::tests::tunnel_p1_p2_p3_fs_ping_socks5_and_audit_end_to_end` | 1 passed（既有 legacy 电源拒绝与审计测试） | `0` |
| `cargo test --offline -p aether-core --lib desktop_session::tests::lock_shortcut_requires_both_power_and_input_permissions` | 1 passed | `0` |
| `cargo test --offline -p aether-core --test session_recovery` | 2 passed | `0` |

测试断言覆盖：
- 正例：已授权 v2 执行一次、`Recovered` 分类、legacy 兼容、锁屏认证成功解锁、睡眠/休眠 WOL 路径可用、云管理/常在线节点唤醒成功。
- 负例（≥4）：未授权拒绝且 executor 调用数为 0；取消墓碑后同 `operationId` 不执行；重复 `operationId` 不二次执行；已过期不执行；未确认影响说明拒绝；执行器失败分类 `Interrupted`；同 id 不同动作 `Conflict`；POWER-01 旧 epoch/旧时间戳/旧序列/恢复前帧全部丢弃；POWER-02 失败保持锁定且凭据不落审计；POWER-04 无路径提前告知、关机仅 WOL 拒绝、唤醒超时标 `NeedsVerification`。

### 4.1 红检查（变异探针，均真实转红并已还原）

1. **权限门控变异**：临时把 `crates/aether-core/src/tunnel.rs::handle_host_power_action` 的 `authorized` 改为恒 `true`，运行：
   - 命令：`cargo test --offline -p aether-core --test power_tunnel power_v2_loopback_requires_authorization_and_never_executes_when_denied`
   - 结果：`FAILED`，panic `assertion failed: !denied.ok`，退出码 `101`。
   - 还原后重新运行同一测试通过。
2. **旧 epoch 丢弃变异**：临时把 `ViewerPowerStateMachine::check_freshness` 中 `if epoch != self.epoch` 改为 `if false`，运行：
   - 命令：`cargo test --offline -p aether-core --lib power::tests::power_01_background_resume_and_stale_frames_are_rejected`
   - 结果：`FAILED`，`left: AcceptFresh, right: DropStale(EpochMismatch)`，退出码 `101`。
   - 还原后重新运行通过。

## 5. 诚实边界与残余

**已验证（离线/进程内）**：
- 纯状态机转换、负例与错误分类；协议 postcard 字节兼容；隔离 loopback 的 v2 授权/幂等/取消/过期/审计/legacy 路径；现有 tunnel/desktop_session/session_recovery 相关测试无回归。

**未验证（待真机/真实物理操作，见 `docs/MAINLINE_POWER_CHECKLIST.md`）**：
- 未执行真实 Windows/macOS/Linux 锁屏、睡眠、休眠、重启、关机；未验证真实平台命令返回值与系统实际状态的一致性。
- 未启动真实 `aether-host`/`aether-viewer`、真实桌面控制会话或真实 UI；未验证控制端锁屏/退后台时的真实远端任务继续运行。
- 未验证真实锁屏密码认证（本切片只验证注入 verifier 的契约）；普通锁屏与启动前磁盘认证的 OS 集成未验证。
- 未验证真实 WOL 广播、常在线节点代发、云管理接口、实际响应等待与超时后的重连状态。
- 未验证移动端 FFI/CLI/桌面控制消息路径切换到 v2 后的行为（这些入口仍保持旧协议路径）。

**已知残余/后续**：
- `desktop_session.rs` 的 `ControlMessage::PowerAction` 路径仍为旧版即时执行（保留既有行为与测试），尚未接入 `PowerActionCoordinator`。
- `apps/aether-desk` 的 UI 尚未绑定 `ViewerPowerStateMachine`，电源确认弹窗尚未展示 `PowerActionImpact`/`PowerActionDisposition`。
- `PowerActionImpact` 为服务端静态中文说明，未接入多语言 UI；`SystemPowerExecutor` 统一标 `Unconfirmed`，真实平台若可提供确认状态，应由后续适配器提供 `ConfirmedRecovered`/`ConfirmedInterrupted`。
- 本切片未修改 `.github/workflows/`、`scripts/verify.py`、`scripts/meta_gate.py` 等治理路径，也未引入新依赖。
