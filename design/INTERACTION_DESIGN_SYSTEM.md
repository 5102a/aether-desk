# AetherDesk 可复用交互设计系统规范

> 版本：基于 `1b5734e` 的 Worktree `ad-02-ux-ds`，2026-12-19。
> 定位：面向 Desktop、Mobile、Pico/XR（Spatial Workbench）与 Agent 编排端（AAP）的交互层规范。
> 关系：[DESIGN.md](DESIGN.md) 与 [tokens.css](tokens.css) 是既有设计哲学与 Token 真源；本文不改写其权威源，而是把已实现的可执行 Token、布局规格、组件 recipes 与个人 Agent 安全模式整理为可复用接入规则。实现值与旧文案冲突时，以 `packages/tokens/src/index.ts`、`packages/tokens/src/theme.css`、`design/tokens.css` 和 `packages/ui-shared/src/` 为准。

## 1. 设计原则

1. **一个任务、一条主路径**：每个页面只保留一个主要前进动作和一个稳定返回点；设备选择、会话控制、设置调整互不抢占。
2. **频率与风险分层**：高频动作出现在一级入口或当前上下文；低频工具折叠进 Inspector、Bottom Sheet 或设置；破坏性、越权与远程副作用动作必须显式确认。
3. **角色分层不可越界**：控制端（Viewer）、被控端与服务（Host）、应用常规（App）、诊断与审计（Diagnostics）在信息架构和写入目标上分离。
4. **状态先于装饰**：在线、连接中、待确认、执行中、已拒绝、已过期、部分失败、离线、能力未实现均以文字、图标和颜色三重表达，不能仅凭颜色判断。
5. **安全默认开启**：只读优先、最小权限、远程写入不回写 Host 默认、凭据不进入 UI、高危操作默认拒绝或二次确认、所有失败可恢复。
6. **跨端同语义、不同密度**：五端共享业务对象、状态与反馈规则，但保留各自一级导航与输入方式；不把 PC 的密集控制硬塞进移动端，也不把移动端折叠层级伪装成桌面完整能力。

## 2. 视觉与 Token 红线

### 2.1 五项不可违背规则

| 规则 | 当前可执行基线 | 禁止项 |
| --- | --- | --- |
| 统一图标 | Phosphor Icons Regular `2.1.1`，`256×256`，尺寸 `12/14/16/17/18/19px` | Emoji、杂乱 Unicode、粗糙手绘折线 |
| 统一字体栈 | UI：`Segoe UI Variable / SF Pro / Inter` 回退；CJK：`Noto Sans SC / MiSans / PingFang SC / Microsoft YaHei UI`；遥测/代码：`Cascadia Mono / JetBrains Mono / SF Mono / Consolas` | 用粗黑体替代层级；遥测不启用等宽数字 |
| 4px 栅格控件矩阵 | 见 2.2；XS 22 / SM 28（移动 32）/ MD 34（移动 38）/ LG 40（移动 48） | 任意自造高度、字号与内边距组合 |
| 内紧外松差异化间距 | 图标↔文字 `6`、同组控件 `8`、Bento 网格 `12`（移动 `10`）、小卡内边距 `14`、Hero/大弹层 `18`、跨区块 `18` | 等距堆叠导致层级扁平 |
| 三阶字重 | 仅 `400 Regular`、`500 Medium`、`600 SemiBold` | `700/800/900` 重字重 |

### 2.2 控件矩阵（以 `CONTROL_SCALE` 为准）

| 档位 | PC 高度 | 移动高度 | 字号 | 图标 | 水平内边距 | 圆角 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| XS 微标/胶囊 | 22px | 22px | 11px | 12px | 8px | 999px（full） |
| SM 紧凑工具 | 28px | 32px | 12px | 14px | 10px | 7px |
| MD 标准控件 | 34px | 38px | 13px | 16px | 14px | 9px |
| LG 主 CTA / 移动触控 | 40px | 48px | 14px | 17px | 16px | 11px |

补充实现值：页面主标题 `18–20px`、行高 `1.25`、字距 `-0.02em`；正文 `13px`、行高 `1.48`；辅助信息 `11.5–12px`；遥测使用 `tabular-nums`。

### 2.3 色彩与强制暗色表面

