# AetherDesk OKR-M4 跨端 E2E 矩阵与可完成性基线

本文档对应 GOAL-OKR-01 里程碑 4（OKR-M4），覆盖 KR 1.1（跨端核心串流主路径可验收）、KR 1.2（PC 高频极简/低频下沉/清爽布局）与 KR 1.3（移动端与 PICO 全用户路径简化与可完成性）。

矩阵与 Harness 的目标不是生成“看起来通过”的演示数据，而是把每项用户任务放到明确平台、网络与真机/真实进程条件下，统一记录 `pass` / `fail` / `blocked` / `unavailable`、失败阶段、重试次数、耗时、commit SHA、OS/设备/网络和日志/制品路径。未在真机或真实进程上执行的组合必须保持 blocked/unavailable，并给出可复核原因。

本轮 M4 验收范围严格限定为**基线矩阵与静态源码审计**：矩阵可解析/可展开、证据完整性与 blocked 语义可复现、PC UX 入口可静态核对。真实运行时 E2E、Android/PICO 真机、Spatial Workbench 联调、PC 运行时启动与冒烟均作为阻塞项保留，不计入本轮通过。

与 AD-02、M2 的接口边界：路径分层（L0–L3）与 PC/移动/Spatial 交互约束来自 AD-02 的 `docs/USER_PATHS.md` 与 `design/INTERACTION_DESIGN_SYSTEM.md`，契约门禁/SDK/Design System 约束来自 M2 的 `docs/CONTRACT_GATES.md`。这三份文档位于相邻 worktree，尚未合并到当前 `okr-e2e-matrix` 基线分支，因此通过 `scripts/e2e/external-references.json` 登记来源 worktree、分支、路径、期望 SHA-256 与必需字段，并由 `check-external-refs.mjs` 只读校验；存在且匹配时仅标记为 `external/unmerged` 并保持 blocked，不视为已合并验证或 M4 验收，缺失/不匹配时 fail-closed。本文不重复复制其正文。

## 1. 交付物

| 路径 | 作用 |
| --- | --- |
| `scripts/e2e/matrix.json` | 14 项主任务、7 平台支持等级、网络组合与必需证据定义（`aetherdesk.e2e-matrix/v1`）。 |
| `scripts/e2e/run-e2e-matrix.mjs` | 读取矩阵和可选真实结果，展开平台/网络组合并生成 JSON/Markdown 报告。 |
| `scripts/e2e/lib/e2e-core.mjs` | 矩阵校验、结果归一化、证据完整性校验、blocked 语义、汇总与 CLI。 |
| `scripts/e2e/collect-mobile.mjs` | Android/ADB 真机与构建物就绪度采集；只输出 readiness，不伪造 E2E pass。 |
| `scripts/e2e/collect-pico.mjs` | PICO 设备、Spatial Workbench、AAR 与 runner 前提采集；只输出 readiness。 |
| `scripts/e2e/audit-pc-ux.mjs` | 对 `apps/web-desktop` 与 `packages/ui-shared` 的只读 PC UX 静态审计。 |
| `scripts/e2e/e2e.test.mjs` | 矩阵解析、证据完整性、blocked/unavailable、反伪造与汇总计算的确定性测试。 |
| `scripts/e2e/lib/collectors.mjs` | ADB 解析、物理设备去重、Android/PICO 前提探测。 |
| `scripts/e2e/lib/pc-ux-audit.mjs` | PC 高频路径、低频入口、安全提示与 UX contract 草案检查。 |
| `scripts/e2e/external-references.json` | 跨 worktree 外部引用清单：来源 worktree、分支、期望路径、SHA-256、必需字段与角色。 |
| `scripts/e2e/lib/external-refs.mjs` | 外部引用解析与校验：只读 git 元数据/文档，区分 `external/unmerged`、缺失、不匹配与不可读。 |
| `scripts/e2e/check-external-refs.mjs` | 外部引用联合校验 CLI；默认对未合并引用 fail-closed，`--allow-unmerged` 仅允许存在且匹配的未合并引用返回 0。 |

