# AetherDesk OKR-M4 跨端 E2E 矩阵与可完成性基线

本文档对应 GOAL-OKR-01 里程碑 4（OKR-M4），覆盖 KR 1.1（跨端核心串流主路径可验收）、KR 1.2（PC 高频极简/低频下沉/清爽布局）与 KR 1.3（移动端与 PICO 全用户路径简化与可完成性）。

矩阵与 Harness 的目标不是生成“看起来通过”的演示数据，而是把每项用户任务放到明确平台、网络与真机/真实进程条件下，统一记录 `pass` / `fail` / `blocked` / `unavailable`、失败阶段、重试次数、耗时、commit SHA、OS/设备/网络和日志/制品路径。未在真机或真实进程上执行的组合必须保持 blocked/unavailable，并给出可复核原因。

> **口径同步（2027-01-02）**：本矩阵只覆盖多端远控 E2E（14 项主任务、205 个组合），与 [ADR-0001](adr-0001-agent-channel-boundary.md) 一致，AetherDesk Agent 能力仅做标准化跨设备 Agent 通道（发现、目录、送达、回执、审批票据）。`docs/AD-MAINLINE-20261220.md` 的 38 项登记验收中，SESSION-01..05 与 TASK-01..05 共 10 项已降级并移出主线（仅保留跨设备只读查找 + 审批转发），主线剩 28 项（DESK 5 + UX 5 + SDK 4 + NET 5 + POWER 4 + HUB 5）；本矩阵不新增、不重排任何组合，既有 205 组合与历史证据保持不变。

本轮 M4 在基线矩阵与静态源码审计之外，补充了**项目内可解的真实运行时验证**：Windows 本机真实 host→viewer loopback 冒烟通过 5/5 帧；Web/Vitest 5 个文件、19 项测试通过；Android 0.8.4 Debug APK 与 SDK Release AAR 构建成功并完成版本、16 KB 对齐与 Maven 摘要校验。Android 真机更新安装因签名冲突失败，PICO 真机/Spatial Workbench/runner、其余桌面与 iOS 真机条件仍为阻塞项；上述局部结果不计作 205 个矩阵组合的逐项 E2E 通过。

与 AD-02、M2 的接口边界：路径分层（L0–L3）与 PC/移动/Spatial 交互约束来自 AD-02 的 `docs/USER_PATHS.md` 与 `design/INTERACTION_DESIGN_SYSTEM.md`，契约门禁/SDK/Design System 约束来自 M2 的 `docs/CONTRACT_GATES.md`。三份文档均已合并进 `main`；`scripts/e2e/external-references.json` 使用已合并提交 SHA、期望路径、SHA-256 与必需字段登记，由 `check-external-refs.mjs` 校验合并提交为 HEAD 祖先、提交/HEAD blob/工作树内容与必需字段一致。缺失、漂移、非祖先提交或非法清单仍 fail-closed。本文不重复复制其正文。

> **历史基线说明**：下文 M4 采集证据（2026-12-19）记录的是当时实际构建并校验的 **`0.8.4` 制品**（如 `sdk/android/maven/.../0.8.4/`、APK/AAR 字节数与 SHA-256）；当前仓库源码版本已在 HITL-T2 升至 **`0.8.5`**（详见 [HITL_T2_FFI_SDK.md](HITL_T2_FFI_SDK.md)）。历史证据数字保持原样不篡改。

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
| `scripts/e2e/external-references.json` | 已合并外部引用清单：合并提交 SHA、期望路径、SHA-256、必需字段与角色。 |
| `scripts/e2e/lib/external-refs.mjs` | 已合并引用的只读校验：核对合并提交祖先关系、提交/HEAD blob/归一化工作树摘要、必需字段及清单合法性。 |
| `scripts/e2e/check-external-refs.mjs` | 外部引用联合校验 CLI；全部引用必须匹配已合并基线才返回 0，`--allow-unmerged` 仅作兼容参数且不放宽校验。 |
| `scripts/e2e/run-loopback-smoke.mjs` | 真实 `aether-host.exe`/`aether-viewer.exe` loopback 冒烟 runner：严格参数、帧数/退出码判定、临时隔离配置与日志脱敏。 |
| `docs/E2E_RUNTIME_EVIDENCE.md` | 本轮真实运行时验证证据：命令、退出码、二进制/制品摘要、Android/PICO collector 结果与外部阻塞清单。 |
| `sdk/android/maven/` | 0.8.4 自包含 Maven 仓库：Release AAR、POM、Gradle module、sources 与 `SHA256SUMS.txt`。 |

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
| Android | experimental（矩阵多数任务标 supported） | 30 | 13 / 1 / 0 | arm64 Compose Viewer/Host；Debug APK 与 0.8.4 SDK AAR 已构建并通过 16 KB 对齐校验；Pixel 8a 安装因现有包签名不一致失败，完整安装/串流仍 blocked。 |
| iOS | experimental | 29 | 0 / 13 / 1 | SwiftUI 源码构建；CI 仅验证未签名 arm64 device build，签名、provisioning 与真机安装未验证。 |
| Web | unsupported | 29 | 0 / 0 / 14 | 非 Tauri 运行时为 demo bridge/静态壳，`WorkspaceView` 仅能力卡，不能证明真实协议、视频或输入链路。 |
| PICO | experimental | 30 | 0 / 11 / 3 | 0.8.4 SDK AAR 已构建；仍缺 PICO OS 6 真机、Spatial Workbench 宿主与多槽位/Surface runner，AVD 本轮未启动。 |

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

