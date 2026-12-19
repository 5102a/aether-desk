# Spatial WP-00 设计系统 v2.0 八项决策核对与冻结

> **状态**：AD 作为 v2.0 上游 owner，对首席裁决的八项决策逐项核对并冻结。基线为 `main@6627c9e80a33c16e87f80db86dc187a289414219`（`2026-12-19`）。本轮只冻结规范与契约边界，不改动现有源码行为，不启动 Host，不发布新 AAR。
>
> **证据原则**：以下结论均以当前仓库源码、Token 真源、契约快照和文档为准。任何尚未落地或缺少真值的部分明确标为缺证或后续义务；不得将规划当作已实现。

---

## 1. 旧 6 主题别名映射

**结论：未完全确认；精确名单缺证，不得编造。**

- 当前仓库唯一被源码、Token 真源和设计系统锁共同确认的旧别名是 `aetherdesk-fusion-spatial-bento`：
  - `design/design-tokens.json:5`：`meta.legacyAlias`
  - `packages/tokens/src/index.ts:4`：`DESIGN_SYSTEM_META.legacyAlias`
  - `contracts/design-system.lock.json:8`：`meta.legacyAlias`
- 现有 `finalistEditions` 3 项与 `prototypeEditions` 5 项（`design/design-tokens.json:180-239`）是设计系统内部版本清单，不是旧 6 个用户主题名。
- 当前运行态主题模式仅 `system | dark | light`：`packages/contracts/src/config.ts:33-34`、`packages/tokens/src/index.ts:134`、Android `AetherTheme.kt:122-138`、iOS `AetherTheme.swift:5-26`。
- 全仓检索未发现包含旧 6 主题名的确定性映射表；不得用猜测补齐。

**冻结规则**：

1. 保留已确认的 `aetherdesk-fusion-spatial-bento` 兼容别名，不破坏现有 `design-system.lock.json` 与 OpenDesign 镜像。
2. 旧 6 主题别名兼容映射的**精确名单**待首席/Spatial 提供后，以新增确定性映射表落地；映射目标必须指向 v2.0 的 `system | dark | light` 实际可解析模式，不得产生第四个运行态枚举。
3. 映射必须为纯单向读兼容：旧名称仅用于配置/导入迁移时解析；新写入只写 v2.0 规范名称；无法识别的旧名不得静默落为安全模式以外任意状态，必须返回显式迁移错误或产品确认后的默认值。
4. 在名单缺证期间，本项标为**部分冻结（仅已证别名）**，不宣称“旧 6 主题已全部兼容”。

---

## 2. 字号：11.5/11 与 PICO 12.5sp 平台覆盖

**结论：无技术硬冲突；允许值为全局 base 与 PICO 显式覆盖分层，当前 PICO 覆盖尚未实现。**

- 全局语义字号真源（`design/design-tokens.json:35-43`）：`pageTitle` `20`、`sectionTitle` `16`、`cardTitle` `14`、`body` `13`、`control` `13`、`caption` `11.5`、`telemetryMono` `11`。
- 控件字号矩阵：XS `11`、SM `12`、MD `13`、LG `14`（`design/design-tokens.json:50-83`、`packages/tokens/src/index.ts:36-41`）。
- CSS 桥（`design/tokens.css:64-67`）保留 `--text-xs: 11px`、`--text-sm: 12px`、`--text-base: 13px`、`--text-lg: 14px`；没有全局 `12.5` Token。
- `meta.platforms` 当前仅 `windows/macos/linux/web/ios/android`，没有 `pico` 或平台字号覆盖配置（`design/design-tokens.json:154-161`）。
- Android 已有局部 `12.5.sp` 使用（`DevicesScreen.kt:226`、`SettingsScreen.kt:138,423`、`WorkspaceScreen.kt:212,250,306,365`），但尚未进入 Token 真源。

**冻结规则**：

1. 11.5 与 11 继续作为跨端全局 `caption` / `telemetryMono` 及 XS `11` 的合法值；不得为了 PICO 把全局 `body` 改成 `12.5`。
2. `12.5sp` 仅允许作为 **PICO / Spatial 平台显式覆盖值**；解析优先级固定为：
   `平台显式覆盖 > 全局语义 base token > 组件 fallback`。