## 2. 用户路径任务矩阵

### 2.1 主任务（14 项，10 项 P0）

| ID | 优先级 | 层级 | 任务与现有入口 | 必需证据 |
| --- | --- | --- | --- | --- |
| `pair-invite` | P0 | L0 | 配对/邀请：PC TitleBar QR、Workbench 添加设备、`PairDeviceModal`；Mobile 扫码/配对 sheet；Android/iOS Devices 导入。 | `invite_uri`, `pairing_ack` |
| `connect-handshake` | P0 | L0 | 连接：Workbench/Mobile Hero/Devices/`connectSlot` 经真实 QUIC/P2P 或中继握手建立受控会话。 | `quic_handshake_log`, `peer_endpoint_id` |
| `open-stream-first-frame` | P0 | L0 | 开流/首帧：PC canvas、Mobile `NativeVideoCanvas`、Android `MediaCodec/SurfaceView`、iOS `VideoToolbox`、PICO `AetherStreamSlot` 解码首个 IDR 帧。 | `first_idr_frame`, `decoder_stats` |
| `multiscreen-switch` | P1 | L1 | 多屏切换：PC 顶栏屏 tabs/极简微点、Mobile 多屏 tabs、Android/iOS 控制中心、PICO 多槽位。 | `display_list`, `display_switch_ack` |
| `keyboard-input` | P0 | L0 | 键盘输入：PC `bindViewerInput/KeyboardEvent`、Mobile 远程文本/快捷条、Android `KeyToHidMapper`、iOS 控制岛、PICO 空间/蓝牙键盘 HID。 | `hid_report`, `remote_text_ack` |
| `pointer-touch-input` | P0 | L0 | 鼠标/触控输入：PC 鼠标滚轮、Mobile trackpad/direct、Android/iOS 触控板/直触、PICO `mapViewportPoint` 与 pointer/mouse API。 | `pointer_event`, `remote_cursor_ack` |
| `clipboard-sync` | P0 | L1 | 剪贴板：PC 控制中心/DeviceInspector、Mobile 控制中心、Android/iOS 发送文本、PICO `clipboardEvents/sendText` 双向同步边界。 | `clipboard_payload_hash`, `remote_clipboard_ack` |
| `file-transfer` | P0 | L1 | 文件传输：Android `WorkspaceScreen` / iOS `WorkspaceView` 文件管理；PC Workspace 当前仅能力卡，CLI `aether-tunnel push/pull`。 | `transfer_manifest`, `sha256_digest` |
| `pty-terminal` | P1 | L1 | PTY 终端：Android/iOS Workspace 终端；PC Workspace 当前仅能力卡；CLI `aether-tunnel shell`。 | `pty_session_log`, `shell_prompt` |
| `port-forward-socks5` | P1 | L2 | 端口转发：Android/iOS Workspace 端口转发；PC Workspace 仅能力卡；CLI `aether-tunnel forward -L/-R` 与真实 TCP 回声。 | `tunnel_forward_log`, `tcp_echo_receipt` |
| `disconnect-reconnect` | P0 | L1 | 断线重连：PC/Mobile 会话状态与 Rust 传输、Android/iOS 会话状态、PICO slot reconnect；真实网络切换脚本。 | `network_switch_log`, `reconnect_receipt` |
| `security-view-only` | P0 | L3 | 安全边界：PC 控制中心/DeviceInspector 只读与防窥、`SafetyOrb`；Mobile 控制中心；Android/iOS 控制中心；Host 白名单。 | `read_only_enforcement_log`, `privacy_ack` |
| `secure-disconnect` | P0 | L0 | 安全断开：PC 顶栏退出/返回工作台、`SafetyOrb` 强制断开；Mobile 挂起返回/断开；Android/iOS 控制中心断开；PICO `closeSlot/closeAll/close`。 | `disconnect_receipt`, `session_cleanup_log` |
| `pico-multislot-hotswitch` | P1 | L1 | PICO 多窗口：命名槽位、Surface 热切、输入映射、转屏与断连；`aether-client-sdk` 与 spatial-workbench `WindowContainer`。 | `slot_ids`, `surface_reroute_receipt`, `hid_map_log`, `disconnect_receipt` |

