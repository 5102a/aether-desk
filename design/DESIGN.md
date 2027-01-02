# AetherDesk Minimal UI Design System v3.0 · Simple, Direct, Clean

> **权威真源（Single Source of Truth）**：本规范取代 v2.0 **AetherDesk Fusion · Spatial Bento Glass**，固化 **AetherDesk** 在 Windows · macOS · Linux · Web · iOS · Android 全端的极简工具型 UI：简单、直接、清爽。
> **核心理念**：只服务「连接 — 看到 — 控制 — 断开」主路径。删除悬浮毛玻璃药丸 Dock、非对称 Bento 矩阵、右下角 8 行遥测卡、动效玻璃顶岛等装饰性结构；采用平面中性灰表面、单列或简网格、充足留白与克制圆角。
> **历史包**：`design/opendesign/aetherdesk-fusion-spatial-bento/` 已归档（deprecated），仅保留文件契约镜像，不作为验收依据。

---

## 1. 设计原则

1. **简单**：一屏一个主任务；连接入口不超过三步；低频能力收进设置或控制中心。
2. **直接**：状态用文字与单一色点表达；不使用玻璃、模糊、渐变、发光、浮动岛装饰。
3. **清爽**：平面中性灰底 + 细边框；内容区充足留白；圆角克制在 6–12px（胶囊仅用于状态与图标按钮）。
4. **克制**：单一强调色；语义色只用于成功、警告、危险；不堆叠彩色 Chip。
5. **一致**：五端共享语义 Token 与组件清单，平台只做布局适配。

---

## 2. 架构契约与跨端统一边界

### 2.1 UI 层统一栈
- **Desktop & Web (`apps/web-desktop` + `apps/desktop-tauri`)**：HeroUI v3 (`@heroui/react` + `@heroui/styles`) + Tailwind CSS v4 + `@aetherdesk/tokens` + `@aetherdesk/ui-shared` + `@phosphor-icons/react`。
- **Mobile (`apps/mobile-rn`)**：HeroUI Native (`heroui-native`) + Uniwind + Tailwind CSS v4 + Expo New Architecture (Fabric / JSI) + `@aetherdesk/tokens` + `@aetherdesk/ui-shared` + `phosphor-react-native`。
- **共享语义层**：`@aetherdesk/tokens`（中性灰双模式色板、字号、控件高度、间距、动效）与 `@aetherdesk/ui-shared`（`tailwind-variants` 配方、A2A 任务状态与工具风险映射）作为全端单一真源，由 `pnpm verify:tokens` 自动校验零漂移。

### 2.2 严禁跨越的原生零拷贝热路径
跨端 UI 统一绝不以牺牲底层实时性能为代价，以下热路径必须 100% 驻留 Rust / 原生层：
- **媒体与传输**：Iroh QUIC P2P / 中继传输、`aether-protocol`、桌面端 `aether-renderer` (`wgpu`)、Android `HardwareVideoDecoder` (`SurfaceView`)、iOS `VideoToolboxRenderer` (`Metal`)。
- **高刷输入与系统服务**：桌面/移动 HID 键鼠事件直通、Android `AetherHostProjectionService` & `AetherAccessibilityService`。
- **被控端安全小浮窗（46pt Host Safety Orb）**：进入被控态默认于本机最顶层原生窗口渲染，强制拦截远端输入点击，即使在锁定键鼠防窥态下本机物理鼠标仍可随时改权或一键断开。

---

## 3. 不可违背的 5 项 UI 细节红线

1. **统一图标库 — Phosphor Icons Regular v2.1.1**
   - 全端统一使用 Phosphor Icons Regular（`256×256` 光学网格、均匀圆润描边）；严禁 Emoji、杂乱 Unicode 符号或混用其他图标库。
   - 载体：Web/Tauri 使用 `@phosphor-icons/react`；Mobile 使用 `phosphor-react-native`。
   - 光学尺寸：`12px`（微标）· `14px`（紧凑按钮/顶栏）· `16–18px`（标准按钮/卡片标题）· `19px`（移动底部导航）。
   - 官方品牌图标全端统一为 **Spatial Portal Prism**（`assets/icon/aether-desk.svg`）。