3. PICO 覆盖必须使用 Android/Kotlin 字体单位 `sp`；间距/圆角/控件高度使用 `dp`，不得把 `sp` 误用为布局单位。
4. PICO 平台若在后续版本接入，须新增明确覆盖清单（至少涵盖正文/辅助文案允许使用 `12.5sp` 的组件范围），并通过确定性 Token/渲染测试；当前 `meta.platforms` 未包含 `pico`，本项标为**规范冻结、实现待后续**。
5. 字号与控件高度黄金比例、三阶字重 `400/500/600` 不变；12.5sp 仅调整字号，不解除最小触控热区要求。

---

## 3. 4dp 栅格换算

**结论：无技术硬冲突；4dp 约束基础布局与间距阶梯，光学例外保留。**

- 基础间距阶梯（`design/tokens.css:77-84`）：`4/8/12/16/20/24/32/48px`，全部为 4 的倍数。
- 组件级间距含非 4 倍数光学值（`design/design-tokens.json:84-92`、`design/tokens.css:85-91`）：`6/8/12/10/14/18px`（inline icon-text、grid gap、card padding、section gap 等）。
- 控件高度与圆角也并非全部为 4 倍数：高度 `22/28/34/40/48`，圆角 `7/9/11/14/18/9999`（`design/design-tokens.json:50-98`、`design/tokens.css:94-107`）。
- 这三类都是明确的光学/可读性例外，现有公开校验器接受它们，未发现与 4dp 基础栅格相矛盾的硬约束。

**冻结规则**：

1. 4dp 栅格是**基础布局节奏与 base spacing scale** 的约束：外边距、栅格间隔、栈间距优先使用 4 的倍数。
2. 光学间距（如 inline icon-text `6dp`、card padding `14/18dp`）、控件高度矩阵、圆角矩阵为显式例外，**禁止**机械四舍五入为 4dp。
3. 单位换算：CSS 逻辑 px、Android `dp`、Desktop logical point 以 1:1 语义映射；不按 DPI/密度倍率重复乘系数。
4. 具体组件仍遵守 `design/DESIGN.md` 的组件级差异化间距；本冻结不改变现有 Token 与 `verify-tokens.mjs` 真源。

---

## 4. Phosphor Regular v2.1.1 离线矢量生成与 MIT 许可

**结论：确认现有三端离线嵌入与 MIT 声明；真实仓库没有自动图标生成器，不得虚构。**

- 版本与元数据：`design/design-tokens.json:11-28` 声明 `Phosphor Icons Regular`、版本 `2.1.1`、weight `regular`、`256×256`、允许尺寸 `12/14/16/18/19`。
- 离线嵌入：
  - Desktop `apps/aether-desk/src/fonts.rs:16-17`：`include_bytes!("../assets/fonts/Phosphor.ttf")`，注释标明 `Phosphor Icons Regular v2.1.1 (MIT)`。
  - Android `apps/android/app/src/main/res/font/phosphor.ttf` 资源字体。
  - iOS `apps/ios/AetherDesk/Resources/Phosphor.ttf` 资源字体。
- 三端已实算 TTF 一致：文件长度 `488636` bytes，SHA-256 均为 `06b91e022b7ee899a63efced879392a74f0bacbda54e4467e9f663220d173a10`。
- 许可：`THIRD_PARTY_NOTICES.txt:3-26` 已包含 v2.1.1 官方 npm 来源 URL、MIT License 与版权声明。
- 现有代码为 vendored TTF + 手写码点/渲染层（Desktop `icons.rs`、Android `PhosphorIcons.kt`、iOS `PhosphorIcons.swift`）；仓库没有已证实的自动离线图标生成脚本。

**冻结规则**：