### 2.2 平台支持策略与组合数量

矩阵按“任务 × 平台 × 网络模式”展开，共 205 个组合，其中 P0 组合 147 个。平台支持等级是能力声明，不等于 E2E 通过；每个组合仍必须有真实执行证据才能计为 pass。

| 平台 | 支持等级 | 组合数 | 支持/实验/不支持任务数 | 当前边界 |
| --- | --- | ---: | --- | --- |
| Windows | supported | 29 | 10 / 3 / 1 | 主要桌面 Viewer/Host 路径（Windows x86_64）；证据必须记录真实进程与 OS 构建。 |
| macOS | supported | 29 | 10 / 3 / 1 | Apple Silicon Host/Viewer 主路径；屏幕录制与辅助功能权限是 Host 前提。 |
| Linux | experimental | 29 | 0 / 13 / 1 | 扩展路径；README 记录缺少实时 Linux Host 桌面捕获，X11 输入依赖 `xdotool`，原生 Wayland 输入不可用。 |
| Android | experimental（矩阵多数任务标 supported） | 30 | 13 / 1 / 0 | arm64 Compose Viewer/Host；屏幕捕获需系统同意 + 前台服务，远程触摸/导航需 Accessibility。 |
| iOS | experimental | 29 | 0 / 13 / 1 | SwiftUI 源码构建；CI 仅验证未签名 arm64 device build，签名、provisioning 与真机安装未验证。 |
| Web | unsupported | 29 | 0 / 0 / 14 | 非 Tauri 运行时为 demo bridge/静态壳，`WorkspaceView` 仅能力卡，不能证明真实协议、视频或输入链路。 |
| PICO | experimental | 30 | 0 / 11 / 3 | 需要 PICO OS 6、Spatial Workbench 宿主、`aether-client-sdk` 0.8.4 AAR 与真实头显输入/Surface 验证。 |

网络模式枚举为 `direct_p2p`、`relay_fallback`、`network_switch`、`offline`、`reconnect`；不同任务按矩阵中的 `networks` 展开，不能把单一路径的通过外推到其他网络模式。

## 3. Harness 架构与 JSON 契约

### 3.1 执行流

1. `run-e2e-matrix.mjs` 读取 `matrix.json`，校验 schema、任务唯一性、优先级、平台支持等级、网络枚举和必需证据字段。
2. 将每个任务展开为 `task::platform::network` 的 case；缺少结果记录的 case 一律生成 `blocked`，原因包含平台/环境缺口。
3. 若通过 `--results` 提供真实运行结果，按 `case_id` 合并，并逐条执行证据校验。
4. 生成 `aetherdesk.e2e-report/v1` JSON 与 Markdown；默认只要存在 `fail`、`blocked` 或 `unavailable` 即非零退出。

### 3.2 `aetherdesk.e2e-matrix/v1`

顶层包含 `schema`、`version`、`generated_for`、`description`、`platform_policy`、`tasks`。每个 task 包含 `id`、`title`、`priority`（`P0`/`P1`）、`layer`（`L0`–`L3`）、`entry`、`expected`、`evidence_required` 与 `platforms`；每个平台的配置包含 `support`（`supported`/`experimental`/`unverified`/`unsupported`）、`note` 与 `networks`。

### 3.3 `aetherdesk.e2e-report/v1`

顶层字段：

- `schema`、`generated_at`、`commit_sha`、`environment`（`platform`/`version`/`arch`）。
- `matrix_errors`：矩阵校验错误；非空时 runner 退出码为 2。
- `results`：每个平台/网络组合一条记录。
- `summary`：`total_cases`、`executed_cases`、`counts`（`pass`/`fail`/`blocked`/`unavailable`）、`pass_rate_all`、`pass_rate_executed`、`p0_failures`、`p0_blocked`、`p0_unavailable`、`p0_pass`、`p0_total`、`evidence_completeness_rate`、`evidence_complete_cases`、`total_retries`、`total_duration_ms`、`task_count`、`p0_task_count`。