- **Spatial Dark（默认）**：背景 `#0A0E17`、前景 `#F4F7FC`、主强调 `#3B82F6`、AI 强调 `#818CF8`、成功 `#34D399`、警告 `#FBBF24`、危险 `#FB7185`。
- **Porcelain Light**：背景 `#F3F6FB`、前景 `#0F172A`、主强调 `#2563EB`、成功 `#16A34A`、警告 `#D97706`、危险 `#DC2626`。
- **强制暗色表面**：远控画布 `#08101E`、遥测浮层 `rgba(10,14,22,0.64)`、Safety Orb `rgba(12,18,32,0.90)`；Web 必须通过 `.surface-always-dark { color-scheme: only dark }` 隔离，不能随浅色主题变亮。
- **语义色不是唯一信号**：状态胶囊同时带文案和图标；危险色只用于真实风险/错误，不用于普通主 CTA。

### 2.4 布局几何

| Token | 当前值 | 用途 |
| --- | ---: | --- |
| `titlebarHeightPx` | 36px | PC 去原生边框顶栏与远控多屏融合栏 |
| `pcSidebarWidthPx` | 190px | PC 左侧悬浮药丸 Dock |
| `pcInspectorWidthPx` | 252px | 右侧单设备 Inspector |
| `pcWorkbenchColumns` | 2 | 工作台预览设备卡列数 |
| `previewAspectRatio` | `16 / 9.5` | 设备实时预览画幅 |
| `safetyOrbSizePt` | 46pt | 被控端本地安全小浮窗 |
| `mobileSettingRowMinHeightPx` | 50px | 移动设置行最小高度 |
| `mobilePrimaryCtaHeightPx` | 48px | 移动主 CTA |
| `mobileFloatingTabHeightPx` | 56px | 移动底部浮动 Tab |

**历史冲突（已解决）**：`design/DESIGN.md` 第 100、121 行曾写 `16:10`；现已与可执行 Token `16 / 9.5` 及 OpenDesign 镜像同步为 `16 / 9.5`，并由 `node scripts/verify-ux-docs.mjs` 硬失败防止再次回退。

### 2.5 动效

- `fastMs: 150`、`baseMs: 220`、`easing: [0.2, 0, 0, 1]`。
- `springSnappy`：`damping 26 / stiffness 320 / mass 0.9`；`springGentle`：`damping 24 / stiffness 220 / mass 1.0`。
- 遵循 `prefers-reduced-motion`：在 Web CSS 中已将 `--motion-fast`、`--motion-base` 降为 `0ms`；移动端与原生端接入等效系统开关。
- 只动画 opacity、transform、颜色和高度已知的展开层；避免对全屏远控画布与遥测做持续装饰动画。

## 3. 信息架构与导航契约

### 3.1 共享业务域

| 业务域 | 用户意图 | 核心对象 | 主要反馈 |
| --- | --- | --- | --- |
| 设备与配对 | 找到、配对、选中设备 | `SavedHost`、`PairInvite`、探活状态 | 搜索/发现、在线与延迟、配对成功/失败 |
| 远控会话 | 进入、控制、切屏、退出 | `activeViewer`、`DisplayDescriptor`、`ViewerLiveTelemetry` | 帧状态、只读/隐私、路径与码率、断开原因 |
| 工作台工具 | PTY、端口转发、文件、诊断 | `TunnelCapabilities`、`HostStatus` | 能力可用性、执行输出、导出路径 |
| Agent 协作 | 发现 Agent、发任务、对账、HITL | `AgentHubSnapshot`、`A2aTaskState`、`ToolApprovalRequest` | pending/working/input-required/completed/failed/canceled |
| 角色偏好 | 调整 Viewer/Host/App/Diagnostics | `DeskAppConfig`、`PerHostViewerOverrides` | 已生效、待重连、保存失败回滚 |
| 安全与授权 | 控制谁能做什么 | `PeerPermissions`、`PrivacyScreensaverSettings` | 拒绝原因、到期、只读锁定、紧急断开 |

### 3.2 五端一级入口（现状契约）

| 端 | 一级入口 | 远控呈现 | 备注 |
| --- | --- | --- | --- |
| Web/Tauri | `workbench / topology / agents / settings` | 全屏 `ImmersiveRemoteView`，隐藏 Shell/Inspector | Inspector 仅 `workbench/topology` 且选中设备后出现 |
| Mobile RN | `connect / agents / sessions / settings` | 全屏远控；返回保活或显式断开 | 低频工具收敛到 `tools` BottomSheet |
| Android Compose | `DEVICES / WORKSPACE / SETTINGS` | `RemoteDesktopScreen` | 深链 `aether://pair`、`aether://connect` |
| iOS SwiftUI | `devices / workspace / settings` | `RemoteDesktopView` | Workspace 内保留终端/端口/文件等能力 |
| Rust egui | `Devices / Host / Workspace / AgentHub / Settings` | `ViewMode::RemoteSession` 原生远控 | Workspace/Host/Settings 有子 Tab |