1. 三端继续离线嵌入官方 Phosphor Icons Regular `v2.1.1` TTF；不得运行时联网拉取图标，不得替换成 Emoji/Lucide/自绘折线或其他字重。
2. 三端 TTF 必须保持同一 SHA-256；升级版本须单独变更并同步：Token 元数据、三端资源、码点表、许可证通知、确定性哈希测试。
3. MIT 许可证文本与版权声明必须随各端发行制品分发；`THIRD_PARTY_NOTICES.txt` 不得删除该条目。
4. 所谓“离线矢量生成”对当前仓库的准确含义是：官方矢量字体已离线 vendored，并由字体渲染图标；当前无自动生成器。如需后续增加生成脚本，须另立任务提供可复现来源与哈希，不在本冻结中假装已有。

---

## 5. HUD 原生 Compose 输入穿透与 Host Safety Orb 层级/隔离/锁键鼠

**结论：设计层确认；桌面三端输入注入隔离尚未完整落地：Windows 指针/按键已有 Orb 检查但 `MouseWheel` 缺失，Linux 与 macOS 的 `InputInjector` 均未接入 `point_in_local_safety_orb`。必须明确记录为平台级残余缺口，不得宣称 Windows 或全平台已完整阻断。**

**已有设计/源码约束**：

- 交互规范（`design/INTERACTION_DESIGN_SYSTEM.md:109,128,143-144,174-177`、`docs/USER_PATHS.md:95-96,104,118,147-148`）：
  - 遥测 HUD 强制 `pointer-events: none` / 不拦截远控操作。
  - Spatial/AR HUD 必须与远控窗口分层，不得拦截空间指针与手势。
  - `Host Safety Orb` 46pt 为宿主最后控制面，本地物理输入始终可达，远端输入不可点击；锁键鼠/防窥状态下也必须可本地改权/断开。
- Desktop egui：`apps/aether-desk/src/ui_panels.rs:8261-8262` 遥测 `Area` 明确 `.interactable(false)`。
- Desktop 宿主安全隔离：
  - `crates/aether-platform/src/privacy.rs:22-64` 维护 Safety Orb 物理矩形与 `4px` 安全 halo，并提供 `point_in_local_safety_orb` 作为宿主输入隔离判定函数；当前仅 Windows 注入器的指针/按键路径实际调用它，其余平台与事件见下方缺口。
  - `windows_host.rs:558-580` `inject_pointer` 拒绝 Orb 内指针移动；`583-665` `MouseButton` 拒绝 Orb 内按键。
  - `privacy.rs:978-1007` 锁键鼠 `WH_KEYBOARD_LL` 放行远端注入事件与紧急解锁组合 `Ctrl+Alt+Shift+Esc`，拦阻本地物理非修饰键；`1009-1026` 鼠标钩子始终放行 Orb 内及移动中的本地物理鼠标，避免本机被锁死。
- Android：`AetherAccessibilityService.kt:23-27,79-87` 对远端 pointer/click/scroll 命中 `safetyOrbExclusionRect`（`8f` padding）直接丢弃并重置拖动；`133-150` 是宿主远控触摸注入层；`QrAndBrandComponents.kt:557-620,768-790` 的 `HostSafetyOrbOverlay` 46dp 本机独享，通过 `boundsInWindow()` 上报 exclusion rect；`RemoteDesktopScreen.kt:321-349` 遥测浮层为非交互 pass-through，当前未消费输入。
- 平台边界：Compose/HUD/Safety Orb 只属于 AetherDesk 宿主远控 UI 与宿主输入注入执行层，**不是 OS 级输入自动化工具**；任何 OS 级输入自动化必须走 AAP，不得自建。

**已发现缺口（反证）**：