单条结果记录字段：

- 身份与状态：`case_id`、`task_id`、`title`、`priority`、`layer`、`platform`、`support`、`network`、`status`。
- 执行元数据：`failure_stage`、`retries`、`duration_ms`、`commit_sha`、`os`（`platform`/`version`/`arch`）、`device`（`name`/`model`/`serial`）、`network_detail`、`execution_mode`（`real_process`/`real_protocol`/`real_input_chain`）。
- 证据与诊断：`evidence_complete`、`evidence_missing`、`reason`、`logs`、`artifacts`、`errors`、`warnings`。

失败阶段枚举为 `environment`、`pairing`、`handshake`、`first_frame`、`input`、`clipboard`、`file_transfer`、`reconnect`、`disconnect`、`evidence_validation`。

### 3.4 Collector 与 PC UX 契约

- `collect-mobile.mjs` 输出 `aetherdesk.mobile-collector/v1`：ADB 路径/设备原始记录、物理序列号去重后的 `unique_online_devices`、`duplicate_transports`、APK/AAR 构建状态、`e2e_status`、`reason`、`blockers`。它只报告 readiness，不将设备在线写成 E2E pass。
- `collect-pico.mjs` 输出 `aetherdesk.pico-collector/v1`：`adb.pico_devices`、`environment.PICO_DEVICE_SERIAL_set`、`environment.SPATIAL_WORKBENCH_PATH_set`、`environment.spatial_workbench_exists`、`artifacts.aar_built`、`prerequisites`、`e2e_status`、`reason`、`blockers`。
- `audit-pc-ux.mjs` 输出 `aetherdesk.pc-ux-audit/v1`：`source_mode: "static_source_audit"`、`runtime_executed: false`、14 项 checks、`summary`、`high_frequency_tasks`、`simplification_recommendations`、`ux_contract_draft`。静态源码检查不能替代 PC 真实进程启动或自动化冒烟。

### 3.5 跨 worktree 外部引用契约

`external-references.json` 使用 schema `aetherdesk.e2e-external-references/v1`，每个引用记录 `id`、`owner`、`title`、`worktree`、`branch`、`path`、`expected_sha256`、`required_fields` 与 `role`。`check-external-refs.mjs` 输出 `aetherdesk.e2e-external-reference-report/v1`，按以下规则处理：

1. 只读解析相邻 worktree 的 `.git` 指针、`commondir`、`HEAD`、分支引用与目标文档；不写入、不修改相邻 worktree。
2. 当文档存在且分支、SHA-256、全部必需字段一致时，状态为 `external_unmerged_present_verified`，`availability: "external/unmerged"`、`verified: true`，但 `external_only: true`、`merged_into_baseline: false`、`counts_as_m4_acceptance: false`、`blocked: true`。它只证明外部快照可解析且匹配，不代表已合并到基线。
3. 当文档或 worktree 缺失时，状态为 `external_unmerged_missing`，`verified: false`、`blocked: true`；当分支、哈希或必需字段不匹配时为 `external_unmerged_mismatch`；读取失败时为 `external_unmerged_unreadable`。后两类同样 fail-closed。
4. 即使传入 `--allow-unmerged`，仅允许“存在且匹配”的未合并引用返回 0；任何缺失、不匹配或不可读仍返回 1。默认不带该参数时，只要存在未合并引用即返回 1；清单/参数错误返回 2。

当前登记的三项外部引用（均位于相邻 worktree 的暂存/未合并状态，当前基线分支不可直接解析）：

