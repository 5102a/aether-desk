# AetherDesk Unified Design System v2.0 · Multi-Platform & AI-Native Spec

> **权威真源（Single Source of Truth）**：本规范固化 **AetherDesk** 在 **Windows · macOS · Linux · Web · iOS · Android** 全端统一的设计语言、工程 Token 契约、AI-Native 交互语法与原生效能隔离边界。
> **核心理念**：以 **AetherDesk Fusion · Spatial Bento Glass** 为默认基准美学，融合 **HeroUI v3（Web / Tauri Desktop）** 与 **HeroUI Native + Uniwind（iOS / Android）** 双轨跨端渲染，并面向 **万物互联网关与多设备 Agent 路由枢纽** 演进。

---

## 1. 架构契约与跨端统一边界（Plan B + Native Hot-Paths）

### 1.1 UI 层统一栈
- **Desktop & Web (`apps/web-desktop` + `apps/desktop-tauri`)**：HeroUI v3 (`@heroui/react` + `@heroui/styles`) + Tailwind CSS v4 + `@aetherdesk/tokens` + `@aetherdesk/ui-shared` + `@phosphor-icons/react`。
- **Mobile (`apps/mobile-rn`)**：HeroUI Native (`heroui-native`) + Uniwind + Tailwind CSS v4 + Expo New Architecture (Fabric / JSI) + `@aetherdesk/tokens` + `@aetherdesk/ui-shared` + `phosphor-react-native`。
- **共享语义层**：`@aetherdesk/tokens`（颜色、字号、控件高度、组件级间距、动效弹簧）与 `@aetherdesk/ui-shared`（`tailwind-variants` 配方、A2A 任务状态与工具风险映射）作为全端单一真源，由 `pnpm verify:tokens` 自动校验零漂移。

### 1.2 严禁跨越的原生零拷贝热路径
跨端 UI 统一**绝不以牺牲底层实时性能为代价**，以下热路径必须 100% 驻留 Rust / 原生层，严禁经过 WebView / JS Bridge 传递视频帧或高频键鼠包：
- **媒体与传输**：Iroh QUIC P2P / 中继传输、`aether-protocol`、桌面端 `aether-renderer` (`wgpu`)、Android `HardwareVideoDecoder` (`SurfaceView`)、iOS `VideoToolboxRenderer` (`Metal`)。
- **高刷输入与系统服务**：桌面/移动 HID 键鼠事件直通、Android `AetherHostProjectionService` & `AetherAccessibilityService`。
- **被控端安全小浮窗（46pt Host Safety Orb）**：进入被控态默认于本机最顶层原生窗口渲染，强制拦截远端输入点击，即使在锁定键鼠防窥态下本机物理鼠标仍可随时改权或一键断开。

---

## 2. 不可违背的 5 项 UI 细节红线

所有端、所有主题皮肤与全部 5 版交互原型均**强制**遵循以下红线：

1. **100% 统一图标库 — Phosphor Icons Regular v2.1.1**
   - 统一采用 MIT 开源 **Phosphor Icons Regular**（`256×256` 光学网格、均匀圆润描边），**严禁使用 Emoji、杂乱 Unicode 符号（`⚙` / `🔊` / `⊞` / `📁` / `▭`）或混用 Lucide/手绘折线**。
   - 载体：Web/Tauri 使用 `@phosphor-icons/react`；Mobile 使用 `phosphor-react-native`；原生桌面与离线原型使用 `apps/aether-desk/assets/fonts/Phosphor.ttf` 或官方 Regular SVG Path。
   - 四阶光学尺寸：`12px`（XS 微标/胶囊）· `14px`（SM 紧凑按钮/顶栏）· `16–18px`（MD/LG 按钮/卡片标题/表单前缀）· `19px`（悬浮 Dock / 移动底部导航）。
   - 官方品牌图标全端统一为 **Spatial Portal Prism**（`assets/icon/aether-desk.svg`）。

2. **统一字体栈与等宽遥测纪律**
   - **UI Sans**：`"Inter", "SF Pro Text", "Segoe UI Variable", "MiSans", "PingFang SC", "Noto Sans SC", "Microsoft YaHei UI", sans-serif`
   - **Telemetry / Code Mono**：`"JetBrains Mono", "SF Mono", "Cascadia Mono", Consolas, monospace`，所有 RTT、FPS、码率、丢包、会话时长、EndpointId、A2A 任务 ID 强制启用 `font-variant-numeric: tabular-nums`。