### 3.5 已合并外部引用契约

`external-references.json` 使用 schema `aetherdesk.e2e-external-references/v2`，每个引用记录 `id`、`owner`、`title`、`merged_commit_sha`、`path`、`expected_sha256`、`required_fields` 与 `role`。`check-external-refs.mjs` 输出 `aetherdesk.e2e-external-reference-report/v2`，按以下规则处理：

1. 只读调用当前仓库的 git 元数据与目标文档；不写入或修改文档。
2. `merged_commit_sha` 必须是 40 位十六进制提交且为 `HEAD` 的祖先；`path` 必须同时存在于该合并提交与 `HEAD`。
3. 合并提交内 blob 的 SHA-256、`HEAD` 内 blob 的 SHA-256、归一化换行后的工作树文件内容都必须等于 `expected_sha256`，且全部 `required_fields` 存在。全部满足时状态为 `merged_verified`，`availability: "baseline/merged"`、`verified: true`、`merged_into_baseline: true`、`counts_as_m4_acceptance: true`、`blocked: false`。
4. 文档缺失时为 `merged_missing`；哈希、必需字段或工作树漂移时为 `merged_mismatch`；提交不存在、不是 `HEAD` 祖先或文件不在合并提交内时为 `merged_commit_unverified`；读取失败时为 `merged_unreadable`。以上均 `verified: false`、`blocked: true`，fail-closed。
5. `--allow-unmerged` 仅为兼容旧调用保留，不再放宽任何校验；任何缺失、不匹配、不可读或清单/参数错误仍返回非零（失败 1，清单/参数错误 2）。默认可通过命令为 `node scripts/e2e/check-external-refs.mjs --json`。

当前登记的三项引用均已合并到基线，并已通过默认联合校验：

| ID | 来源 | 合并提交 SHA | 期望路径 | 期望 SHA-256 前缀 | 当前状态 |
| --- | --- | --- | --- | --- | --- |
| `ad02-user-paths` | AD-02 | `4b75991e87cdf6fcdb5df0b62dbd5425c594a7c2` | `docs/USER_PATHS.md` | `91134a48be8c` | `merged_verified`（基线提交/HEAD blob/工作树/字段均匹配） |
| `ad02-interaction-design-system` | AD-02 | `4b75991e87cdf6fcdb5df0b62dbd5425c594a7c2` | `design/INTERACTION_DESIGN_SYSTEM.md` | `e874b3fa3d90` | `merged_verified`（同上） |
| `m2-contract-gates` | M2 | `4b75991e87cdf6fcdb5df0b62dbd5425c594a7c2` | `docs/CONTRACT_GATES.md` | `4e53574d0120` | `merged_verified`（同上） |

这三项引用的完整哈希与必需字段以 `scripts/e2e/external-references.json` 为准。`counts_as_m4_acceptance: true` 仅表示引用完整性验收；基线后续若修改这些文档，需同步更新登记或修复漂移，否则校验 fail-closed。