| ID | 来源 | 分支 / worktree | 期望路径 | 期望 SHA-256 前缀 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `ad02-user-paths` | AD-02 | `5102a/ad-02-ux-ds` / `ad-02-ux-ds` | `docs/USER_PATHS.md` | `7e7fed6b66b0` | `external/unmerged`，存在且匹配，仍 blocked |
| `ad02-interaction-design-system` | AD-02 | `5102a/ad-02-ux-ds` / `ad-02-ux-ds` | `design/INTERACTION_DESIGN_SYSTEM.md` | `5a14607b42e0` | `external/unmerged`，存在且匹配，仍 blocked |
| `m2-contract-gates` | M2 | `5102a/okr-contract-gates` / `okr-contract-gates` | `docs/CONTRACT_GATES.md` | `ed8e017d6b17` | `external/unmerged`，存在且匹配，仍 blocked |

这三项引用的完整哈希与必需字段以 `scripts/e2e/external-references.json` 为准。待相关分支合并进基线后，应重新运行 `check-external-refs.mjs` 并更新/移除外部引用登记，再执行联合校验；在此之前 `counts_as_m4_acceptance` 始终为 `false`。

### 3.6 命令与退出码

| 命令 | 退出码语义 |
| --- | --- |
| `node scripts/e2e/run-e2e-matrix.mjs --json` | `0`：无 fail/blocked/unavailable（或使用 `--allow-blocked`）；`1`：存在 fail、blocked 或 unavailable；`2`：矩阵/参数错误。 |
| `node scripts/e2e/run-e2e-matrix.mjs --results <real-results.json> --out <report.json> --markdown <report.md>` | 同上；`--require-pass` 要求所有 case 为 pass。 |
| `node scripts/e2e/collect-mobile.mjs --json` | `0`：采集到可执行 readiness；`1`：blocked/缺前提。 |
| `node scripts/e2e/collect-pico.mjs --json` | `0`：PICO readiness 完整；`1`：unavailable/blocked。 |
| `node scripts/e2e/audit-pc-ux.mjs --json` | `0`：静态源码检查无 fail；`1`：有检查失败；`2`：参数错误。 |
| `node scripts/e2e/check-external-refs.mjs --json` | `1`：存在未合并/缺失/不匹配外部引用（当前三份未合并文档默认 fail-closed）；`2`：清单或参数错误。 |
| `node scripts/e2e/check-external-refs.mjs --json --allow-unmerged` | `0`：全部外部引用存在且分支/哈希/字段匹配，但仍标记为 `external/unmerged` 且不计 M4 验收；`1`：任一缺失/不匹配/不可读；`2`：清单或参数错误。 |
| `node --test scripts/e2e/e2e.test.mjs` | `0`：全部确定性测试通过。 |

## 4. 准入规则与禁止伪造规则

只有同时满足以下条件的结果才可计为 `pass`：

1. 真实执行模式明确为 `real_process`、`real_protocol` 或 `real_input_chain` 之一，并且执行对象是真实进程、真实协议握手或真实输入链路。
2. 记录 `commit_sha`、OS 平台、设备标识（名称/型号/序列号至少一项）和网络模式；不得用空值或矩阵默认值掩盖环境缺失。
3. 至少存在一条非空且可读的日志路径和一条非空且可读的制品路径；路径必须在运行时真实存在。
4. `evidence` 覆盖该任务在矩阵中声明的全部 `evidence_required`；证据缺失、路径不存在、空文件或读取失败都会把 `pass` 降级为 `fail`（`failure_stage` 记为 `evidence_validation`）。
5. `mock`、`simulated`、`demo_bridge` 任一为真时，结果禁止计为 `pass`，并记录错误；纯 Web demo bridge、静态截图/渲染、单元测试、仅设备在线探测、仅编译成功或人工口述均不能替代真实 E2E。

其他规则：

- `blocked` 与 `unavailable` 必须给出非空 `reason`，且永远不能计为 pass；runner 默认遇到任一此类结果返回退出码 1。
- 缺少设备、构建物、第二对端、权限、网络条件或 runner 时，输出 blocked/unavailable 并保留具体 blocker；不得用 mock 或合成结果填满通过率。
- `p0_failures` 只统计已执行且失败的 P0 case；P0 是否通过必须同时查看 `p0_pass` 与 `p0_total`，不能把 `p0_failures=0` 解读为 P0 已通过。