- Windows：`crates/aether-platform/src/windows_host.rs:666-729` 的 `ReliableInputEvent::MouseWheel` 分支未调用 `point_in_local_safety_orb`，尽管该事件携带 `point` 字段（由 `..` 忽略）。Windows 指针与按键路径已有检查，但不能声称已完整阻断 Orb 内滚轮注入。
- Linux：`crates/aether-platform/src/linux.rs:132-264` 的 `LinuxInputInjector` 未调用 `point_in_local_safety_orb`；其中 `inject_pointer`（`:165-179`）直接执行 `xdotool mousemove`，`MouseButton`（`:186-215`）经 `inject_pointer` 后直接 `mousedown/mouseup`，`MouseWheel`（`:216-223`）以 `..` 忽略 `point` 直接执行 `xdotool click`，`Key`（`:224-238`）直接发送键盘事件。Linux 宿主当前无法阻断 Orb 内远端指针、按键、滚轮或键盘注入。
- macOS：`crates/aether-platform/src/macos.rs:665-729` 的 `MacInputInjector` 未调用 `point_in_local_safety_orb`；其中 `inject_pointer`（`:670-675`）直接调用 `aether_mac_inject_pointer`，`MouseButton`（`:679-701`）直接调用 `aether_mac_inject_mouse_button`，`MouseWheel`（`:702-709`）以 `..` 忽略 `point` 直接调用 `aether_mac_inject_mouse_wheel`，`Key`（`:710-717`）直接调用 `aether_mac_inject_key`。macOS 宿主当前无法阻断 Orb 内远端指针、按键、滚轮或键盘注入。
- 全仓 `git grep point_in_local_safety_orb` 仅命中定义（`privacy.rs:56`）与 Windows 调用点（`privacy.rs:1017`、`windows_host.rs:563,594`），Linux 与 macOS 均无调用；Android 虽已有 `safetyOrbExclusionRect` 隔离，但桌面三端当前不能宣称已完整阻断 Orb 内远端输入。

以上缺口均作为残余必须修复项登记，本轮不改源码行为。

**冻结规则**：

1. HUD/遥测默认处于输入穿透层，不消费指针、触摸手势或键盘焦点；若必须交互，仅限显式可交互控制，并不得覆盖远控输入区域。
2. 层级从高到低：宿主本机 `Host Safety Orb` / 宿主安全隔离层 > HUD 光学展示层 > 远控画面层；远端输入在宿主注入边界执行 exclusion 检查，不能只靠 UI hit-test。
3. 锁定键鼠或防窥模式下，本地物理鼠标/触摸始终能到达并操作 Safety Orb；紧急解锁必须存在且不依赖远端自动化。
4. Compose/HUD/Safety Orb 不得创建独立的 OS 级自动化通道；OS 级自动化仅由 AAP 承担。
5. Windows `MouseWheel`、Linux 与 macOS `InputInjector` 的 Orb 隔离缺口均为已知未修复项；在补测通过前，本项结论为“规范冻结，但桌面三端 Orb 输入隔离未完成”，不得宣称 Windows 或全平台已完整阻断。

---

## 6. HITL T+1 接口、幂等、TTL、错误码与审计字段

**结论：以已冻结 T0 契约为准；当前 `main@6627c9e` 的 T+1 实现未落地，不得把规划写成已实现。**

**T0 已冻结真源（`docs/HITL_CONTRACT_T0.md`）**：

- TTL：T1/T2 `120s`；T3 `60s`；`grant_ttl_ms = 15000`（15s）。
- 队列与幂等边界：`MAX_PENDING_APPROVALS = 8` / 设备；同一任务最多 `1` 个 pending；调度 FIFO。
- 授权粒度：T2/T3 必须本机物理确认；授权模式 `approve_once`；审批期间 A2A 任务状态为 `input-required`（已在 `packages/contracts/src/agent-hub.ts` 存在同名状态）。
- `ownerPeerId` 绑定 Ed25519 `EndpointId`，仅授权所有者设备可提交裁决；伪造/重放/绕过返回 `-32011 ApprovalBypassRejected`。
- 错误码：`-32005 ApprovalRequired`、`-32006 ApprovalDenied`、`-32007 ApprovalExpired`、`-32008 AuditSinkUnavailable`、`-32009 RequestCanceledOrTimedOut`、`-32010 UpstreamOrCallbackError`（现有上游代理错误已占用）、`-32011 ApprovalBypassRejected`；既有 `-32001..-32004` 不变。
- 审计：单分片 `4 MiB` 轮转；保留 30 天或最多 8 分片（≤32 MiB）；`manifest` 记录分片索引与摘要；必须包含 `canonical_args_sha256`；T2/T3 审计不可用 fail-closed，返回 `-32008`。
- 回调：Rust/UniFFI 入站回调后台通过 `spawn_blocking`，不在 UI 线程执行。
- 保留标签：`0x1B ApprovalRequest`、`0x1C ApprovalDecision`、`0x1D ApprovalStatus/Event` 仅为 `planned_reservations`，未写入当前协议枚举。