PC Inspector 固定 Tab 为 `overrides / telemetry / agent`；移动端主导航角色为 `connect / host`，触控模式为 `trackpad / direct`，设置分组为 `viewer / host / agent / appearance`，折叠工具为 `pty / ports / files / diagnostics`。

### 3.3 分层路径模型

- **L0 高频**：启动、恢复、设备发现/配对、选中预览、进入远控、切屏、退出/断开、会话恢复；目标 ≤ 2 次点击或一次主 CTA。
- **L1 常规**：拓扑、Host 服务、授权列表、Agent 配置、发任务、HITL 审批、设置与更新；允许一次 Sheet 或二级页，但必须有稳定返回。
- **L2 低频/深度**：PTY、端口转发/SOCKS5、文件管理、诊断导出、二维码细节、覆盖项细调、防窥内容配置、Safety Orb 设置；仅在需要的设备上下文展开，不占一级导航。
- **L3 安全/破坏性**：删除设备、远端电源、强制断开、修改/移除授权、高危 HITL、应用升级安装；必须确认影响、提供取消，并记录可核对结果。

## 4. 页面布局规则

### 4.1 PC / Web / Tauri（以及 egui 的映射）

1. 顶栏固定 `36px`，提供设备/页面上下文、全局搜索或快捷命令、窗口控制和会话退出入口。
2. 左侧 `190px` 悬浮 Dock 只承载一级入口；选中态用 accent 描边/浅底与图标，不用大面积实心高饱和色。
3. 工作台使用 `2` 列 `16 / 9.5` 设备预览卡：单击卡片=选中并联动 Inspector；双击预览或主按钮“全屏远控”=进入会话。
4. Inspector 宽 `252px`，仅在 `workbench` / `topology` 且选中设备时出现，Tab 固定 `overrides / telemetry / agent`；在 `agents` / `settings` 自动收起，内容区全宽。
5. 遥测浮层位于右下 `18px`、宽约 `232px`，展示 8 组：`PATH / DELIVERY / CODEC / RTT / FPS / BITRATE / DECODE / LOSS / FEC`；强制 `pointer-events: none`，不拦截远控操作。
6. 远控会话中只保留一个沉浸层：多屏标签/悬浮顶岛二选一由 `remote_hud_style` 控制，退出与强制断开固定可达。
7. egui 的 5 入口映射到共享业务域：`Devices`、`Host`、`Workspace`、`AgentHub`、`Settings`；不要因为与 Web 4 路由不同就隐藏 Host 或 Workspace 能力，而应在共享文档中标注平台适配差异。

### 4.2 Mobile RN / Android / iOS

1. 底部浮动导航高 `56px`，最多 4 个一级项；当前页面高亮文字+图标，不使用仅图标无标签的歧义导航。
2. `connect` 首页用 Hero 设备预览 + 最近设备列表；主 CTA 高 `48px`，单手握持区可达。扫码与配对使用居中 Modal/BottomSheet，二维码和 `aether://connect?...` 可复制。
3. `agents` 将本地 Agent、远端 Agent 与 HITL 待确认置顶；`sessions` 优先活跃会话和恢复入口，空态引导回 `connect`。
4. `tools` BottomSheet 统一承载 `pty / ports / files / diagnostics`；RN 当前明确为“功能预览，暂不执行远程操作”的区域必须保留“未实现/预览”标识，不能伪装为已执行能力。
5. 设置分组固定 `viewer / host / agent / appearance`，行最小高 `50px`；分组标题说明作用边界（控制他人 / 本机被连接 / Agent / 外观）。
6. Android/iOS 的 3 Tab 版本保留原生 `Workspace` 深入口；与 RN 的 4 Tab 相比，跨端验收使用“业务域覆盖”而不是“Tab 数量一致”。

### 4.3 Spatial Workbench（Pico / XR）

