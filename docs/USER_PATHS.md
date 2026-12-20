# AetherDesk 用户路径全景与分层简化规范

> 基线：`1b5734e`（2026-12-19，worktree `ad-02-ux-ds`）
> 范围：全端用户路径、频率/深度分层、PC 与移动端链路简化、失败与恢复路径。
> 证据口径：只以当前仓库源码、可执行布局/令牌、Zod 契约和现有文档为准；未在真机或真实网络中验证的行为单独标注为“未验证”。

## 1. 结论摘要

1. AetherDesk 的用户价值由六条主线承载：**设备发现/配对 → 预览与连接 → 沉浸远控 → 会话管理 → 隧道工作区 → Agent/HITL 协作**，角色分层设置与弹窗流程横切所有主线。
2. 五端共享的是六业务域和权限语义，**不是完全相同的一级导航**：Web/Tauri 为 4 路由，RN 为 4 Tab，Android Compose 与 iOS SwiftUI 为 3 Tab，Rust egui Desktop 为 5 一级入口。规范应约束“必须可达的业务域与心智模型”，而不是强迫各端使用相同 Tab 数量。
3. 当前最高频主链路（连接）在 PC 和移动端均已具备清晰入口；主要体验债集中在四处：**低频工具收敛不一致、挂起/断开语义在部分端不够显式、会话内实时覆写与设置态持久化覆写尚未统一、高阶工作区在各端完成度差异较大**。
4. 简化原则是：L0 主链路最多三步可达；L1 日常能力不超过两层层级；L2 低频/进阶能力收敛到工具抽屉或设置二级页；L3 安全与破坏性操作必须显式确认、可取消、可恢复，不能藏进快捷手势。

## 2. 业务域与五端一级入口现状

### 2.1 六个业务域

| 业务域 | 用户目标 | 关键对象 | 真源/证据 |
| --- | --- | --- | --- |
| 设备总览 | 找到设备、探活、预览、选中、连接 | `SavedHost`、在线状态、RTT、最近连接 | `packages/ui-shared/src/layout-spec.ts`、`apps/web-desktop/src/views/WorkbenchView.tsx` |
| 远控画布 | 全屏控制、多屏切换、隐私与画质、挂起/断开 | `activeViewer`、`DisplayDescriptor`、`ViewerLiveTelemetry` | `apps/web-desktop/src/views/ImmersiveRemoteView.tsx`、`apps/mobile-rn/src/components/MobileImmersiveRemote.tsx` |
| 隧道工作区 | PTY 终端、端口转发、远程文件 | `TunnelCapabilities`、`WorkspaceSubTab` | `apps/aether-desk/src/main.rs`、`apps/ios/AetherDesk/Views/WorkspaceView.swift` |
| Agent 枢纽 | 发现本机/远端 Agent、派发任务、观察流式输出、处理 HITL | `AgentHubSnapshot`、`A2aTaskState`、`ToolApprovalRequest` | `packages/contracts/src/agent-hub.ts`、`sdk/js/aether-agent-sdk` |
| 角色分层设置 | Viewer / Host / App / Diagnostics 分离配置 | `DeskAppConfig`、`PerHostViewerOverrides` | `packages/contracts/src/config.ts`、`packages/ui-shared/src/layout-spec.ts` |
| 弹窗与配对 | 添加设备、扫码/共享链接、白名单、安全浮窗 | `PairInvite`、`PeerPermissions`、46pt Safety Orb | `packages/contracts/src/runtime.ts`、`apps/web-desktop/src/components/Modals.tsx` |

### 2.2 五端一级导航对照（现状）