2026-12-20 re-pin：PR #81（`8732c43`）与 PR #84（`4b75991`）先后修改这三份文档后，本表与 `external-references.json` 已一次性 re-pin 到 `main` 合并提交 `4b75991e87cdf6fcdb5df0b62dbd5425c594a7c2`（`git show <sha>:<path> | sha256sum` 的 LF git blob 口径），必需字段未变。

### 3.6 命令与退出码

| 命令 | 退出码语义 |
| --- | --- |
| `node scripts/e2e/run-e2e-matrix.mjs --json` | `0`：无 fail/blocked/unavailable（或使用 `--allow-blocked`）；`1`：存在 fail、blocked 或 unavailable；`2`：矩阵/参数错误。 |
| `node scripts/e2e/run-e2e-matrix.mjs --results <real-results.json> --out <report.json> --markdown <report.md>` | 同上；`--require-pass` 要求所有 case 为 pass。 |
| `node scripts/e2e/collect-mobile.mjs --json` | `0`：采集到可执行 readiness；`1`：blocked/缺前提。 |
| `node scripts/e2e/collect-pico.mjs --json` | `0`：PICO readiness 完整；`1`：unavailable/blocked。 |
| `node scripts/e2e/audit-pc-ux.mjs --json` | `0`：静态源码检查无 fail；`1`：有检查失败；`2`：参数错误。 |
| `node scripts/e2e/check-external-refs.mjs --json` | `0`：全部已合并引用的提交、HEAD blob、工作树与字段匹配；`1`：任一缺失/漂移/非祖先提交/不可读；`2`：清单或参数错误。 |
| `node scripts/e2e/check-external-refs.mjs --json --allow-unmerged` | 与默认一致（兼容参数不放宽校验）：`0` 仅当全部引用合并校验通过；`1` 任一失败；`2` 清单或参数错误。 |
| `node --test scripts/e2e/e2e.test.mjs` | `0`：全部确定性测试通过（当前 26 项）。 |

### 3.7 Fast Gate / CI 接入

`.github/workflows/ci.yml` 的 `fast-gate` job 在 Node.js 22 就绪后无条件执行以下两步（无 `if`、无 `continue-on-error`、无 `|| true`，任一步失败即阻断 Fast Gate）：

- `node scripts/e2e/check-external-refs.mjs --json`：校验三条已合并外部引用的提交祖先性、合并提交/HEAD blob、归一化工作树 SHA-256 与必需字段；任一引用漂移即返回非零。该步骤依赖完整 git 历史，`fast-gate` 的 checkout 已使用 `fetch-depth: 0`。
- `node --test scripts/e2e/e2e.test.mjs`：运行 E2E harness 的确定性离线测试（矩阵解析、证据完整性、反伪造、外部引用、loopback 日志脱敏与冻结 Maven 制品摘要校验）。

对应的静态回归断言位于 `.github/workflows/tests/test_pr_gate.py::WorkflowSupplyChainRegression.test_fast_gate_runs_e2e_reference_gates`，约束两步存在、命名且无条件执行，并保留 `fetch-depth: 0`。

2026-12-20 接入时修复了 `e2e.test.mjs` 冻结 Maven 摘要测试的跨平台缺陷：`SHA256SUMS.txt` 的 POM 行记录 CRLF 检出哈希、module 行记录 LF 哈希（见 `contracts/downstream-consumers.json` 的 `sdkPin`，由 `verify_downstream_contracts.py` 冻结校验），原测试直接对工作树原始字节取摘要，导致 Linux LF 检出下 POM 失败、Windows CRLF 检出下 module 失败。现在 POM/module 按 LF 或 CRLF 规范口径匹配记录摘要，AAR 与 sources.jar 仍按原始字节精确匹配；篡改任一制品仍失败。

限制：上述两步只验证离线确定性测试与已合并引用完整性，不执行真机/真实进程 E2E、Android/iOS 构建或 loopback 二进制冒烟；`fast-gate` 原有 job 与 `ci-complete` 必需检查集合不变。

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