**当前源码反证（T+1 未实现清单）**：

- `contracts/sdk-contract-snapshot.json:614-638` 明确 `planned_reservations.status = "planned_not_implemented"`，包含 `0x1B..0x1D`、`-32005..-32011` 与待实现 FFI 项。
- `crates/aether-protocol/src/tunnel.rs:21-76` 当前 `TunnelStreamKind` 仅到 `AgentArtifactFetch = 0x1A`，无 `0x1B..0x1D`。
- `crates/aether-mobile-ffi/src/agent_hub_ffi.rs:93-105` 仅有 `MobileAgentHostCallback::on_agent_rpc`，无 `on_agent_rpc_v2`；`:594` 仍硬编码 `auto_approve: true`；`:646-652` 构造 `AgentHubService` 时 `audit_logger` 为 `None`。
- `crates/aether-core/src/agent_hub/` 当前无 `approval.rs`；`audit.rs:53-66` 只有 `.jsonl.prev` 单份轮转，尚无分片上限、manifest、保留期限与 `canonical_args_sha256`。
- `agent_hub_ffi.rs:975-981` 已有 `spawn_blocking` 与 `-32010` 回调错误路径；`agent_hub/mod.rs:577-581` 已用 `-32010` 表示上游代理失败。
- 现有用户路径（`design/INTERACTION_DESIGN_SYSTEM.md:141`、`docs/USER_PATHS.md:80,106,168-177`）要求：审批按 `request_id` 幂等、过期禁用、重复点击不能重复执行、超时/断网先对账、禁止盲重发副作用。

**冻结规则**：

1. 审批请求/裁决的幂等键固定为 `request_id`；同 `request_id` 重复点击、重连重放或重试必须返回既有/最终状态，不得重复执行副作用；终态不可复用旧请求。
2. 全部 TTL、错误码、`approve_once`、`ownerPeerId`、`canonical_args_sha256`、审计 fail-closed 与 `0x1B..0x1D` 逐项对齐 `docs/HITL_CONTRACT_T0.md`；未在 T0 定稿的审批 JSON schema 不在本冻结中编造。
3. **T+1 边界（AD 本仓实现）**：`approval.rs` 状态机、`on_agent_rpc_v2`、`auto_approve=false`、`audit_logger` 注入与 fail-closed、错误码、`0x1B..0x1D` 与单测。
4. **T+2 边界（Spatial/AAP 集成）**：消费含新契约的 AAR、PICO 真机物理确认与端到端审批验收；PICO 尚未就绪，模拟器不能替代真机验收。
5. 当前 T+1 与 T+2 均未完成；下游在 T+1 交付前对 `unverified-peer` 仅允许 T0 只读安全子集，其余一律 `HARD_DENY`。

---

## 7. SDK 能力协商与升级窗口

**结论：确认现有 v1/v2 双栈与扩展/N-1 规则；未声称已有 v3。**