| 端 | 一级入口 | 远控载体 | 低频工具/高级入口 | 证据 |
| --- | --- | --- | --- | --- |
| Web/Tauri（PC+Web） | `workbench` 工作台 · `topology` 节点拓扑 · `agents` Agent 协作 · `settings` 角色偏好 | 进入会话后切 `ImmersiveRemoteView` 全屏层，隐藏 Shell/Inspector | 设置内 Diagnostics 折叠 `WorkspaceView`；当前 Web 工作区为能力卡+节点列表，未见完整 PTY/文件交互 | `apps/web-desktop/src/App.tsx`、`apps/web-desktop/src/views/SettingsView.tsx` |
| Mobile RN | `connect` 连接 · `agents` Agent · `sessions` 会话舱 · `settings` 设置 | 沉浸层覆盖 Tab；顶栏“挂起返回”，底部“断开” | `MobileSheets`：`tools` / `control-center` / `whitelist` / `pair` / `my-card` | `apps/mobile-rn/app/_layout.tsx`、`apps/mobile-rn/src/components/MobileSheets.tsx` |
| Android Compose | `DEVICES` 设备 · `WORKSPACE` 工作台 · `SETTINGS` 设置 | `RemoteDesktopScreen` 覆盖主壳 | `WorkspaceSubTab`：远程终端/端口映射/文件管理；系统深链 `aether://pair`、`aether://connect` | `apps/android/app/src/main/java/com/aetherdesk/MainActivity.kt`、`AetherModels.kt` |
| iOS SwiftUI | `devices` 设备 · `workspace` 工作台 · `settings` 设置 | `RemoteDesktopView` 覆盖 Root；深链导入配对 | `WorkspaceView` 含终端/端口映射/文件管理；远程控制岛/控制中心 sheet | `apps/ios/AetherDesk/AetherDeskApp.swift`、`Views/WorkspaceView.swift` |
| Rust egui Desktop | `Devices` 设备 · `Host` 本机被控 · `Workspace` 终端与文件 · `AgentHub` Agent 桥接 · `Settings` 设置 | `ViewMode::RemoteSession` 原生远控 HUD | `WorkspaceSubTab`（Terminal/PortsAndSocks5/FileManager）、`HostSubTab`、`SettingsSubTab`、`ControlCenterTab` | `apps/aether-desk/src/main.rs`、`src/ui_panels.rs` |

**规范结论**：PC 最终版与 RN 的 4 入口是可执行布局真源；Android/iOS/egui 的 3 或 5 入口属于平台实现差异。后续产品决策应选定“统一业务域 + 平台适配”的路线，不应在文档中把某一端 Tab 数描述为全端强制。

## 3. 路径分层模型（频率 × 深度 × 风险）

| 层级 | 定义 | 目标时延/层级 | 典型路径 |
| --- | --- | --- | --- |
| **L0 核心高频** | 每次打开应用都可能使用；中断即影响主价值 | 首屏 ≤ 2 次点击/轻触；连接 ≤ 3 步；可单手完成移动主 CTA | 启动、连接最近设备、扫码/深链配对、预览选中、进入/退出远控、挂起/继续 |
| **L1 常用扩展** | 每周/每日使用；需要少量配置或状态管理 | 一级入口或 1 层 BottomSheet/二级页；返回不丢上下文 | 节点拓扑、会话舱、本机被控 Host、Agent 派发与审批、设置四域、主题/遥测/更新 |
| **L2 低频进阶** | 排障、深度操作或 setup 时使用 | 收敛到“高级工具/工作区/诊断”二级入口；不占首屏主视觉 | PTY、端口转发、文件传输、白名单、本机名片、新设备编辑、诊断导出、画质/帧率/多屏细调 |
| **L3 安全与破坏性** | 变更信任边界、远端状态或不可逆数据 | 显式确认/审批，展示对象与影响；提供取消、拒绝、回退或恢复 | 删除设备、远程电源、强制断开、隐私覆写、风险工具审批、白名单增删、安装更新/重启 |

### 3.1 分层红线

- 不允许把 L3 操作藏在无标签图标、长按或滑动快捷手势中。
- 不允许让 L2 工具占据移动端底部主导航；RN 已将 `pty/ports/files/diagnostics` 收敛到 `tools` BottomSheet，应保持这一方向。
- 不允许把 L0 主 CTA 埋入二级设置；移动端主操作使用 48px 触控高度。
- 任何错误/取消/超时都必须能回到上一稳定状态；已发生副作用但结果未知时，先对账再重试。