1. 采用 Android AAR 的 `AetherMultiWindowClient` 与 `AetherStreamSlot`；`slotId` 与空间 `WindowContainer` 一一对应，单 Core 多 Slot，不复制账号或密钥状态。
2. 每个可见窗口固定显示：设备名、连接态、当前显示器、只读/隐私徽标、退出按钮。底部操作区使用 MD/LG 触控高度，不把 PC 快捷键当唯一入口。
3. 视口坐标只通过 `mapViewportPoint` / `mapTouchToRemotePoint` 或 `map_viewport_point` 映射，不在业务层自行按宽高比猜坐标。
4. 热切换 Surface 走 `rerouteSlotSurface(fromSlotId, targetSurface)`，失败返回 `false` 时保留旧 Surface 并提示，不静默重建会话。
5. AR/空间 HUD 若叠加 3D 内容，必须与远控窗口分层；遥测/提示面板不可拦截空间指针与手势。
6. 当前 Apple Package 仅声明 iOS 16+/macOS 13+，visionOS 尚未在当前 `Package.swift` 落地；不得在真机验收前宣称 Pico 空间热切或 visionOS 已实测。

## 5. 组件与交互状态

### 5.1 核心 Recipes

| 组件 | 规范 | 交互要点 |
| --- | --- | --- |
| `bentoCard` | compact `14px` 圆角/内边距；hero `18px`；chrome `18px` 圆角/`14px` 内边距；可选 raised/interactive | 可点击卡必须有 hover/focus/active 态；不可点击卡不伪造按钮视觉 |
| `devicePreviewCard` | `14px` 圆角、`12px` 内边距；选中 `accent` 3px 外环；离线 `opacity-90` | 单击选中，双击/主按钮进入；选中不触发连接 |
| `statusPill` | 高 `22px`、字 `11px`、圆角 full、gap `6px`、左右 `8px` | 6 语义 tone：neutral/accent/ai/success/warn/danger；数值用 mono |
| `controlSurface` | 完全复用控件矩阵；`mobileLg` 48px | 主操作每个区域最多 1 个；次要操作用 neutral/ghost |
| `hitlApprovalCard` | `14px` 圆角、`12px` 内边距、gap `8px`；四级 risk：low/medium/high/critical | 展示源设备、目标设备、动作类型、摘要与命令预览；批准必须按单次 `request_id` 幂等 |
| `mobileSettingsGroup` / `mobileSettingsRow` | 分组 `14px` 圆角；行最小高 `50px`，gap `10px`，内边距 `12/10` | 改值即显示当前值与保存状态；失败回滚 |
| `telemetryOverlay` | `14px` 圆角、`12/10` 内边距、半透明暗底、等宽数字、`pointer-events-none select-none` | 无遥测显示“等待会话遥测”；不得遮挡远控主操作 |
| `safetyOrbSurface` | `46×46` 圆形、暗底、emerald 描边 | 本地物理输入可操作，远端输入不可点击；支持吸边/半隐藏但保持可召回 |

### 5.2 状态反馈矩阵

| 场景 | 必须出现 | 不得出现 |
| --- | --- | --- |
| 加载 | 具体骨架或阶段文字，可取消的给出取消按钮 | 无说明全屏转圈阻断 |
| 空态 | 原因 + 单个下一步（如“添加设备”） | 空白页或死路 |
| 成功 | 结果对象与已生效状态；Toast 仅作补充 | 仅 Toast 而页面状态不变 |
| 失败 | 用户可读原因 + 重试/返回；保留已输入数据 | 静默失败、无限重试、自动覆盖 |
| 阻断 | 明确缺失的权限、网络、能力或版本；提供替代路径 | 看起来可点但点击无反馈 |
| 破坏性确认 | 影响对象、后果、取消与确认按钮；危险按钮不用主 CTA 蓝色 | 默认聚焦危险确认、同色双按钮 |

### 5.3 覆写与持久化语义（必须统一）

- 修改 Viewer 当前会话项时：先调用活动会话能力（如 `bridge.updateSessionOverrides` / `updateSessionOverrides`）；成功后再写 `SavedHost.viewer_overrides`（`PerHostViewerOverrides`）。
- 提供明确两段：**仅本次会话**（不写持久覆盖）与**记住此设备**（成功实时应用后写 `viewer_overrides`）。覆盖项为空/未设置表示沿用被控端默认。
- 写失败时不更新 store 的可见值；显示原因并允许重试。不得修改远端 Host 默认 `DeskAppConfig` 来达到控制端效果。
- Web `SettingsView`/`DeviceInspector` 与 `Modals.applyControlCenterOverride`、RN `MobileSheets` 目前写入入口不同；本规范以“实时应用成功后写本机 Host 覆盖”为统一语义，现有各入口差异列为改造项。

### 5.4 模态、Sheet 与返回策略

