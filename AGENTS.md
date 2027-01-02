# AetherDesk — 项目工程与 UI 设计准则

本文件固化 **AetherDesk** 项目的官方设计系统与工程约定。所有面向 Desktop（Windows / macOS / Linux）、Mobile（iOS / Android）与 Web 的 UI 改动必须严格遵守以下准则。

## 工程交接与验证

- 开始或接手时核对任务版本、负责人、工作树及未完成的 PR，记录基线和候选提交。版本变化后重验受影响项。
- [技能清单](.harness/skills.json) 记录已评估的目录 SHA-256。按需用于会话交接、工程体检、质量验证和复盘。另记实际读取的版本，缺失或不符时注明缺口。清单本身不能证明加载成功。
- 从仓库根目录运行 `python scripts/verify.py --static-only`，新增文件先暂存。此检查离线验证清单结构、入口和静态边界，无需安装外部技能。目录内容由维护者另行比对。
- 按[贡献指南](CONTRIBUTING.md#verification-and-merge)执行完整验证与独立复核。核对最新提交的 Fast Gate、三端桌面、Android、iOS 和 CI Complete。可选云评审不能替代必需检查。区分桌面构建测试、Android 调试 APK 与 SDK AAR、Apple 未签名 iOS 构建。交付时核对实际制品及摘要，未实测的签名、真机安装或运行标为未验证。
- 出现漏检、返工或证据冲突时复盘。只保留脱敏的最小反例、预期与实际、命令和退出码、责任范围及复验条件，区分项目、环境、权限和技能问题。

## 1. 官方 UI 设计系统（已固化真源）

- **标准方案**：**`AetherDesk Fusion · Spatial Bento Glass（A+E 融合旗舰版）`**
- **权威规范**：
  - [design/DESIGN.md](design/DESIGN.md)（完整设计哲学、五端布局语法与交互规范）
  - [design/tokens.css](design/tokens.css)（全端语义 Token 契约，含 Spatial Dark + Porcelain Light 双模式）
  - [design/design-tokens.json](design/design-tokens.json)（机器可读 Token 真源）
  - [design/opendesign/aetherdesk-fusion-spatial-bento/](design/opendesign/aetherdesk-fusion-spatial-bento/)（OpenDesign `od-design-system-project/v1` 完整设计系统包）

## 2. 不可违背的 5 项 UI 细节红线

1. **统一图标库（Phosphor Icons Regular v2.1.1）**：
   - 全五端统一使用 **Phosphor Icons Regular** 矢量图标字体（`256×256` 光学网格、圆润均匀描边），**严禁使用 Emoji、杂乱 Unicode 符号或粗糙手绘折线**（如 `⚙`、`🔊`、`⊞`、`📁`、`▭`）。
   - 桌面端由 `apps/desktop-tauri` 承载 `apps/web-desktop`，图标统一使用 `@phosphor-icons/react`。
   - 光学尺寸严格分级：`12px`（微标）、`14px`（紧凑按钮/顶栏）、`16–18px`（标准按钮/卡片标题）、`19px`（悬浮 Dock / 移动底部导航）。
2. **统一字体栈**：
   - Latin / UI：`Segoe UI Variable` / `SF Pro` / `Inter`（优先加载系统变量无衬线字体，而非粗糙老字体）。
   - CJK 中文：`Noto Sans SC` / `MiSans` / `PingFang SC` / `Microsoft YaHei UI`。
   - 遥测与代码：`Cascadia Mono` / `JetBrains Mono` / `SF Mono` / `Consolas`，所有延迟、帧率、码率、时长、ID 强制等宽对齐（`tabular-nums`）。
3. **字体大小 ↔ 控件高度黄金比例（4px 栅格）**：
   - **XS 微标/胶囊**：高 `22px` · 字 `11px` · 图标 `12px` · 水平内边距 `8px` · 圆角 `999px`
   - **SM 紧凑工具**：高 `28px` · 字 `12px` · 图标 `14px` · 水平内边距 `10px` · 圆角 `7px`
   - **MD 标准控件**：高 `34px` · 字 `13px` · 图标 `16px` · 水平内边距 `14px` · 圆角 `9px`
   - **LG 主 CTA / 移动触控**：高 `40px`（移动 `48px`）· 字 `14px` · 图标 `17px` · 水平内边距 `16px` · 圆角 `11px`
4. **字体样式与组件级差异化间距（内紧外松）**：
   - 主标题 `18–20px`（行高 `1.25`、字距 `-0.02em`），正文 `13px`（行高 `1.48`），辅助 `11.5px`。
   - 图标 ↔ 文字 `6px`、同组控件 `8px`、Bento 网格间距 `12px`（移动 `10px`）、小卡内边距 `14px`、Hero 大卡/控制中心内边距 `18px`、跨区块间距 `18px`。
5. **三阶克制字重**：
   - 仅使用 **`400 Regular`（正文/次信息）· `500 Medium`（按钮/标签/设置项/等宽读数）· `600 SemiBold`（仅页面标题、设备名与主 CTA）**，禁止全屏滥用粗黑体。

## 3. 核心架构与交互规范

- **桌面窗口**：macOS 左上角使用系统原生窗口按钮，Windows 右上角使用自绘窗口按钮。36px 工具栏支持拖动，不展示品牌名和图标。
- **A+E 融合空间布局**：桌面端主界面采用「左侧悬浮毛玻璃药丸 Dock + 非对称 Bento 空间矩阵」；远控模式支持 **UU 风格 36px 融合多屏标签顶栏**（通过 `top_inset_px` 零遮挡远端菜单）与 **E 风格悬浮灵动玻璃顶岛** 在「控制中心」内一键切换。
- **右下角实时数据传输面板**：半透明等宽 8 行遥测卡，强制鼠标穿透（`interactable(false)` / `pointer-events: none`），可在控制中心与设置中随时开关。
- **角色配置严格分层与覆写优先级**：始终清晰区分 **控制端设置（Viewer）**、**被控端与服务（Host）**、**应用常规（App）** 与 **诊断与审计（Diagnostics）**。首次连接某台被控端时优先沿用被控端默认配置；控制过程中对可覆写项（防窥开关、画质、帧率、音画、剪贴板、只读）的调整仅保存在控制端该设备的专属覆盖记录（`PerHostViewerOverrides`）中，二次及后续连接由该覆盖项优先生效，绝不篡改被控端原始配置。
- **官方品牌图标与被控安全小浮窗**：全端统一使用 **Spatial Portal Prism** 官方 Logo（[assets/icon/aether-desk.svg](assets/icon/aether-desk.svg)）；进入被控状态时默认在被控端显示仅本机有权限点击的 46pt 安全小浮窗（拦截远端输入点击，本地物理鼠标即便在锁定键鼠防窥状态下也可操作，支持吸边半隐藏、快捷改权与强制断开，可在设置中关闭）。
- **弹窗优先交互与扫码/共享链接**：添加设备、添加授权、扫码分享与重启/关机等高风险或表单操作优先采用居中模态弹窗，支持 `aether://connect?...` 共享链接与跨端二维码扫描/识别连接。
- **长期演进方向（多端多设备互联 + 多形态接入 + 标准化 Agent 通道）**：AetherDesk 以多端远控为核心，演进为跨公网/局域网的多端多设备零信任互联网络，提供 CLI、MCP、Skill、SDK 与 GUI/Desktop 多形态接入，并只提供标准化跨设备 Agent 通道（发现、目录、送达、回执与审批票据）；不做编排、会话生命周期、任务看板、模型选择、并发上限或排队，详见 [ADR-0001](docs/adr-0001-agent-channel-boundary.md)。