## 4. 全用户路径矩阵

> 每条路径给出：入口 → 前置 → 主流程 → 分支/错误/恢复 → 退出状态。当前实现与建议在“现状/简化”列区分。

### 4.1 L0 核心高频路径

| ID | 路径 | 入口与前置 | 主流程 | 分支/错误/恢复 | 退出与状态 |
| --- | --- | --- | --- | --- | --- |
| P0-01 | 启动与落地首屏 | 启动 App；已完成/未完成本地配置 | 加载配置 → 恢复主题 → 启动本机 Host（若 auto-start）→ 探测已保存设备 → 落到工作台/连接 Tab | 配置加载失败：保留默认值并提示可重试；更新检查只在后台非阻塞执行；桥接/启动异常写入错误状态 | 首屏可用；后台探测继续；不因更新检查阻塞进入 |
| P0-02 | 添加/配对设备（扫码/链接） | 顶栏扫码、工作台“添加/配对”、移动端“扫码”、深链 `aether://pair`/`aether://connect` | 打开 Modal/BottomSheet → 展示本机码或粘贴/扫描 `aether://connect?...` → 解析并校验 EndpointId → 保存 `SavedHost`/探测 → 提示成功 | URI 非法/过期：就地错误，不写入；重复设备：聚焦已有项；`connect` 深链可直接进入连接；用户取消关闭弹层 | 设备出现在列表；保持原选中或聚焦新设备；失败不改变列表 |
| P0-03 | 选择设备并预览 | 工作台/设备 Tab；已有设备 | 点击设备卡/行 → 高亮选中并联动 Inspector（PC 仅工作台/拓扑）或移动 Hero 预览 → 显示在线/离线、最近连接 | 离线：显示待机/禁用连接但允许打开详情；探测失败：保留旧状态+重试；无可选设备：空态引导添加 | 选中态持久于当前视图；不误触发连接 |
| P0-04 | 从预览进入远控 | 已选在线设备；PC 工作台双击预览面或点“全屏远控”；移动端点行尾“连接”或 48px 主按钮 | 校验权限/在线 → 建立会话 → 切沉浸远控（隐藏 Shell/Tab）→ 绑定输入/显示 → 显示 HUD | 连接中：可取消；失败：回到原视图并显示原因与重试；只读/权限不足：进入后可看但输入禁用并说明；多屏默认首屏 | 进入 `activeViewer`；原页面状态保留，便于退出返回 |
| P0-05 | 远控内切换屏幕/切换 HUD | `activeViewer` 已连接；多屏列表非空 | 点击屏标签/显示器选择器 → 请求/绑定目标显示 → 更新宽高比与关键帧；PC 可切换 36px 顶栏/灵动微点；移动顶部药丸 | 显示器离线/列表变化：回退有效屏并提示；切屏失败保留当前画面；极简模式仍保留可恢复微点 | 当前屏与 HUD 状态更新；不重建身份/不丢设备 |
| P0-06 | 挂起返回 vs 彻底断开 | 沉浸远控中；移动顶栏“挂起返回”、底部“断开”；PC 返回/退出 | 挂起：保留后台会话并返回主壳，首页/会话舱显示可继续提示条；断开：确认后结束会话、清理输入与媒体、回主壳 | 断开失败：保留会话并提示重试；后台被远端断开：清活动会话并保留原因；输入在会话结束后必须停止 | 挂起：会话存活在会话舱；断开：无活动会话、错误可重试 |
| P0-07 | 继续/结束挂起会话 | 移动会话舱或首页活跃条；存在挂起会话 | 查看会话卡（对端/开始时间/状态）→ 继续远控恢复沉浸层；或彻底结束并释放 | 会话已过期/对端离线：标灰并允许清理；恢复失败保留会话条目并提示重试 | 恢复后回到原会话；结束则从会话舱移除 |

### 4.2 L1 常用扩展路径