2. **统一字体栈与等宽数字纪律**
   - **UI Sans**：`"Inter", "SF Pro Text", "Segoe UI Variable", "MiSans", "PingFang SC", "Noto Sans SC", "Microsoft YaHei UI", sans-serif`
   - **Mono**：`"JetBrains Mono", "SF Mono", "Cascadia Mono", Consolas, monospace`
   - 所有 RTT、FPS、码率、丢包、会话时长、EndpointId、A2A 任务 ID 强制 `font-variant-numeric: tabular-nums`。

3. **字体大小 ↔ 控件高度比例（4px 栅格）**
   | 规格 | 高度 | 移动触控高度 | 字号 | 图标 | 水平内边距 | 圆角 | 典型场景 |
   |---|---:|---:|---:|---:|---:|---:|---|
   | **XS 微标** | `22px` | `22px` | `11px` | `12px` | `8px` | `999px` | RTT、在线状态、防窥徽章 |
   | **SM 紧凑** | `28px` | `32px` | `12px` | `14px` | `10px` | `6px` | 远控控制条按钮、多屏标签、工具条 |
   | **MD 标准** | `34px` | `38px` | `13px` | `16px` | `14px` | `8px` | 卡片按钮、输入框、下拉选择器 |
   | **LG 强调** | `40px` | `48px` | `14px` | `17px` | `16px` | `10px` | 主连接 CTA、移动单手主操作 |

4. **间距语法（内紧外松）**
   - `--gap-inline: 6px`：图标与紧邻文字
   - `--gap-control: 8px`：同组相邻控件
   - `--gap-grid: 12px`（移动 `10px`）：网格卡片间隙（兼容旧键名 `bentoGridGap`）
   - `--pad-card-sm: 14px`：列表行、普通卡片内边距
   - `--pad-card-lg: 18px`：主卡片、弹窗内边距
   - `--gap-section: 18px`：跨区块留白

5. **严格三阶字重（禁用 700/800）**
   - **`400 Regular`**：正文、副标题、未选中导航、辅助说明
   - **`500 Medium`**：按钮文案、标签、设置项标题、等宽数值、状态胶囊
   - **`600 SemiBold`**：仅页面主标题（`20px / lh 1.25 / ls -0.02em`）、设备名与主 CTA

---

## 4. 色彩、双模式与表面

### 4.1 中性灰双模式
- **深色（默认）**：画布 `#0F0F11` · 表面 `#18181B` · 次级表面 `#202024` · 前景 `#F4F4F5` · 次前景 `#D4D4D8` · 弱化 `#A1A1AA` · 边框 `#2E2E33` · 强调 `#5B7CFA` · 成功 `#4ADE80` · 警告 `#FBBF24` · 危险 `#F87171` · AI `#A78BFA`。
- **浅色**：画布 `#FAFAFA` · 表面 `#FFFFFF` · 次级表面 `#F4F4F5` · 前景 `#18181B` · 次前景 `#3F3F46` · 弱化 `#71717A` · 边框 `#E4E4E7` · 强调 `#4C6EF5` · 成功 `#16A34A` · 警告 `#B45309` · 危险 `#DC2626` · AI `#7C5CFF`。
- **模式跟随**：`<meta name="color-scheme" content="light dark">` 为默认；设置页提供「跟随系统 / 浅色 / 深色」三态。

### 4.2 强制暗色表面（仅两处）
- **远控视频画布**：`#0B0B0D`，与主题无关，保证任意远端壁纸上的可读性。
- **46pt 被控安全小浮窗**：`#17171A`，与主题无关；样式简化为平面圆形 + 细边框，保留本机独享点击与强制断开能力。
- 通过 `.surface-always-dark { color-scheme: only dark }` 隔离，不再包含遥测浮层。

### 4.3 禁止的装饰
- 禁止 `backdrop-filter` 毛玻璃、渐变背景、发光阴影、悬浮玻璃岛、右下角 8 行遥测卡。
- 动效仅保留 `150ms` 快速反馈与 `220ms` 布局过渡（`cubic-bezier(0.2, 0, 0, 1)`），响应 `prefers-reduced-motion: reduce`。
- 弹窗使用原生语义 + HeroUI `Modal.Backdrop variant="opaque"`，居中、平面、细边框。

---

## 5. 组件清单