- ALPN 常量（`crates/aether-protocol/src/lib.rs:13-34`）：`ALPN_AETHER_V1 = "aether-desk/1"`、`ALPN_AETHER_V2 = "aether-desk/2"`、`ALPN_AETHER_TUNNEL_V1 = "aether-tunnel/1"`；`PROTOCOL_VERSION_MIN=1`、`MAX=2`、`PROTOCOL_VERSION=2`、`V1=1`。
- 传输协商：`crates/aether-core/src/negotiation.rs:85-147` 取双方范围最高交集，非法范围或不重叠报错；`iroh_backend.rs` 与 `session.rs` 在 v2 可用时协商 V2，旧端零 RTT 回退 V1，隧道走 `ALPN_AETHER_TUNNEL_V1`。
- 信封与扩展（`wire.rs:13-16,227-236`）：`CONTROL_ENVELOPE_MAGIC=[0xAE,0x01]`、`ENVELOPE_FLAG_CRITICAL=0x01`；未知 kind 带 critical 位返回 `UnsupportedCriticalControlMessage`，非 critical 返回 `SkippedUnknown`。
- 兼容边界（`control.rs:105-127,129+`）：`LEGACY_V1_SAFE_MASK` 排除新特性 `HOST_NOTICE` / `SKIPPABLE_ENVELOPE`；`ControlMessage` 既有变体不得重排、删除或改字段，只能尾部追加并保持 `wire_kind_id` 稳定。
- A2A（`crates/aether-core/src/agent_hub/a2a.rs:20-25,59-75`）：扩展 URI 固定 `urn:aetherdesk:a2a:ext:v1`，协议版本 `0.3.0`，默认 extension `required=false`；解析兼容 A2A v0.2 的 `type` 与 v0.3 的 `kind`。
- 版本策略（`docs/CONTRACT_GATES.md:28-34,56-66`、`docs/pico-spatial-sdk-contract.md:19-25,39-43`）：PATCH 保持 Kotlin/Swift/C ABI/UniFFI 二进制与源码兼容；MINOR 仅允许向后兼容的可选增量；MAJOR 或破坏性网络/ABI 变更须提前通知并保留 N-1 兼容窗口与退场日期。上述 SLA/窗口仍是提案，尚待下游正式签署，但技术冻结以现有双栈为基线。
- 快照边界：`contracts/sdk-contract-snapshot.json` 当前覆盖 ALPN、版本、控制消息顺序、feature 与 planned reservations；尚无独立 A2A 字段。本轮不修改快照，因源码真值与快照一致；如需把 A2A URI/version 入锁，应走独立契约治理 PR。

**冻结规则**：

1. 当前支持的桌面协议窗口为 `1..=2`，保持 `ALPN_AETHER_V2` 优先、`ALPN_AETHER_V1` 回退双栈；不宣称已有 v3，也不虚构已有 v3 N-1 窗口。
2. 未知控制消息遵循 critical/non-critical 分流；既有 `ControlMessage` 变体与 `wire_kind_id` 不可破坏，只能追加。
3. SDK PATCH 不破坏二进制/源码兼容；MINOR 只能追加可选兼容能力；MAJOR/破坏性变更须提前通知、保留 N-1 双栈或协议兼容窗口并写明退场日期。
4. A2A 扩展 URI 保持 `urn:aetherdesk:a2a:ext:v1`；如未来需要破坏性语义，必须提升扩展 URI 版本或使用新能力位，不得静默复用 v1。
5. 降级规则：v2 协商失败时仅回退已证明兼容的 v1；未知 critical 能力必须显式拒绝，未知 non-critical 可跳过；不得静默降级到不受支持协议。

---

## 8. AD-01 `feat/stream-reconnect` 合并与 AAR 提供顺序

**结论：PR #63 已合并，但当前 0.8.4 AAR 早于 HITL T+1，不得冒充 T+1 AAR；AAR 提供顺序固定。**

- `main@6627c9e80a33c16e87f80db86dc187a289414219` 已包含 `7fdbe5a9ab04af64ac2bbe68b7f267410db76c21`（`feat(stream): harden reconnect and adaptive media delivery (#63)`）；tag `sdk-v0.8.4-canary.26` 指向该 PR 合并提交。
- 正式 `sdk-v0.8.4` 与 `v0.8.4` 均指向 `8393dbb6f35efb5f6af06cc5bd245b595ea975ed`（`1b5734e` 之前的 v0.8.4 修复基线，不是 #63）。
- PR #63 的改动仅涉及 reconnect/transport/adaptive media 与相关桌面/SDK 适配（`desktop_session.rs`、`reconnect.rs`、`adaptive.rs`、`iroh_backend.rs`、`session.rs` 等），不含 `approval.rs`、`agent_hub_ffi.rs`、`tunnel.rs` 或 HITL 新契约。
- 当前 SDK 版本基线仍为 `0.8.4`（`apps/android/aether-client-sdk/build.gradle.kts:9`、`docs/pico-spatial-sdk-contract.md:19-25`），HITL T+1 在文档与快照中均标为规划未实现。
- 发布流水线（`.github/workflows/sdk-release.yml`）要求 `sdk-v*` tag 与仓库版本一致、tag peeled SHA 匹配、相对 main `behind_by=0`，产出 `AetherClientSDK-<tag>-android-arm64.aar`、`SHA256SUMS.txt` 与 attestation，并创建独立 SDK Release。