| ID | 路径 | 入口与前置 | 主流程 | 分支/错误/恢复 | 退出与状态 |
| --- | --- | --- | --- | --- | --- |
| P1-01 | 节点拓扑查看与快捷远控 | PC 侧栏 `topology`；至少有一台已保存/发现节点 | 进入全宽拓扑 → 按全部/在线/含 Agent 筛选 → 点击节点联动 Inspector → 点“远程控制”连接选中节点 | 空拓扑：引导添加设备；节点离线：禁用连接；Agent 发现慢：保留本地节点快照并可刷新 | 返回工作台保持选中设备；拓扑筛选可重置 |
| P1-02 | 本机被控 Host 开关与状态 | PC 侧栏底部 Host 卡；egui `Host`；移动顶部角色“本机被控”/设置 Host 组 | 查看 `stopped/starting/listening/connected/error` → 开启/关闭服务 → 展示地址/白名单/当前控制端 | 启动失败：显示 `error.message` 并可重试；关闭服务会断开当前控制端需确认；切换角色不丢其他设置 | 状态以 `HostStatus` 为准；不把“已启动”误写为“已连接” |
| P1-03 | 白名单/授权设备管理 | PC Host/egui Access；移动 `whitelist` Sheet；设置 Host 组；前置为掌握本机 Host | 查看已授权 Peer 与权限矩阵 → 添加/导入 Peer → 配置 `PeerPermissions`（桌面、输入、剪贴板、音频、文件、端口、终端、防窥、电源、Agent）→ 保存/移除 | 非法 ID：拒绝；权限默认最小必要；电源默认 false；移除立即生效但不断已有会话（需明确提示） | 返回 Host 页显示更新后的授权列表 |
| P1-04 | 修改 Agent/HITL 设置 | 设置 Agent 组 / RN `agents` Tab / PC `agents` 路由 | 查看本机 Agent、暴露范围、自动唤醒、端口、超时 → 启停或编辑（codex-cli/claude-cli/agy-cli/a2a-http/custom-cli） | 配置校验失败：保留输入并指出字段；保存失败：显示重试，不静默丢改；关闭 `auto_approve` 后高风险必须走人工审批 | 设置落盘；已运行任务继续由任务状态流汇报 |
| P1-05 | 发起跨设备 Agent 任务 | Agent 路由；有本机或远端在线 Agent | 选/确认目标 → 输入指令（可选附件）→ 发送 → 任务进入 `submitted/working/input-required/...` → 流式查看输出 → 完成/失败/取消 | 目标离线：禁止发送或排队前说明；流中断：以 `getTask` 对账而非盲目重发；取消：调用 cancel 并等待终态；文件先 stage 为 artifact | 任务记录保留于最近任务；可再次查看/继续上下文 |
| P1-06 | 处理 HITL 工具审批 | PC Agent 路由/Inspector；移动 Agent 路由；存在 pending 请求 | 展示来源/目标设备、动作类型、风险等级、命令或摘要 → 用户选择“拒绝”或“放行一次” | 过期：标 expired 并禁用操作；拒绝/放行需幂等，重复点击不能重复执行；重连后从快照恢复 pending；critical 必须强确认 | 请求变为 approved/denied/expired；任务继续或终止 |
| P1-07 | 角色分层设置导航 | PC `settings` 四页；移动设置四组 `viewer/host/agent/appearance` | 先明确角色再修改；Viewer 设置连接他人时默认；Host 只影响本机被连接；App 含主题/遥测/配对/更新；Diagnostics 含导出与工作区工具 | 修改单机覆写只写 `PerHostViewerOverrides`；恢复沿用被控端默认需可撤销；配置保存失败顶部告警并可“重新保存” | 返回后生效；不要修改被控端 Host 原始配置 |
| P1-08 | 主题/外观/遥测开关 | 顶栏主题按钮或 设置→App/Appearance；任意主界面 | 切换 system/dark/light 或快速双态；切换右下角遥测浮层、HUD 风格 | 本地存储受限：仍应用当前会话但提示不持久；浅色主题下远控画布/遥测/安全浮窗仍强制暗色 | 立即生效并保存配置 |
| P1-09 | 检查与应用更新 | 后台静默检查；顶部更新横幅或 设置→App | 发现新版本 → 展示当前/目标版本 → 用户点击“立即应用内升级” → 下载/校验/安装 → 提示重启 | 用户关闭只忽略当前 tag；校验失败/网络中断：展示错误并允许重试；安装中禁用重复点击；重启由用户确认 | 更新状态机停止在成功/错误；不静默重启 |