- 首版工作树：`okr-e2e-matrix`，分支 `5102a/okr-e2e-matrix`，基线 `main@1b5734ec87bc820f2216d40f36cb4f1a395292f9`。
- 本轮运行时工作树：`okr-e2e-runtime`，分支 `5102a/okr-e2e-runtime`，基线 `main@6627c9e80a33c16e87f80db86dc187a289414219`。
- 本机环境：Windows x64（`win32`），Node `v24.19.0`，Python `3.12.10`，JDK 17 / Gradle `8.10.2` / Android SDK 35；根 `node_modules` 可用于 Web/Vitest。完整命令、退出码、摘要与证据路径见 `docs/E2E_RUNTIME_EVIDENCE.md`。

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

结论：`docs/E2E_RUNTIME_EVIDENCE.md` 中的 loopback 冒烟、Web/Vitest 与 Android 构建属于局部真实运行证据，尚未作为逐 case 结果写入 `run-e2e-matrix.mjs`；205 个矩阵组合仍全部 blocked（0 executed / 0 pass）。`p0_failures=0` 仅表示没有已执行且失败的 P0 用例，不代表 P0 通过；147 个 P0 组合仍缺对应平台真实运行、第二对端与完整 runner 条件。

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

PC 运行时补充证据（2026-12-19）：在 `okr-e2e-runtime` 执行 `vitest run --dir apps/web-desktop --maxWorkers=2` 退出 0（5 个测试文件、19 项测试通过）；执行真实 `aether-host.exe` → `aether-viewer.exe` loopback `--demo-frames 5` 退出 0（5/5 帧，仍为合成演示源，viewer 自报 0.6.1，二进制摘要见运行时证据文档）。这些不是 Web/Tauri 真实页面串流、桌面窗口输入或当前 0.8.4 二进制全链路证据；PC 矩阵任务继续 blocked/unverified，需从当前基线构建真实桌面二进制并接入真实采集/输入/第二对端 runner。

### 5.4 Android 构建与真机采集结果

`node scripts/e2e/collect-mobile.mjs --json --out artifacts/e2e-runtime/mobile-collector.json` 的真实退出码为 `1`，`e2e_status: blocked`，`reason: Android device/artifacts detected, but no real E2E runner executed.`：

- ADB 可用（`<ANDROID_SDK>/platform-tools/adb.exe`）；去重后可见 Google Pixel 8a（Android 17/API 37，无线 ADB）与 Pico B3110（Android 16/API 36，ADB 可见，非 PICO OS 6/Spatial 宿主）。
- 构建通过：Debug APK `app-debug.apk`（33,727,750 bytes，SHA-256 `066e2f9a67fe3ca1b2bd9ff3c8774d4904c0a40a13b457d8c162cbdb503417f6`，`versionCode=84`、`versionName=0.8.4`、`minSdk=26`、`targetSdk=35`、`arm64-v8a`）；SDK Release AAR（9,019,170 bytes，SHA-256 `b1ea910625662f50da6220f95f5456b9e446b0f370678c5e1f5232f2183dfce9`），并提交仓库内 Maven `sdk/android/maven/`。
- 16 KB 对齐：`zipalign -c -P 16 -v 4` 退出 0；`apksigner verify` 退出 0。
- Pixel 8a 安装当前 Debug APK：退出 1，`INSTALL_FAILED_UPDATE_INCOMPATIBLE`（已安装 `com.aetherdesk` 的签名 `34810fb` 与本 worktree Android Debug 证书不一致）；未卸载用户现有包，未启动 app，未采集 logcat/截图。
- `prerequisites` 中 `e2e_runner_configured=false`、`system_capture_consent=false`、`accessibility_enabled=false`；未执行任何 Android 真机 E2E pass。

结论：APK/AAR 构建与制品就绪已从 blocked 解除；真机安装与配对/首帧/输入/剪贴板/重连/断开验证仍 blocked（安装阶段真实 fail）。要解除需提供与设备现有签名匹配的签名 APK，或由设备所有者明确授权卸载/清除现有包数据，并提供真实 Host 对端、系统采集/辅助功能授权与 E2E runner。

### 5.5 PICO 采集结果

`node scripts/e2e/collect-pico.mjs --json --out artifacts/e2e-runtime/pico-collector.json` 的真实退出码为 `1`，`e2e_status: unavailable`：