- 添加设备、共享/配对、重启/关机、删除授权、关键 HITL 用居中 Modal；移动端表单可用全宽 BottomSheet，但必须可下滑关闭或显式取消。
- 模态打开时焦点进入首个可操作字段，Esc/返回关闭；破坏性确认默认焦点在“取消”。
- 远控中“返回”仅最小化/保留会话；底部“断开”或顶栏显式断开才结束会话，且展示确认或结果。
- 每个二级页使用单一可预测返回点；不在多层 Sheet 中再开无标识的嵌套全屏层。

## 6. 安全、隐私与权限

1. **远端门禁在 SDK/FFI，不只 UI**：按钮可点不构成授权；`PeerPermissions` 与 `TunnelCapabilities` 必须由运行时/SDK 再检查一次。`power_control` 默认 `false`，`allow_lan_forward_targets` 默认 `false`。
2. **只读模式**：`view_only=true` 时隐藏或禁用指针/键盘/剪贴板/电源/文件写入；仍可查看与请求关键帧；只读状态在 HUD 持久可见。
3. **隐私屏**：`privacy_screen` 生效时被控端画布锁定；本地紧急解除入口与远端只读/权限分离；安全小浮窗对远端输入不可交互。
4. **HITL 零信任**：`shell_exec / file_write / remote_power / privacy_override / agent_dispatch / port_forward` 命中审批时，默认不执行；显示高风险/关键风险样式；`approved / denied / expired` 后不可复用旧请求；`critical` 需更强确认。
5. **幂等与对账**：发送任务后持久化 `task_id`、目标 peer/agent 与上下文；超时或断网先 `getTask` 对账，再决定重试或取消，禁止盲重发产生重复副作用。
6. **凭据卫生**：中继 token、Agent `auth_token`、设备私钥、完整 EndpointId 之外的敏感数据不得进入 Toast、日志、URL 分享文本或遥测；`PairInvite` 仅共享可连接的公开信息，EndpointId 展示前按产品规则截断。
7. **权限变更二次确认**：修改或移除授权时展示会影响哪个 Peer 与当前会话；写入失败保留原权限并提示。

## 7. 可访问性与输入

- 键盘/遥控焦点顺序遵循视觉阅读顺序；可见焦点环使用 `--focus-ring`，不得仅靠 hover。
- 颜色对比遵循 WCAG AA（正文至少 4.5:1，非文本 UI 至少 3:1）；语义不能仅由颜色表达。
- 触控目标：移动主 CTA `48px`、设置行至少 `50px`；紧凑 22/28px 控件只用于 PC/辅助层，移动端通过 `mobileHeight` 放大。
- 文本缩放：允许系统字号放大时卡片/按钮换行，不截断关键状态文案；遥测和 ID 用等宽数字，但不以 tiny 字号承载唯一安全信息。
- 低动态：`prefers-reduced-motion` 或原生等价设置下关闭 spring/过渡，保留瞬态显示。
- 输入法/文字：`sendText` 非 ASCII 路径在 Android/Kotlin 与 Python 实现会回退剪贴板并返回 `false`；UI 在输入非 ASCII 时给出剪贴板粘贴提示，不谎称按键逐字成功。

## 8. 接入规则

### 8.1 Spatial Workbench（SPATIAL-01）

1. 固定接入 `com.aetherdesk:aether-client-sdk:0.8.4`（`arm64-v8a`、16KB 对齐、Java/Kotlin 11、零 Compose 传递依赖）；不要依赖当前陈旧 `0.5.1` 文档描述。
2. 生命周期：应用启动创建 `AetherMultiWindowClient`；窗口创建 `getOrCreateSlot(windowId)`；显示 `attachSurface`；切窗/重绑 `rerouteSlotSurface`；隐藏不盲删，关闭窗口时 `closeSlot`；退出应用 `close()` 一次。
3. 状态订阅：UI 只读 `AetherStreamState`/`StateFlow`；连接态、显示器、遥测、只读、隐私、错误均来自 SDK，不在 UI 复制连接状态机。
4. 输入门禁：调用前检查 `isConnected && !viewOnly`；坐标用 `mapViewportPoint`；鼠标按压必须配对释放；系统返回/退出走显式 `disconnect`。
5. 多中继：按优先级传 `relayUrl`/`relayToken` 与 `backupRelayUrls`/`backupRelayTokens`，遵守位置配对与去重规则；升级传输层后重编原生 `.so`，禁止复用旧单中继二进制。
6. 验收：至少验证双窗口各自独立流、Surface 热切失败保持旧画面、只读不发输入、隐私屏不可绕过、断线重连、安全销毁无泄漏；所有这些在实机前只能标为待验证。