### 4.3 L2 低频进阶路径

| ID | 路径 | 入口与前置 | 主流程 | 分支/错误/恢复 | 退出与状态 |
| --- | --- | --- | --- | --- | --- |
| P2-01 | PTY 无画面终端 | egui `Workspace→Terminal→PtyShell`；iOS Workspace 终端；Android Workspace 远程终端；移动 `tools` BottomSheet 入口 | 选择目标/建立隧道 → 打开 PTY → 键入/输出 → 关闭终端 | 未连接设备：先引导连接；Shell 退出：显示退出原因并可重开；输出过多：滚动保留尾部并允许复制脱敏文本 | 关闭后释放 PTY 句柄；不默认杀其他会话 |
| P2-02 | 端口转发 / SOCKS5 | egui `PortsAndSocks5`、iOS/Android 端口映射、移动 `tools` | 新建本地/反向转发 → 填本地端口、远端目标/端口 → 启动 → 显示运行/错误 → 停止 | 端口占用/绑定失败：指出端口并保留表单；越权/LAN 目标未允许：拒绝并解释 `TunnelCapabilities`；断线自动停并提示 | 停止后释放监听；不自动改系统全局代理 |
| P2-03 | 远程文件管理 | egui `FileManager`、iOS/Android 文件页、移动 `tools` | 浏览远端目录 → 上传/下载/新建目录 → 查看传输进度 → 取消/重试 | 大文件中断：保留可重试条目，不覆盖同名文件；无权限：显示被控端拒绝原因；本地删除远端文件必须二次确认 | 退出保留当前目录；传输记录标记终态 |
| P2-04 | 导出脱敏诊断包 | PC Diagnostics 折叠区；移动 `tools` 高级工具；egui Settings Diagnostics | 选择导出 → 生成脱敏包/审计日志 → 展示路径/分享入口 | RN 当前为预览占位且明确“未生成文件”，不能宣称已生成；生成失败可重试；用户取消不创建文件 | 成功显示真实路径/摘要；不把预览当成功 |
| P2-05 | 本机名片/共享链接 | PC Pair Modal；移动 `my-card` / `pair` Sheet；egui 共享链接 | 打开本机名片 → 展示/复制 `aether://connect?...` 或二维码 → 提示仅对受信对象共享 | Host 未 listening 时无 direct 地址：仍可显示可用的 relay/身份字段并提示服务未开；复制失败提供手动选择 | 关闭后剪贴板保留（由用户主动复制）；不自动发送 |
| P2-06 | 单机覆写细调 | PC Inspector `overrides`；设置 Viewer；移动 Control Center；egui 设备控制面板 | 选设备 → 调整画质、帧率、显示缩放、音频、剪贴板、防窥、只读 → 先应用当前会话（若支持）→ 仅写该设备覆盖 → 可恢复默认 | 会话中后端不支持实时调整：不伪装成功，提示返回设备设置；写入失败：回滚 UI 到旧值并告警；覆写不得改 Host 默认 | 重连沿用该设备覆盖；点“恢复沿用被控默认”清空覆盖 |
| P2-07 | 防窥与锁本地输入 | 远控/被控设置；`PrivacyScreensaverSettings` | 选择自动开启、锁本地输入、模式（black/color/text/image）、标题/副标题、颜色、图片适配 → 生效 → 本机紧急解除 | 图片路径失效回退文本/纯色；本地解锁热键必须可用；如被锁定键鼠，物理鼠标可操作 Safety Orb 改权/断开 | 防窥状态在画布/HUD 明示；断开后按配置恢复 |
| P2-08 | 被控安全小浮窗（Safety Orb） | 被控态默认显示；PC Sidebar/设置/远控入口；Android `HostSafetyOrbOverlay` | 显示 46pt 本机独享浮窗 → 展开查看当前控制端/权限 → 改权（只读/防窥等）或强制断开 → 可吸边/半隐藏 → 设置中可关闭 | 远端输入不得点击 Orb；关闭浮窗需可在设置中重新开启；强制断开无确认？应二次确认并说明会话将被结束 | 浮窗状态与设置一致；断开会话并释放远端输入 |