3. **字体大小 ↔ 控件高度黄金比例矩阵（4px 栅格）**
   | 规格 | 高度 | 移动触控高度 | 字号 | 字高比 | 图标 | 水平内边距 | 圆角 | 典型场景 |
   |---|---:|---:|---:|---:|---:|---:|---:|---|
   | **XS 微标** | `22px` | `22px` | `11px` | `50%` | `12px` | `8px` | `999px` | RTT、P2P 标签、防窥徽章、A2A 状态胶囊 |
   | **SM 紧凑** | `28px` | `32px` | `12px` | `43%` | `14px` | `10px` | `7px` | 远控顶栏按钮、多屏标签、工具条分段项 |
   | **MD 标准** | `34px` | `38px` | `13px` | `38%` | `16px` | `14px` | `9px` | 卡片按钮、输入框、下拉选择器、审批次按钮 |
   | **LG 强调** | `40px` | `48px` | `14px` | `35%` | `17px` | `16px` | `11px` | Hero 主连接 CTA、移动单手主操作（满足 48dp / 44pt 热区） |

4. **组件级差异化间距语法（内紧外松）**
   - `--gap-inline: 6px`：图标与紧邻文字间距
   - `--gap-control: 8px`：同组相邻控件间距
   - `--gap-grid: 12px`（移动端 `10px`）：网格相邻卡片间隙
   - `--pad-card-sm: 14px`：常规磁贴、设备条卡、列表行内边距
   - `--pad-card-lg: 18px`：Hero 大卡、控制中心与居中模态弹窗内边距
   - `--gap-section: 18px`：跨功能区块呼吸留白

5. **严格三阶克制字重（彻底禁用 `700`/`800` 发糊粗体）**
   - **`400 Regular`**：正文描述、副标题、未选中导航、遥测次级标签
   - **`500 Medium`**：全部按钮文案、屏幕标签、设置项标题、等宽实时数值、胶囊状态字
   - **`600 SemiBold`**：仅用于页面主标题（`18–20px / lh 1.25 / ls -0.02em`）、设备主名称、主 CTA 与核心 KPI 读数

---

## 3. 色彩、双模式与现代 Web CSS 规范

### 3.1 双模式同源体系 + 强制暗色表面锁
- **Spatial Dark（默认暗色）**：画布 `#0A0E17` · 玻璃面 `rgba(22, 29, 44, 0.74)` · 抬升 `rgba(34, 44, 66, 0.68)` · 主色天青蓝 `#38BDF8 → #3B82F6` · P2P 绿 `#34D399` · 告警琥珀 `#FBBF24` · 危险玫瑰 `#FB7185` · AI 靛紫 `#818CF8`。
- **Porcelain Light（瓷白日间）**：画布 `#F3F6FB` · 玻璃白卡 `rgba(255, 255, 255, 0.88)` · 抬升 `rgba(235, 241, 250, 0.85)` · 主色铬蓝 `#2563EB` · P2P 绿 `#16A34A` · 告警 `#D97706` · 危险 `#DC2626` · AI 靛紫 `#6366F1`。
- **强制暗色表面（Always-Dark Subtree）**：**远控视频画布**、**右下角 8 行遥测浮层**（`rgba(10, 14, 22, 0.64)` + `pointer-events: none`）与 **46pt 被控安全小浮窗**在日间与暗色模式下均保持 `color-scheme: only dark` 与独立暗色背景，确保任意远端壁纸上维持 AAA 级可读性。

### 3.2 现代 Web / CSS 工程标准
- **色域与模式跟随**：`<meta name="color-scheme" content="light dark">` 为默认，CSS `:root` 保持 `color-scheme: light dark` 并通过 `:has(> head > meta[name="color-scheme"][content="dark"|"light"])` 反射用户覆写；设置页提供三态（跟随系统 / 浅色 / 深色），顶栏紧凑切换提供双态（切回系统时移除本地覆盖而非锁定）。
- **级联层与无障碍**：使用 `@layer reset, tokens, base, variants, components, utilities;` 避免 BEM 权重冲突；Tabs 选中态严格绑定 `aria-selected="true"` 且**绝不**仅靠颜色区分（必须配伪元素底部/侧边 `border` 指示器，兼容强制高对比模式，且不改变字重/宽高避免抖动）。
- **弹窗与轻关闭**：Web/Desktop 模态窗采用原生 `<dialog closedby="any" aria-labelledby="...">` 配合 `showModal()`，并提供 Safari 边界点击回退；移动端映射为 HeroUI Native `BottomSheet` / `Dialog`。
- **动效纪律**：Web Motion 与 RN Reanimated 共用 `@aetherdesk/tokens` 弹簧与时长（`150ms` 快速反馈 / `220ms` 空间过渡 / `cubic-bezier(0.2, 0, 0, 1)`），全面响应 `prefers-reduced-motion: reduce`。