## 5. 当前实测与未验证边界

### 5.1 本机环境

- 工作树：`okr-e2e-matrix`，分支 `5102a/okr-e2e-matrix`，基线 `main@1b5734ec87bc820f2216d40f36cb4f1a395292f9`。
- 本机环境：Windows x64（`win32`），Node `v24.19.0`，Python `3.12.10`，Cargo `1.100.1`；当前 worktree 没有 `node_modules`。
- 未执行 Web/Tauri 前端构建与 Vitest，因为缺少本地依赖且本轮未联网安装依赖；不得将静态源码审计记为运行时通过。

### 5.2 矩阵首版执行结果

`node scripts/e2e/run-e2e-matrix.mjs --json` 的真实退出码为 `1`，结果如下：

| 指标 | 实测值 |
| --- | ---: |
| 主任务数 / P0 任务数 | 14 / 10 |
| 展开组合数 | 205 |
| 已执行组合数 | 0 |
| `pass` / `fail` / `blocked` / `unavailable` | 0 / 0 / 205 / 0 |
| 总通过率 / 已执行通过率 | 0% / 0% |
| P0 组合总数 | 147 |
| P0 pass / fail / blocked / unavailable | 0 / 0 / 147 / 0 |
| 证据完整 case 数 / 完整率 | 0 / 205（0%） |

结论：首版没有真实 E2E 通过证据。`p0_failures=0` 仅表示没有已执行且失败的 P0 用例，不代表 P0 通过；当前 147 个 P0 组合全部 blocked，原因是尚未具备对应平台真实运行、第二对端、构建物与 runner 条件。

### 5.3 PC 可完成性与高频极简静态审计

`node scripts/e2e/audit-pc-ux.mjs --json` 的真实退出码为 `0`，14 项静态源码检查全部通过（14/14），但 `source_mode` 为 `static_source_audit` 且 `runtime_executed` 为 `false`。因此这是“源码入口与契约符合性”证据，不是 PC 应用启动、真实窗口交互或真实串流证据。

四项高频任务的首屏路径审计：

| 高频任务 | 当前步骤 | 首屏主操作数 | 低频入口与下沉情况 |
| --- | --- | ---: | --- |
| 添加/配对设备 | 打开应用 → 点击「添加设备」或标题栏扫码 → 复制/导入 `aether://connect` 链接并确认 | 2 | 二维码与邀请链接在 `PairDeviceModal`；高级网络/权限在 Settings。 |
| 连接并开始远控 | 工作台选中设备 → 点击「全屏远控/继续远控」→ 进入 `ImmersiveRemoteView` 等待首帧 IDR | 2 | 画质、帧率、剪贴板、防窥等下沉到顶栏控制中心或右侧 Inspector。 |
| 调整会话覆写 | 远控顶栏打开控制中心 → 修改防窥/只读/音频/剪贴板/画质/帧率/遥测 → 关闭并保存到本机设备覆写 | 1 | 低频诊断/隧道工具位于 `Settings -> 诊断与隧道工具`，不进入首屏主操作。 |
| 安全断开或强制断开 | 远控顶栏点击「退出」→ 或打开 46pt 安全小浮窗点击「本机强制断开远控」→ 核对会话返回工作台 | 1 | 强制断开保留在 `SafetyOrbModal`，作为破坏性操作需可见确认/关闭。 |

路径简化建议：

1. Web Workspace 能力卡明确标注「原生端可用 / Web 仅预览」，避免把预览入口误读为可执行文件/PTY 功能。
2. 统一「单机覆写」「仅本次会话」与「恢复默认」的术语和保存范围提示，减少设置页与 Inspector 的语义分叉。
3. 为扫码、连接、退出、防窥、只读和强制断开保留稳定快捷键与 `aria-label`，确保键盘可达。
4. 低频诊断/隧道工具继续收敛在 `Settings -> 诊断与隧道工具` 与控制中心二级层，不增加首屏主按钮。