| 组件 | 规范 |
|---|---|
| `panelCard`（旧名 `bentoCard` 保留兼容） | 平面 `bg-ad-surface` + 1px `border-ad-border`；普通 `10px` 圆角 / `14px` 内边距；主卡 `12px` 圆角 / `18px` 内边距；无投影 |
| `devicePreviewCard` | 设备网格卡；选中仅用 `border-ad-accent`，无外发光 |
| `controlSurface` | 四档高度与圆角严格对应控件比例表 |
| `statusPill` | 22px 胶囊；中性底 + 语义色文字/细边框；等宽数字可选 |
| `hitlApprovalCard` | 10px 圆角；按风险等级使用语义色浅底与边框 |
| `mobileSettingsGroup` / `mobileSettingsRow` | 原生分组列表；行高 ≥ 50px |
| `safetyOrbSurface` | 46×46 圆形、平面深色底、细边框，无发光 |
| 连接进度卡 | 居中平面卡片：设备名 + 3 步进度（核对设备 → 建立加密连接 → 等待远端画面）+ 取消连接 |
| 远控最小控制条 | 36px 高、平面深色；返回、设备名、屏幕标签、只读状态、控制中心、行内 RTT/FPS、断开连接 |

---

## 6. 三屏布局语法

### 6.1 设备列表（首页 / 连接入口）
- 36px 平面顶栏（全局搜索 `Ctrl+K`、扫码配对、主题切换、上下文配置开关；macOS 避开原生窗口按钮）+ 190px 左侧导航 + 主内容区。
- 主内容：标题与「探测在线 / 添加设备」操作行；设备以单列或简网格（≥660px 时 2 列、`16 / 9.5` 预览比例）排列。
- 设备卡只展示：在线点、设备名、系统、RTT/状态、平面预览占位、主连接按钮、次要操作（配对/删除）。
- 右侧 252px 设备 Inspector 仅在工作台与拓扑页出现，提供「覆写 / 遥测 / Agent」三页签；在 Agent 与设置页隐藏。

### 6.2 连接中（配对 / 握手 / 进度）
- 全窗口居中平面卡片，隐藏侧栏与设备列表，减少干扰。
- 三步进度：`1 核对设备与权限` → `2 建立加密连接` → `3 等待远端画面`；当前步骤高亮，已完成为勾选。
- 展示设备名与截断 EndpointId；提供「取消连接」并保持可键盘聚焦。
- 配对申请（被控端）使用居中模态，展示对端完整 ID、权限范围与「拒绝 / 确认配对」。

### 6.3 远控中（画面 + 最小控制条 + 安全断开）
- 全窗口远控画布铺满；顶部 36px 最小控制条，平面深色，无玻璃、无悬浮岛。
- 控制条：`返回工作台`、设备名、只读/防窥状态、多屏标签（`屏 1 · 主显示器` 等）、`控制/覆写中`、可选行内 `RTT · FPS`、`断开连接`。
- 不渲染右下角 8 行遥测卡；不渲染 99% 微点/悬浮顶岛；`show_live_stats_overlay` 仅控制控制条内的行内状态。
- 等待首帧/重连/只读提示使用居中平面卡片，提供重试与断开。
- 46pt 安全小浮窗入口保留在右上角（平面圆形），弹窗内提供「解除防窥黑屏」与「本机强制断开远控」。

---

## 7. 角色分层与单机覆写

- 严格隔离 **控制端（Viewer）**、**被控端与服务（Host）**、**应用常规（App）**、**诊断与审计（Diagnostics）**。
- 首次连接沿用被控端默认；控制端修改防窥、画质、帧率、音频、剪贴板、只读后仅写入 `PerHostViewerOverrides`，不篡改被控端默认配置；控制中心提供「恢复沿用被控默认」。

---

## 8. 校验与治理

- `pnpm verify:tokens`：校验 `design/design-tokens.json`、`design/tokens.css`、`design/DESIGN.md`、归档镜像与 `@aetherdesk/tokens` 同步，拦截 700/800 字重。
- `node scripts/verify-ux-docs.mjs`：校验文档、Token、布局与 SDK 版本一致。
- `python3 -I -B scripts/verify_design_system_contracts.py --check`：校验 `contracts/design-system.lock.json`。
- `python scripts/verify.py --static-only`：离线静态边界检查。
- 前端门禁：`pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build`。