- `adb.pico_devices: []`；`environment.PICO_DEVICE_SERIAL_set: false`；`environment.SPATIAL_WORKBENCH_PATH_set: false`；`environment.spatial_workbench_exists: false`。
- `artifacts.aar_built: true`（0.8.4 AAR 已构建）；其余多槽位/Surface 热切/输入映射/转屏/断连探针均为 `false`。
- blockers：`no_pico_device`、`spatial_workbench_host_missing`、`pico_slot_surface_runner_not_configured`。
- 低内存续跑中未启动 AVD `Pico` 模拟器，因此没有模拟器安装/启动冒烟结果；PICO OS 6 真机、hdc/调试授权与 Spatial Workbench runner 仍为外部阻塞。

既有接口文档差异（历史记录）：M4 当时 `docs/pico-spatial-sdk-contract.md` 曾写 SDK `0.5.1`（已在 HITL-T2 同步至 `0.8.5`）；后续真机 runner 应以实际 AAR 版本与 SDK 源码 API（`AetherMultiWindowClient`、`AetherStreamSlot`、`rerouteSlotSurface` 等）核对。

### 5.6 确定性测试

`node --test scripts/e2e/e2e.test.mjs` 用于验证：矩阵解析与展开、证据完整性校验、mock/simulated/demo bridge 拒绝、blocked/unavailable 语义、非零退出码、汇总计算、ADB 去重、PC UX 静态审计契约，以及外部引用 v2 的合并提交祖先关系、提交/HEAD blob/工作树摘要、必需字段、缺失/漂移/非祖先提交与非法清单语义（均 fail-closed、`--allow-unmerged` 不放宽）；同时验证 loopback runner 的帧数/退出码判定与日志脱敏，以及仓库内 Maven 0.8.4 制品的摘要与元数据。实测 26/26 通过，真实退出码见运行时证据文档。

## 6. 真机测试矩阵与运行前提

### 6.1 Android

运行前提：

- 至少两台真实 Android 设备，或一台 Android 设备加真实 Host 对端（覆盖 Viewer/Host 两个角色）。
- 已构建并签名可安装的 debug/release APK，以及 `aether-client-sdk` AAR；记录构建 commit、APK/AAR 摘要与包版本。
- 系统屏幕捕获同意、前台服务、Accessibility 授权；网络同时覆盖 `direct_p2p`、`relay_fallback`、`network_switch`、`offline`、`reconnect`。
- 真机验证配对/扫码、连接握手、首帧 IDR、键鼠/触控、剪贴板、文件传输 SHA-256、断线重连、只读/防窥、安全断开与资源清理。

当前状态：APK/AAR 已构建（见运行时证据文档）；Pixel 8a 安装因现有包签名不一致失败，未执行启动/日志/截图或串流；Android 真机 E2E 仍 blocked，需匹配签名或明确授权卸载现有包，并补齐真实 Host 对端、权限与 runner。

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

当前状态：unavailable；0.8.4 SDK AAR 已构建，仍缺 PICO OS 6 真机、Spatial Workbench 宿主与多槽位/Surface runner；低内存续跑未启动 AVD `Pico` 模拟器。

### 6.4 Windows / macOS / Linux 桌面与 Web

- Windows/macOS：需要真实 Tauri 或 egui 桌面进程、第二真实对端、屏幕录制/辅助功能权限（macOS Host），并记录真实窗口尺寸、设备/OS、输入事件与日志/制品。
- Linux：需区分 X11 与原生 Wayland；X11 输入依赖 `xdotool`，原生 Wayland 输入不可用，Host 实时桌面捕获仍缺实现，相关任务保持 blocked/experimental。
- Web：非 Tauri 运行时仅 demo bridge，所有 Web 任务在矩阵中标为 unsupported；不得把浏览器页面渲染或能力卡点击写成真实串流 pass。

### 6.5 205 组合按设备/网络归类与接入清单

完整真机接入检查清单、只读就绪判定命令及 `INSTALL_FAILED_UPDATE_INCOMPATIBLE` 最小处置选项见 [`docs/DEVICE_ONBOARDING.md`](DEVICE_ONBOARDING.md)（2026-12-20 新增，OKR-G3 / item 108 准备工作，不改变本节与上文的历史状态）。

`scripts/e2e/matrix.json` 展开后的 205 组合归类（P0 共 147）：