---

## 4. 全端统一信息架构与核心业务契约

所有端与所有设计变体必须完整承载以下 **6 大业务域**，且严守权限与数据隔离语义：

| 业务域 | 核心能力 | PC / Web 交互载体 | Mobile (iOS / Android) 交互载体 |
|---|---|---|---|
| **1. 设备总览（Home & Devices）** | 最近常连 Hero 预览、在线探活、快速连接/隧道、本机被控状态与一键防窥 | 非对称 Bento / 分栏 / 拓扑 / 多标签首页 | 大 Hero 卡 + 双列磁贴 / 清单流 + 48px 单手 CTA |
| **2. 远控画布（Remote Session）** | 硬件零拷贝多屏画面、双态 HUD（36px UU 融合多屏顶栏 ↔ 悬浮灵动玻璃顶岛）、右下角 8 行鼠标穿透遥测卡、控制中心单机覆写、46pt 本机独享安全小浮窗 | 顶栏/灵动岛一键切换 + 居中/侧滑控制中心 + 物理可点击 Safety Orb | 顶部极简药丸 + 触控板/直点切换 + 虚拟修饰键条 + BottomSheet 控制中心 |
| **3. 隧道工作区（Workspace）** | 无画面 PTY 交互终端、远程双栏文件传输（上传/下载/新建目录）、本地↔远端端口转发 | 分屏工作区或独立会话标签（`@xterm/xterm`） | 紧凑终端 + 端口卡片 + 文件列表抽屉 |
| **4. AI-Native Agent 枢纽（Agent Hub）** | 本机 A2A 桥接网关（MCP 配置一键复制）、跨网发现对端 Codex / Claude / Antigravity、实时流式任务协作、**零信任 HITL 高危工具审批卡**、`Ctrl+K` 全局命令面板 | 网关总览 + 节点路由矩阵/拓扑 + 右侧或全宽流式协同面板 + 审批弹窗 | 对话/任务流 + 横向在线节点条 + 醒目高危审批底部卡 |
| **5. 角色分层设置（Settings）** | 严格隔离 **控制端（Viewer）** · **被控端与服务（Host）** · **应用常规（App）** · **诊断与审计（Diagnostics）**；显著区分「本机默认」与「单机覆写 `PerHostViewerOverrides`」 | 四段清晰导航或分组卡片，修改远控参数绝不反向篡改 Host 默认配置 | 原生分组列表 + 分段角色切换 + 单机覆写重置入口 |
| **6. 弹窗优先流程（Modals & Pairing）** | 添加设备、`aether://connect?...` 二维码分享与扫码配对、授权白名单、重启/关机高危二次确认 | 居中 `<dialog>` 模态弹窗 | HeroUI Native `BottomSheet` + 系统相机扫码 |

### 4.1 角色分层与单机覆写（`PerHostViewerOverrides`）视觉规范
- 首次连接某被控端时，控制中心显示 `沿用被控端默认` 徽标；一旦控制端修改防窥、画质（`Smooth` / `CodingSharp` / `BandwidthSaver`）、帧率、音频、剪贴板或只读模式，立即点亮 `已启用单机覆写` 胶囊并提供「恢复沿用被控默认」一键回退，且仅落盘控制端设备覆盖记录。

---

### 4.2 最终定稿交互准则（PC 最终版 + 移动端最终版）

经过两轮方案推演与评审收敛，以下规则锁定为全端重构的**最终权威交互基线（Final Edition）**：

