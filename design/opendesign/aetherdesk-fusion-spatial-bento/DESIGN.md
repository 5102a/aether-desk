# AetherDesk Fusion · Spatial Bento Glass (A+E 融合旗舰设计系统)

> **核心架构**：融合 **方案 E（空间悬浮毛玻璃 + 左侧悬浮药丸 Dock + 远控灵动玻璃顶岛）** 与 **方案 A（非对称 Bento 空间矩阵拼图 + 高效率信息重心）**，提供 **Spatial Dark（深空钛晶）** 与 **Porcelain Glass（瓷白通透）** 双主题同源规范。
> **覆盖五端**：Windows · macOS · iOS · Android · Web

## Design Philosophy & A+E Spatial Fusion

- **空间层级（来自 E）**：去原生丑边框与重压感贴边硬栏；桌面端左侧采用 **54px 悬浮毛玻璃药丸 Dock**，卡片与浮层采用 1px 顶部光学高光折射边（`inset 0 1px 0 rgba(255,255,255,0.18)`）与适度景深毛玻璃。
- **内容效率（来自 A）**：主工作区采用 **非对称 Bento 拼图网格**——左侧大号「最近常连设备实时预览 Hero 卡」+ 右上「本机被控状态与一键防窥磁贴」+ 右下「无画面隧道/终端快捷磁贴」+ 下方其余设备精简条卡；一眼锁定高频动作。
- **远控双态顶栏**：默认采用 **UU 远程风格 36px 融合多屏标签顶栏**（通过 `top_inset_px` 零像素遮挡远端菜单栏），并可在「控制中心」一键切换为 **E 风格悬浮灵动玻璃顶岛** 实现 100% 满屏沉浸。

## Iconography System (100% Lucide Standard)

全五端统一采用 **Lucide** 开源线性图标库（ISC License，`24×24` viewBox），**严禁混用 Emoji、系统杂乱符号（⚙/🔊/⊞）或不同线宽图标**：

- **描边规范**：统一 `stroke-width: 1.75px`、`stroke-linecap: round`、`stroke-linejoin: round`、`fill: none`。
- **三阶光学尺寸**：
  - `14px`：微标、胶囊内图标、盾牌、下拉箭头（配合 `11–12px` 字号）
  - `16px`：按钮、顶栏屏幕标签、控制中心设置行、输入框前缀（配合 `12.5–13px` 字号）
  - `18–20px`：左侧悬浮 Dock 导航图标、iOS/Android 底部导航栏图标
- **桌面端 Rust 实现映射**：将核心 24 个 Lucide SVG 路径编译为静态矢量绘制器（或轻量 SVG 图标集），与 iOS SwiftUI / Android Compose / Web Lucide 保持 100% 像素造型一致。

## Typography, Type Styles & 3-Weight Discipline

### 字体栈（CJK + Latin + Tabular Mono）
- **UI Sans**：`"Inter", "SF Pro Text", "Segoe UI Variable", "MiSans", "PingFang SC", "Noto Sans SC", "Microsoft YaHei UI", sans-serif`
- **Telemetry / Code Mono**：`"JetBrains Mono", "SF Mono", "Cascadia Mono", Consolas, monospace`，强制 `font-variant-numeric: tabular-nums`。

### 严格三阶字重（彻底禁用 700/800 发糊粗体）
| 字重 | 语义层级 | 使用场景 |
|---|---|---|
| `400 Regular` | 辅助与正文 | 说明文字、副标题、未选中导航、遥测次级标签 |
| `500 Medium` | 交互与标签 | 所有按钮文案、屏幕标签、设置项标题、等宽实时数值（中文字体下最干净高级） |
| `600 SemiBold` | 焦点与标题 | 页面主标题、设备主名称、主 CTA、大号核心 KPI 读数 |