### 8.2 AAP / Agent 编排（AAP-01）

1. 默认只读优先：发现/列表/状态查询不触发远端操作；发送任务、写文件、端口转发、远程电源与 Agent 派发先检查权限和 HITL 策略。
2. 使用 `AgentHubSnapshot` / `AgentCard` / `HubTaskSummary` / `ToolApprovalRequest` 作为 UI 数据源；A2A 状态映射固定为：
   `submitted→neutral`、`working→accent`、`input-required→warn`、`completed→success`、`failed→danger`、`canceled→neutral`。
3. 风险映射固定为：`low→neutral`、`medium→accent`、`high→warn`、`critical→danger`；风险等级不能由文案自由换色。
4. 任务执行：`sendTask`/`message/send` 或 `streamTask`/`message/stream`（SSE）后，保存 `task_id` 与目标；超时用 `getTask` 对账，取消用 `cancelTask`；SSE 的 live delta 与最终结果不得重复渲染。
5. 文件与凭据：`stageFile` 只对已选本地路径调用，返回 BLAKE3 `aether://artifact/...`；不得在 UI 展示 `agent-hub.json` 的 `auth_token`；`AETHER_HUB_DESCRIPTOR` 仅作为运行环境配置。
6. MCP/CLI 复用同一契约：`hub_list_agents / hub_send_task / hub_get_task / hub_cancel_task / hub_stage_file`；协议版本 `2024-11-05`。
7. 验收：任务状态机、无重复副作用、高危 HITL 不可绕过、断网后对账、跨设备产物理论与实机；真实 Agent/CLI 执行与 Pico 窗口在当前任务未验证。

## 9. 五端现状差距与优先级

| 优先级 | 差距 | 当前证据 | 处理建议 |
| --- | --- | --- | --- |
| P0 | Web `WorkspaceView` 只有能力卡与节点列表，无完整 PTY/文件交互 | `apps/web-desktop/src/views/WorkspaceView.tsx` | UI 标注“能力概览/尚未在本端启用”，不要冒充完整终端 |
| P0 | 覆写写入入口不统一，活动会话失败回滚语义需统一 | `Modals.applyControlCenterOverride` vs `SettingsView`/`DeviceInspector`；RN `MobileSheets` | 按第 5.3 节统一“仅本次/记住设备 + 失败回滚” |
| P0 | RN `tools` 为预览占位 | `apps/mobile-rn/src/components/MobileSheets.tsx` 文案“功能预览，暂不执行远程操作” | 保留显式“预览/未实现”标签，直至真实能力接通 |
| P1 | Android/iOS/egui 一级入口与 Web/RN 数量不同 | 3 / 3 / 5 vs 4 / 4 | 以业务域覆盖验收；平台适配写入各自导航规格 |
| P1（已解决） | `DESIGN.md` 曾写 `16:10`，实现为 `16 / 9.5` | `design/DESIGN.md` 第 100/121 行 vs `LAYOUT_TOKENS` | 已同步 `design/DESIGN.md`、OpenDesign 镜像与 `contracts/design-system.lock.json`；`verify-ux-docs` 改为硬失败 |
| P1 | `CROSS_PLATFORM_SDK.md` / `pico-spatial-sdk-contract.md` 写 `0.5.1` | 旧文档 vs 源码 `0.8.4` | 以本文与源码为准；旧文档待单独修订 |
| P2 | Apple visionOS 尚无当前 Package 平台与 XCFramework slice | `sdk/apple/AetherClientSDK/Package.swift` 仅 iOS/macOS | 标注未来适配，不列入已支持清单 |
| P2 | 真机、签名、远控链路、Pico Surface、实 Agent 执行未在本任务验证 | 本任务只读文档/静态校验 | 进入集成验收阶段逐项补实测与制品摘要 |

## 10. 无刷新的离线验证与维护

运行 `node scripts/verify-ux-docs.mjs` 可离线核对三份文档对可执行 Token、导航入口、版本号、关键组件、状态映射与接入边界的覆盖；`DESIGN.md` 若回退为 `16:10`（而可执行 Token 为 `16 / 9.5`）或与 OpenDesign 镜像漂移会直接 `FAIL`，旧 SDK 文档的 `0.5.1` 仍以 `WARN` 报告。运行 `node packages/tokens/scripts/verify-tokens.mjs` 保持既有 Token/OpenDesign 镜像同步检查。