### 4.4 L3 安全、破坏性高风险路径

| ID | 路径 | 入口与前置 | 主流程 | 确认/取消/恢复 | 审计与失败 |
| --- | --- | --- | --- | --- | --- |
| P3-01 | 删除已保存设备 | PC 工作台设备卡删除按钮/移动设备管理；设备已保存 | 点删除 → 居中确认 Modal/Alert → 展示设备名/EndpointId → 取消或删除 | 破坏性：默认焦点在取消；删除只移除控制端记录，不影响远端 Host/审计；误删可重新配对 | 删除期间若有活动会话，应提示会断开或阻止并说明 |
| P3-02 | 远端电源操作 | Control Center/设备控制；需 `PeerPermissions.power_control=true` 且用户具备 `allow_power_control` | 选择 Lock/Sleep/Restart/Shutdown → 二次确认（重启/关机更强）→ 发送 → 等待结果 | 不可用/无权限：不显示为可执行；网络未知：以对端状态/连接断开对账，禁止盲目重发 | 记录请求者/动作/时间；失败显示原因 |
| P3-03 | 会话中隐私覆写/强制断开 | Host 侧 Safety Orb 或控制端 Control Center | 展开 Orb → 调整权限/开启强制断开 → 二次确认 → 执行 | 本机物理鼠标始终可操作；远端输入拦截；取消不改变当前会话 | 结果同步到 Host 状态与远端 privacy state |
| P3-04 | 编辑/移除白名单授权 | Host Access/移动 whitelist | 选择 Peer → 修改 `PeerPermissions` 或移除 → 展示受影响能力与当前会话影响 → 保存/移除确认 | 移除应撤销后续连接；是否立即踢下线需明确文案；误删可重新授权但原会话不保证恢复 | 写入失败保留原行并告警；不静默部分生效 |
| P3-05 | HITL 高风险工具放行 | Agent pending 请求，risk=high/critical | 阅读命令预览/来源/目标 → 点击放行一次 → 执行结果回传 | 默认拒绝，不提供“永久放行”；critical 需额外确认或二次输入；请求过期自动禁用 | 幂等处理重复点击；失败不自动重试副作用动作 |
| P3-06 | 应用更新与重启 | 更新横幅/设置 App | 校验摘要 → 安装到新启动环境 → 询问是否重启 | 用户取消重启继续当前版本；安装失败保留旧版本；不在有活动远控/未保存配置时无提示重启 | 更新进度可见；重启前提示活跃会话会中断 |

## 5. PC 与移动端链路简化方案

### 5.1 PC（Web/Tauri 与 egui 对齐目标）

1. **首屏只保留一条主路径**：工作台以“添加/配对 → 选设备 → 预览 → 全屏远控”为骨架；拓扑用于关系理解与快捷连接，不并列抢主 CTA。
2. **上下文收敛到 Inspector**：右侧 252px Inspector 只在 `workbench` / `topology` 且已选设备时显示，固定三 Tab `overrides / telemetry / agent`；切到 `agents` / `settings` 自动隐藏并保留选中设备。
3. **命令入口补高频，不替代导航**：`Ctrl+K` 搜索设备/Agent/命令；“扫码配对”放顶栏；不把低频工具塞入顶栏。
4. **工作区从设置中解耦（待实现）**：当前 Web 把 `WorkspaceView` 折叠在 Diagnostics 中且是占位能力介绍。建议把“终端/端口/文件”明确标为“未在此端启用”或迁移为独立二级工作区入口；不要用能力文案伪装已完成交互。
5. **egui 与新 PC 壳统一术语**：将 egui 的 5 入口中的 `Devices / Workspace / AgentHub` 与最终版 4 路由建立映射文档；`Host` 在最终版可收敛到设置 Host 组与侧栏 Host 卡，但须保留显著入口。
6. **远控态全屏唯一主画布**：隐藏所有主壳；36px 顶栏与灵动微点二选一，退出/返回永远可达；遥测卡 8 行且 `pointer-events: none`。