可自动校验的 UX contract 草案（由 `audit-pc-ux.mjs` 输出 `ux_contract_draft`）：

- `l0_max_steps: 3`，`first_screen_primary_cta_max: 2`，`low_frequency_max_depth: 2`。
- 破坏性操作必须有确认与取消；关键图标/开关/警报必须有 `aria-label` 或 `role=alert`。
- 实时遥测面板必须使用 `pointer-events-none`；控制端覆写不得修改 Host 默认配置。
- demo bridge 不得计为 E2E pass；必需可见安全文案包括 `防窥黑屏`、`只读观察模式`、`本机强制断开远控`、`46pt`。

PC 运行时验证边界：本机缺少 `node_modules` 与真实桌面 E2E runner，未执行 Web/Tauri 构建、Vitest 或真实桌面进程冒烟；因此 PC 运行时任务均保持 blocked/unverified，需在具备依赖、真实 Tauri/egui 进程与第二对端后补跑。

### 5.4 Android 真机采集结果

`node scripts/e2e/collect-mobile.mjs --json --out <mobile.json>` 的真实退出码为 `1`，`e2e_status: blocked`：

- ADB 可用：`C:\Users\lc5102a\AppData\Local\Android\Sdk\platform-tools\adb.exe`。
- 原始两条 ADB 记录（无线 IP 传输与 mDNS TLS 传输）经 `ro.serialno` 解析后属于同一台物理设备：`adb.unique_online_devices: 1`，`adb.duplicate_transports: 1`，`adb.identity_resolution_failures: []`。
- APK 与 SDK AAR 均未构建。
- blockers：`android_apk_not_built`、`android_sdk_aar_not_built`、`single_device_only_no_second_peer`。

这说明 ADB 与单台 Pixel 8a 设备可见，但不足以构成真实双端串流或输入验收；未执行任何 Android E2E pass。

### 5.5 PICO 采集结果

`node scripts/e2e/collect-pico.mjs --json --out <pico.json>` 的真实退出码为 `1`，`e2e_status: unavailable`：

- `adb.pico_devices: []`；`environment.PICO_DEVICE_SERIAL_set: false`；`environment.SPATIAL_WORKBENCH_PATH_set: false`；`environment.spatial_workbench_exists: false`。
- `artifacts.aar_built: false`，`prerequisites` 中多槽位/Surface 热切/输入映射/转屏/断连探针均为 `false`。
- blockers：`no_pico_device`、`spatial_workbench_host_missing`、`aether_client_sdk_aar_not_built`、`pico_slot_surface_runner_not_configured`。

既有接口文档差异：`docs/pico-spatial-sdk-contract.md` 仍写 SDK `0.5.1`，而当前源码/构建配置对应 `0.8.4`；后续真机 runner 应以实际 AAR 版本与 SDK 源码 API（`AetherMultiWindowClient`、`AetherStreamSlot`、`rerouteSlotSurface` 等）核对，并在文档修订时消除版本漂移。

### 5.6 确定性测试

`node --test scripts/e2e/e2e.test.mjs` 用于验证：矩阵解析与展开、证据完整性校验、mock/simulated/demo bridge 拒绝、blocked/unavailable 语义、非零退出码、汇总计算、ADB 去重、PC UX 静态审计契约，以及跨 worktree 外部引用的存在/缺失/哈希/必需字段/分支不匹配与非法清单语义（`external/unmerged` 仍 blocked、默认 fail-closed、`--allow-unmerged` 不放行缺失或不匹配）。最终测试结果见验收回执。

## 6. 真机测试矩阵与运行前提

### 6.1 Android

运行前提：