| 平台 | 组合 | P0 | 活跃（非 unsupported） | supported | experimental | unsupported | 设备/宿主前提 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| windows | 29 | 21 | 27 | 21 | 6 | 2 | Windows x64 Host/Viewer 双真实进程与采集/输入权限 |
| macos | 29 | 21 | 27 | 21 | 6 | 2 | Apple Silicon Host/Viewer；屏幕录制/辅助功能权限 |
| linux | 29 | 21 | 27 | 0 | 27 | 2 | X11 + `xdotool`；Wayland 输入不可用、Host 实时捕获未实现 |
| android | 30 | 21 | 30 | 27 | 3 | 0 | Pixel/Android 真机 + 真实 Host 对端；系统捕获同意、Accessibility |
| ios | 29 | 21 | 27 | 0 | 27 | 2 | macOS/Xcode + 签名/provisioning + arm64 真机 + 第二对端 |
| pico | 30 | 21 | 24 | 0 | 24 | 6 | PICO OS 6 头显 + Spatial Workbench 宿主 + AAR + 第二对端 |
| web | 29 | 21 | 0 | 0 | 0 | 29 | 仅 demo bridge，无真实协议/视频/输入 |
| **合计** | **205** | **147** | **162** | **69** | **93** | **43** | 全部组合当前仍为 `blocked` |

网络分布：全量 `direct_p2p` 91、`relay_fallback` 91、`network_switch` 7、`reconnect` 9、`offline` 7；活跃组合为 `direct_p2p` 71、`relay_fallback` 71、`network_switch` 6、`reconnect` 8、`offline` 6。`direct_p2p` 需要同 LAN 双真实终端；`relay_fallback` 需要可达的隔离中继；`network_switch`/`reconnect`/`offline` 需要可控主机网络/热点（仅 `disconnect-reconnect` 全平台与 `pico-multislot-hotswitch` 的 Android/PICO 组合）。模拟弱网（`scripts/perf/simulated-weak-net.mjs`，显式标注「模拟弱网」、plan-only）只用于隔离回环网络整形预演，**不计入**本矩阵任何真实组合或 8h soak 结论。

设备拆分要点：

- Android 30 组合全部活跃：12 项任务各 `direct_p2p` + `relay_fallback`（24，supported）+ `disconnect-reconnect` 3 网络（supported）+ `pico-multislot-hotswitch` 3 网络（experimental，需 Android + PICO 双端）。
- PICO 30 组合：24 experimental（含 `disconnect-reconnect` 3 与 `pico-multislot-hotswitch` 3），`file-transfer`/`pty-terminal`/`port-forward-socks5` 的 6 个组合 unsupported。
- iOS 29 组合：除 `pico-multislot-hotswitch` 2 个 unsupported 外 27 个 experimental。
- `pico-multislot-hotswitch` 共 6 个活跃实验组合（Android 3 + PICO 3），两端均未就绪。

## 7. 后续条件与遗留风险

1. AD-02 的 `docs/USER_PATHS.md`、`design/INTERACTION_DESIGN_SYSTEM.md` 与 M2 的 `docs/CONTRACT_GATES.md` 已合并进基线；`external-references.json` 已按合并提交登记并通过 3/3 `merged_verified`。后续若引用缺失、提交不可达或工作树漂移仍会 fail-closed。
2. Web/Vitest 与真实二进制 `--demo-frames` loopback 冒烟已执行；仍待从当前 0.8.4 基线构建 Tauri/egui 桌面二进制并补齐真实桌面采集、输入、第二对端 runner，静态 14/14 不能替代运行时通过率。
3. Android Debug APK 与 `aether-client-sdk` 0.8.4 Release AAR 已构建并校验；接入匹配签名的可安装 APK、真实 Host 对端与 Android runner 后执行真机 E2E，在此之前保持 install fail / `e2e_status: blocked`。
4. 0.8.4 AAR 已准备；仍需 PICO OS 6 设备、Spatial Workbench 宿主、多槽位/Surface runner 并修正 SDK 契约文档版本差异，在此之前保持 `unavailable`。
5. 建立 iOS 签名/provisioning 与真机流水线，避免把 CI 未签名构建误报为真机可运行。
6. 为每个平台补充真实结果采集器输出到 `aetherdesk.e2e-report/v1` 的适配器，并将日志、截图、录屏、HID/协议/首帧/校验摘要保存为可追溯制品；所有缺证 case 保持 blocked/fail，不使用 mock 填充通过率。