### 5.2 移动端（RN / Android / iOS 对齐目标）

1. **顶栏二元角色清晰**：`连接远端` / `本机被控` 为对称分段；“工具”“扫码”保持文字+图标，不用纯省略号。
2. **一屏完成预览与连接**：Hero 大预览 + 清晰节点列表；点行只切预览并高亮“预览中”，点“连接”/48px 主按钮才进入远控，避免误触直连。
3. **风险与进度不抢首页**：Agent 独立 Tab 承载 HITL 与任务流；待审徽标显示数量；会话舱独立 Tab 承载挂起会话，显示活跃数徽标。
4. **会话舱语义唯一**：顶栏“挂起返回”只保活不销毁；底部“断开”负责结束。返回首页显示活跃会话提示条（继续远控/结束），避免后台会话“消失”。
5. **设置四组固定**：`viewer` / `host` / `agent` / `appearance`；角色标题带一句话副作用说明；iOS/Android 原生分组行最小高度 50dp/pt。
6. **高级工具 BottomSheet 收敛**：`pty / ports / files / diagnostics` 统一进入 `tools`；未实现项明确标注“未在此版本启用/仅预览”，不得呈现为已可执行。
7. **控制中心单机覆写**：仅改当前设备的 `PerHostViewerOverrides`；提供“沿用被控端默认”和清晰的“仅本次/记住此设备”状态反馈，禁止改写远端 Host 默认。

### 5.3 跨端统一的状态/反馈约定

| 场景 | 必需呈现 | 禁止 |
| --- | --- | --- |
| 加载 | 骨架/进度 + 可取消（若可取消） | 只有旋转图标且阻塞所有操作 |
| 空态 | 解释原因 + 首选动作（如“添加设备”） | 空白页或只有错误码 |
| 离线 | 设备名保留 + 离线状态 + 重试/唤醒（若支持） | 隐藏设备或让“连接”看似可点 |
| 连接中 | 明确对端、阶段、取消按钮 | 重复点击创建多个会话 |
| 成功 | 结果对象/新状态可见，不依赖 Toast 作为唯一证据 | 只弹“成功”但界面未更新 |
| 失败 | 用户可读原因 + 重试/返回；保留输入 | 静默失败、无限转圈、自动重复副作用 |
| 危险确认 | 对象、影响、取消/确认均清晰；危险按钮不与主 CTA 混淆 | 默认聚焦危险按钮、同色并排误触 |

## 6. 安全、权限与隐私路径规则

1. **控制端覆写与被控端默认严格隔离**：`SavedHost.viewer_overrides` 只属于控制端该设备；任何远控操作都不能写回远端 Host 默认配置。
2. **PeerPermissions 是能力上限**：UI 必须先读取权限再决定按钮可用性；即使 UI 可点，SDK/FFI 层仍必须拒绝未授权或只读输入。
3. **只读与防窥优先于交互便利**：`view_only=true` 时所有输入、剪贴板、电源动作禁用；`privacy_screen` 生效时在画布与 HUD 明示。
4. **46pt Safety Orb 为被控端最后控制面**：始终位于最顶层、仅本机物理输入可操作、拦截远端点击；即使锁键鼠防窥也可本地改权/断开。
5. **Agent 零信任 HITL**：只读发现可自动；`shell_exec / file_write / remote_power / privacy_override / agent_dispatch / port_forward` 中高风险动作遵守审批卡契约，拒绝/过期状态不可被自动放行覆盖。
6. **凭据不外露**：EndpointId 可展示但复制需用户主动；中继 token、Agent auth token、诊断原包等不得进入普通 UI 文本、截图分享或日志。