### 字体样式（字号 / 行高 / 字距）
- **Page Title**：`20px / 600 / lh 1.25 / ls -0.02em`
- **Card Title**：`14px / 600 / lh 1.35 / ls -0.01em`
- **Body / Control**：`13px / 500(按钮) or 400(正文) / lh 1.48 / ls 0`
- **Caption / Meta**：`11.5px / 400 / lh 1.42 / ls 0`
- **Telemetry Mono**：`11px / 500 / lh 1.42 / ls -0.01em / tabular-nums`

## Control Proportion Matrix (Font ↔ Control Size Ratio)

建立严格数学比例关系，杜绝「字太小框太大」或「文字顶边发挤」：

| 控件规格 | 高度 | 字号 | 字高比 | 图标 | 水平内边距 | 圆角 | 典型组件 |
|---|---|---|---|---|---|---|---|
| **XS 微标** | `22px` | `11px` | `50%` | `12px` | `8px` | `999px` | RTT 延迟、P2P 标签、防窥徽章 |
| **SM 紧凑** | `28px` | `12px` | `43%` | `14px` | `10px` | `7px` | 远控顶栏按钮、多屏标签、控制中心分段项 |
| **MD 标准** | `34px` | `13px` | `38%` | `16px` | `14px` | `9px` | 卡片按钮、输入框、下拉框、次级操作 |
| **LG 强调** | `40px` (移动 `48px`) | `14px` | `35%` | `17px` | `16px` | `11px` | Hero 主连接 CTA、iOS/Android 主按钮 |

## Component-Scoped Spacing Grammar (内紧外松)

不同组件按亲密性分级使用独立间距，不再全站套同一个固定 padding：
- `--gap-inline: 6px` — 图标与紧邻文字之间（按钮、标签、胶囊内部）
- `--gap-control: 8px` — 同组相邻控件之间（如「连接」与「终端」按钮）
- `--gap-grid: 12px` — Bento 网格相邻卡片间隙（移动端 `10px`）
- `--pad-card-sm: 14px` — 常规 Bento 磁贴与设备条卡内边距
- `--pad-card-lg: 18px` — Hero 主卡片与「控制中心」浮层内边距
- `--gap-section: 18px` — 不同功能区块之间的呼吸间距

## Color Tokens (Spatial Dark + Porcelain Light)

- **Spatial Dark（默认主推）**：画布 `#0A0E17` · 玻璃卡 `rgba(22, 29, 44, 0.72)` · 抬升 `rgba(34, 44, 66, 0.68)` · 顶高光 `rgba(255,255,255,0.16)` · 主色天青蓝 `#38BDF8 → #3B82F6` · P2P 直连绿 `#34D399`。
- **Porcelain Light（日间浅色）**：画布 `#F3F6FB` · 玻璃白卡 `rgba(255, 255, 255, 0.86)` · 顶栏 `#E6EDF7` · 边框 `rgba(15, 23, 42, 0.08)` · 主色铬蓝 `#2563EB` · P2P 直连绿 `#16A34A`。
- **右下角半透明遥测浮层**：双模式下统一采用 `rgba(10, 14, 22, 0.62)` + `backdrop-filter: blur(12px)` + 鼠标穿透（`pointer-events: none`），保证在任意远端壁纸上保持 AAA 清晰度。

## Five-Platform Layout & Role Separation

- **Windows / macOS**：定制无边框窗（36px 融合顶栏，macOS 交通灯融于左上，Windows 右上自绘 1.5px 矢量 `— □ ×`）+ 左侧悬浮药丸 Dock + Bento 主工作区；远控时支持「UU 融合顶栏」与「灵动玻璃顶岛」一键切换。
- **iOS / Android**：保留 Bento 双列磁贴与大 Hero 设备卡 + 底部悬浮毛玻璃胶囊导航（Android 严格满足 48dp 触控热区）；远控页配备极简悬浮药丸顶条、快捷修饰键条与触控板/虚拟鼠标切换。
- **Web**：零安装浏览器主控台，同源 Bento 仪表盘 + 画面/无画面终端分屏协作。
- **角色分层**：主界面与设置明确隔离 **控制端设置（Viewer）**、**被控端与服务（Host）**、**应用常规（App）**、**诊断与审计（Diagnostics）**。