- 至少两台真实 Android 设备，或一台 Android 设备加真实 Host 对端（覆盖 Viewer/Host 两个角色）。
- 已构建并签名可安装的 debug/release APK，以及 `aether-client-sdk` AAR；记录构建 commit、APK/AAR 摘要与包版本。
- 系统屏幕捕获同意、前台服务、Accessibility 授权；网络同时覆盖 `direct_p2p`、`relay_fallback`、`network_switch`、`offline`、`reconnect`。
- 真机验证配对/扫码、连接握手、首帧 IDR、键鼠/触控、剪贴板、文件传输 SHA-256、断线重连、只读/防窥、安全断开与资源清理。

当前状态：blocked；先解决 APK/AAR 未构建与第二对端缺失，再运行真实 Android runner。

### 6.2 iOS

运行前提：

- macOS/Xcode 构建环境、Apple 开发者签名与 provisioning、至少一台真实 arm64 iOS 设备及第二对端。
- 屏幕录制/辅助功能或系统对应权限、真实网络条件与可复核的崩溃/系统日志。
- 验证 QR/导入、连接、首帧、输入、剪贴板、文件传输、重连、只读/防窥与安全断开。

当前状态：unverified/blocked；仓库 CI 仅验证未签名 arm64 device build，不等同于真机可安装或 E2E 通过。

### 6.3 PICO

运行前提：

- PICO OS 6 真机、`PICO_DEVICE_SERIAL`（或 ADB 可识别的 PICO 设备）、可运行的 Spatial Workbench 宿主与 `aether-client-sdk` 0.8.4 AAR。
- 多窗口宿主（`WindowContainer`）与真实槽位 runner：验证命名槽位、`connectSlot`、`rerouteSlotSurface` 热切、输入映射（USB HID Usage Page `0x07`）、转屏、断连、`closeSlot/closeAll/close` 与 Surface 清理。
- 第二真实对端与网络切换条件；采集 Surface 生命周期、HID 映射、转屏与断连回执。

当前状态：unavailable；缺设备、宿主、AAR 与 runner。

### 6.4 Windows / macOS / Linux 桌面与 Web

- Windows/macOS：需要真实 Tauri 或 egui 桌面进程、第二真实对端、屏幕录制/辅助功能权限（macOS Host），并记录真实窗口尺寸、设备/OS、输入事件与日志/制品。
- Linux：需区分 X11 与原生 Wayland；X11 输入依赖 `xdotool`，原生 Wayland 输入不可用，Host 实时桌面捕获仍缺实现，相关任务保持 blocked/experimental。
- Web：非 Tauri 运行时仅 demo bridge，所有 Web 任务在矩阵中标为 unsupported；不得把浏览器页面渲染或能力卡点击写成真实串流 pass。

## 7. 后续条件与遗留风险

1. 等待 AD-02 的 `docs/USER_PATHS.md`、`design/INTERACTION_DESIGN_SYSTEM.md` 与 M2 的 `docs/CONTRACT_GATES.md` 合并进基线，再重跑外部引用联合校验并确认字段/哈希与接口约定一致；当前 `external/unmerged` 结果不计为已验证或 M4 验收。
2. 先在具备 `node_modules` 的环境运行 Web/Tauri 构建、Vitest 与真实桌面进程冒烟，补齐 PC 运行时证据；静态 14/14 不能替代运行时通过率。
3. 构建 Android APK 与 `aether-client-sdk` AAR，接入第二台 Android 或真实 Host 对端后执行 Android 真机 runner；在此之前保持 `e2e_status: blocked`。
4. 准备 PICO OS 6 设备、Spatial Workbench、0.8.4 AAR 与多槽位/Surface runner，并修正 SDK 契约文档版本差异；在此之前保持 `unavailable`。
5. 建立 iOS 签名/provisioning 与真机流水线，避免把 CI 未签名构建误报为真机可运行。
6. 为每个平台补充真实结果采集器输出到 `aetherdesk.e2e-report/v1` 的适配器，并将日志、截图、录屏、HID/协议/首帧/校验摘要保存为可追溯制品；所有缺证 case 保持 blocked/fail，不使用 mock 填充通过率。