## 7. 现状缺口与优先级

| 优先级 | 缺口 | 证据 | 建议 |
| --- | --- | --- | --- |
| P0 | Web `WorkspaceView` 为能力占位，与 DESIGN 的完整终端/文件描述不一致 | `apps/web-desktop/src/views/SettingsView.tsx` 折叠展示；未见 PTY/文件实现 | 标注当前端边界，或实现后再统一文案 |
| P0 | 会话内覆写与设置态覆写路径分离，可能与“记住设备”语义不一致 | `Modals.tsx::applyControlCenterOverride` 调 `updateSessionOverrides` 后写 store；`SettingsView`/`DeviceInspector` 直接 `updateHostViewerOverrides` | 明确“仅当前会话/记住该设备”，统一失败回滚与持久化触发点 |
| P0 | RN `tools` 中诊断仅为预览占位 | `MobileSheets.tsx` 显示“诊断导出预览，未生成文件” | 保留显式未实现标识，或接入真实导出 |
| P1 | Android/iOS/egui 一级入口与 RN/Web 4 入口不一致 | 3 Tab / 5 入口见第 2.2 节 | 产品确认目标 IA；在未统一前采用业务域映射与交叉链接测试 |
| P1（已解决） | DESIGN 文案曾写 `16:10`，与可执行令牌 `16 / 9.5` 冲突 | `design/DESIGN.md` 第 4.2/5 节 vs `packages/tokens/src/index.ts` | 已统一为 `16 / 9.5` 并同步 OpenDesign 镜像；`verify-ux-docs` 硬失败防回退 |
| P1 | 旧 SDK 文档写 `0.5.1`，现源码 `0.8.4` | `docs/CROSS_PLATFORM_SDK.md`、`docs/pico-spatial-sdk-contract.md` vs `apps/android/aether-client-sdk/build.gradle.kts` | 以 `0.8.4` 写新契约；旧文档另开清理任务 |
| P2 | 移动端高级工具在 RN/Android/iOS 的落地程度不同 | RN BottomSheet 入口、Android/iOS Workspace 子页 | 统一入口心智与“可用/未实现”状态标识 |

## 8. 验证与未验证边界

- 已核对：可执行布局/令牌、各端路由/导航/主要视图、Zod 契约、Android SDK 版本与 API、旧文档冲突。
- 本轮交付为文档与离线一致性校验，不改业务代码、不改生效配置、不部署、不外发。
- 未验证：真机触控/手势、iOS/Android 实际构建与签名、Tauri/egui 实机排版、真实 P2P/中继断线与重连、Pico 空间窗口热切、真实 Agent CLI 与远端工具执行。
- 后续验收应覆盖：连接/取消/断线重连、挂起/恢复/结束、只读与防窥、覆写“仅本次/记住”、白名单撤销、HITL 拒绝/过期/重复点击、更新中断恢复。

## 9. 源码依据索引

- 布局/令牌：`packages/ui-shared/src/layout-spec.ts`、`packages/ui-shared/src/recipes.ts`、`packages/tokens/src/index.ts`、`design/tokens.css`
- Web/Tauri：`apps/web-desktop/src/App.tsx`、`components/TitleBar.tsx`、`components/SidebarNav.tsx`、`views/*.tsx`、`components/Modals.tsx`
- Mobile RN：`apps/mobile-rn/app/_layout.tsx`、`app/{index,agents,sessions,settings}.tsx`、`src/components/MobileSheets.tsx`、`src/components/MobileImmersiveRemote.tsx`
- Android/iOS/egui：`apps/android/app/src/main/java/com/aetherdesk/MainActivity.kt`、`apps/ios/AetherDesk/AetherDeskApp.swift`、`apps/ios/AetherDesk/Views/WorkspaceView.swift`、`apps/aether-desk/src/main.rs`、`apps/aether-desk/src/ui_panels.rs`
- 契约：`packages/contracts/src/config.ts`、`runtime.ts`、`agent-hub.ts`