- **PC 端最终定稿架构（基于 F2 极简静谧骨架全面精修）**：
  1. **纯净 36px 窗口顶栏（不放页面主菜单）**：左侧品牌标识、中央 `Ctrl+K` 全局搜索框、右侧仅放扫码配对与上下文配置栏开关（仅在工作台/拓扑页显示），杜绝在窗口栏塞导航菜单的违和感。
  2. **左侧 190px 静谧文字侧栏**：承载 4 大一级模块（`工作台` · `节点拓扑` · `Agent 协作` · `角色偏好`），底部常驻「本机被控」简洁开关与 46pt 安全小浮窗入口。
  3. **工作台 2 列实时画面预览卡片网格（取消单列拉伸与底部冗余列表）**：每张卡片即一台设备，采用比例协调的 `16 / 9.5` 实时预览画幅（在线设备直出缩略预览，离线显示待机占位）。**单击卡片**选中设备并联动右侧配置面板；**点击卡片主按钮「全屏远控」或双击预览面**才进入全屏远控。
  4. **上下文绑定的右侧三项设备 Inspector（`覆写` · `遥测` · `Agent`）**：**严格只在 `工作台` 与 `节点拓扑`（存在明确选中远程节点的页面）显示**，支持一键收起/展开；在 `Agent 协作` 与 `角色偏好（设置）` 页面自动彻底隐藏，归还完整全宽阅读与协作视野。
  5. **升级版跨网路由拓扑图**：采用中心零信任网关 + 贝塞尔曲线链路 + 线上直显传输协议/RTT 标签 + 节点 Agent 与待审角标 + 筛选条（全部/在线/含 Agent），点击节点同步联动右侧三项 Inspector。
  6. **应用内全屏沉浸式远控 + 顶栏切屏**：进入远控后隐藏侧栏与右侧配置栏，100% 铺满远控画面；仅在远控态顶部融合顶栏呈现屏幕标签切换（`屏 1 / 屏 2`）与极简「← 返回 / 控制 / 收起顶栏 / 退出」，支持一键缩成 99% 纯画幅悬浮微点。

- **移动端最终定稿架构（基于 F1 空间通透骨架全面易懂化精修）**：
  1. **顶部对称双核切换 + 显性工具入口**：顶部「连接远端 / 本机被控」清晰对称；右上提供直白可读的 **`工具`**（收敛 PTY 终端、端口转发、远程文件、脱敏诊断）与 **`扫码`** 按钮，避免晦涩纯省略号图标。
  2. **大预览 Hero 卡 + 清晰「预览中」节点列表**：点击列表任意在线设备行立即在上方大预览卡切换预览（当前行高亮「预览中」状态），点击行尾「连接」或上方 48dp 主按钮直接进入沉浸远控；离线设备清晰置灰防误触。
  3. **可管理的运行中会话舱**：后台保持远控时，首页浮现带「继续远控」直达按钮的活跃会话提示条；底栏「会话舱」Tab（带实时活跃数角标）支持一键切回或彻底结束挂起会话。
  4. **独立重点板块「Agent」**：独立一级底栏入口，清晰展示待人工确认的高危 HITL 审批卡与跨机协同流，不抢占首页连接主心智。
  5. **远控态区分「挂起返回」与「彻底断开」**：顶部药丸明确标示「← 挂起返回」（保留后台会话随时切回），底部快捷条带明确文字标签（含当前触控板/直点模式状态与醒目「断开」按钮）。
  6. **原生分组移动端设置页**：采用 iOS / Android 原生分组卡片 + 通俗中文副标题 + 二级 BottomSheet（含单机覆写、白名单预览与高级工具收敛区），满足 48dp 触控热区。

---

## 5. 最终定稿原型与演进归档（Final / F1–F3 / V1–V5）

官方原型工作室（`design/prototypes/index.html`）默认直达 **最终定稿版（Final · PC + 移动端）**，同时保留「历史演进归档（F1–F3 / V1–V5）」供随时回溯对照：

| 端别 | 定稿基础 | 核心最终定稿变更 | 对应源码 |
|---|---|---|---|
| **PC 最终版** | F2 静谧工作台骨架 + F3 拓扑联动 + V5 远控顶栏切屏 | 窗口栏去菜单；工作台改为 **2 列 16 / 9.5 实时预览卡片**（无底部列表）；拓扑图升级贝塞尔链路与协议标签；右侧三项 Inspector **仅在工作台与拓扑页显示**，Agent 与设置页全宽舒展 | `design/prototypes/editions/final-edition.js` |
| **移动端最终版** | F1 空间通透 4-Tab 架构 + 原生分组设置 | 顶栏显性「工具 / 扫码」；活跃会话条区分「继续远控」与会话舱管理；节点列表高亮「预览中」+ 离线防误触；远控区分「挂起返回」与「断开」；原生分组设置全面通俗化 | `design/prototypes/editions/final-edition.js` |

---

## 6. 校验与演进治理

- **自动同步校验**：运行 `pnpm verify:tokens` 自动校验 `design/design-tokens.json`、`design/tokens.css`、`design/DESIGN.md` 与 `design/opendesign/aetherdesk-fusion-spatial-bento/*` 及 `packages/tokens/*` 的 100% 同步，并拦截 `700`/`800` 违规字重或 Lucide 图标回退。
- **全端重构门禁**：待 5 版原型定稿后，按选定方案统一重构 `apps/web-desktop` 与 `apps/mobile-rn` 页面，并执行 `pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build`、`python scripts/verify.py --static-only` 与双端实机/桌面性能核验。