**冻结顺序**：

1. **现有 v0.8.4 基线 AAR**：来自正式 `sdk-v0.8.4` / `v0.8.4` 制品，仅包含 v0.8.4 能力；明确不含 HITL T+1 新契约。
2. **HITL T+1 AAR**：AD 完成 `approval.rs`、`on_agent_rpc_v2`、`auto_approve=false`、`audit_logger` fail-closed、`0x1B..0x1D` 与单测后，以独立新版本号/独立 `sdk-v*` tag 构建发布，附 SHA-256、新版本号和变更摘要；不得复用或重贴 0.8.4 标签。
3. **T+2 联调**：Spatial/AAP 先消费明确的新版本 AAR，完成真实 PICO 物理确认、后台回调和端到端审批验收；PICO 真机未就绪前只能标为未验证。

**禁止项**：不得把 `sdk-v0.8.4` 或未含新契约的 AAR 标为 T+1 AAR；不得用 canary/旧 tag 冒充 T+1；不得跳过版本与 SHA-256 核对。

---

## 9. 治理文件处理说明

- 本次不修改 `contracts/sdk-contract-snapshot.json`、`contracts/design-system.lock.json`、`design/design-tokens.json`、`design/tokens.css`、`packages/tokens/src/index.ts`、`scripts/verify_sdk_contracts.py`、`scripts/verify_design_system_contracts.py` 或 `packages/tokens/scripts/verify-tokens.mjs`。
- 理由：上述文件当前与源码真值一致；本任务是核对与冻结决策，不改变公开 API、Token 值或版本，不应为新增文档制造无依据的契约快照漂移。
- 新增确定性测试 `scripts/tests/test_spatial_wp00_contracts.py` 固化本冻结的核心事实与缺口，防止后续实现漂移后文档仍虚假声称完整。

---

## 10. 验证记录

以上验证均在 Windows 本地工作区 `C:\Users\lc5102a\orca\workspaces\aether-desk\wp00-freeze`、分支 `feat/wp00-freeze`、基线 `main@6627c9e8` 上实际运行，未并行运行重型构建。以下退出码均为实际进程退出码：

| 命令 | 退出码 | 结果摘要 |
| --- | --- | --- |
| `python -B -m unittest scripts.tests.test_spatial_wp00_contracts -v` | `0` | 9 项通过；固化八项文档与当前源码/Token/快照/标签事实，含 Windows `MouseWheel` 及 Linux/macOS `InputInjector` 缺口断言、Token 行号断言 |
| `python -B scripts/verify.py --static-only` | `0` | 静态边界检查通过，0 violations |
| `python -B scripts/verify_sdk_contracts.py --check` | `0` | SDK 0.8.4、ALPN、控制变体、隧道标签、C ABI 与 FFI 与快照一致 |
| `python -B scripts/verify_design_system_contracts.py --check` | `0` | 设计系统 schema 2.0.0、edition `final-aetherdesk-v2`、16 个文件通过 |
| `node packages/tokens/scripts/verify-tokens.mjs` | `0` | Token 真源、OpenDesign 镜像、CSS/TS 桥同步 |
| `node scripts/verify-ux-docs.mjs` | `0` | 用户路径、交互设计系统、SDK 契约摘要通过；保留既有 16:10 与 16:9.5 文档提示（非本次引入） |
| `python -B -m unittest discover -s scripts/tests -p "test_*contracts.py" -v` | `0` | 29 项契约 unittest 全部通过 |

**验证边界**：本轮不改源码及已同步的契约锁，因此未运行 cargo/Gradle 重型构建、Android/iOS 真机或模拟器测试、AAR 构建与签名验收、Host 启动及 PICO/Spatial/AAP 运行态联调。上述项目均属于后续实现或 T+2 验收范围，本冻结不作已验证声明；同时遵循本机低内存约束，未并行启动重型构建。
