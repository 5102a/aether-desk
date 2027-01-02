# AetherDesk

[English](README.md) · 简体中文 · [GitHub 在线完整文档](https://github.com/5102a/aether-desk/blob/main/README.zh-CN.md)

AetherDesk 的核心能力是**多端远控**：远程连接桌面、打开终端和传输文件，优先低延迟与高性能。底层 Rust 引擎优先建立点对点直连；两台设备无法直连时，也可以使用自建中继。Agent 能力只提供**标准化跨设备 Agent 通道**（发现、目录、送达、回执与审批票据），不做编排，支持 CLI、MCP、Skill、SDK 与 GUI/Desktop 接入；职责边界见 [ADR-0001](docs/adr-0001-agent-channel-boundary.md)。

首次使用请先[选择平台和安装包](#下载与安装)，也可以先[在本地试运行命令行](#本地构建与验证)，无需连接其他设备。请只操作你有权控制的系统。

## 下载与安装

以[发布页](https://github.com/5102a/aether-desk/releases)中各版本实际提供的文件为准。将 `<tag>` 替换为带前缀 `v` 的完整标签。CI 产物仅供测试。

| 平台 | 安装包与使用限制 |
| --- | --- |
| Windows x86_64 | 验包后运行 `AetherDesk-<tag>-windows-x86_64-setup.exe`。可选的被控服务以 LocalSystem 身份运行。仅作控制端时无需安装此服务。 |
| macOS | Apple 芯片选择 `AetherDesk-<tag>-macos-arm64.dmg`，Intel 选择 `AetherDesk-<tag>-macos-x86_64.dmg`。将应用拖入“应用程序”。被控端采集屏幕需要屏幕录制权限，远程输入需要辅助功能权限。 |
| Linux x86_64 | 将 `AetherDesk-<tag>-linux-x86_64.tar.gz` 解压到独立目录。目前 Linux 被控端没有实时画面采集。输入依赖 X11 的 `xdotool`，暂不支持原生 Wayland 输入。 |
| Android arm64 | 只有发布说明明确列出 Android 且能核实发行者时，才考虑安装 `AetherDesk-<tag>-android-arm64.apk`。相机用于扫码。共享屏幕需系统录屏授权和前台服务，远程触控和返回、主页等导航操作需要辅助功能。 |
| iOS 与 iPadOS | 目前提供源码构建。CI 验证未签名的 arm64 真机应用。安装需要签名和设备授权，局域网连接需允许访问本地网络。 |

### 安装前验包

1. 从同一版本下载目标文件、`SHA256SUMS.txt` 和平台对应的第三方声明。核对文件名及完整的 SHA-256 摘要。将 `FILE` 替换为下载路径。PowerShell 使用 `Get-FileHash -Algorithm SHA256 -LiteralPath FILE`，macOS 使用 `shasum -a 256 FILE`，Linux 使用 `sha256sum FILE`。
2. 摘要一致不足以确认发行者身份。核对源码提交和[发布来源证明](.github/workflows/release/README.md)。缺少应有的证明或操作系统拒绝安装时，请停止。
3. Android 还要运行 `aapt dump badging FILE` 确认包名为 `com.aetherdesk`，并使用 Android SDK Build Tools 35.0.0 运行 `apksigner verify --verbose --print-certs FILE`。只有退出码为 0 且签名证书 SHA-256 与独立可信来源公布的发行指纹一致，才可安装。

更新中断时保留原应用和数据。桌面端另行验证完整安装包，需要恢复时使用可信程序和配套配置副本，避免混用不同版本的文件。Android 请勿卸载或清除应用数据。

## 首次连接

同一局域网里的 Mac 和 Windows 电脑都可作为被控端或控制端。Mac 与 Mac、Windows 与 Windows 的操作相同。

1. **被控端**打开「添加设备」，开启本机被控，点「允许发现 2 分钟」。保持窗口打开。此时本机会在局域网内公布名称、设备 ID 和本地连接地址。
2. **控制端**打开「添加设备」，点「查找附近设备」。核对目标后点「添加并申请」。找不到设备时，可在被控端展开「本机配对链接和二维码」，把链接粘贴到控制端。
3. **被控端本人**通过可信渠道核对申请方的完整设备 ID，选择「确认配对」或「拒绝」。确认后对方可查看屏幕、操作键鼠、同步音频和剪贴板、读写文件、执行命令、转发端口、使用防窥与已开放的 Agent 服务。只与完全信任的设备配对。
4. 控制端从工作台连接。配对长期有效，断线或重启后无需再次申请。被控端可在「设置 → 本机被控与设备配对」里解除配对，同时断开该设备的桌面和隧道。反向连接需另一端单独确认。删除已保存设备只影响本机通讯录和专属设置。

关闭添加窗口会停止公开发现。发现、分享链接或保存设备均不授权。待处理申请在连接中断或十分钟后失效。被控期间请先断开远控，再由本机本人确认。配对不会改变全局服务、系统权限、只读模式、局域网目标策略或任务审批，不会启动端口转发、网关或新增电源与审计权限。

旧设备保留原限制和到期时间。原先只能查看或操作桌面的设备，可在被控端选择「更新配对」后确认一次，也可以由控制端在「设备 ID 与配对」里重新申请。已过期或解除的设备请重新申请。无界面被控端核对身份后可运行 `aether-viewer peer add <ID> --confirm-pairing`，解除用 `aether-viewer peer remove <ID>`。桌面被控服务运行时请在其界面管理。控制端若另建过 `cli.key`，它与桌面是不同身份。需要使用已配对的桌面身份时，显式传入 `--use-device-key`，不要让两个进程以相同身份同时注册中继。

同一网络仍找不到设备时，请检查本地网络权限、无线客户端隔离和防火墙。跨网时双方需要可用的网络路径。终端连通却没有画面时，请检查屏幕录制权限和直连状态。桌面媒体默认不走中继（`allow_relay_media = false`）。桌面会话意外掉线会自动重试最多三次，可随时取消。主动断开或明确拒绝授权会结束会话。

## 本地构建与验证

在仓库根目录运行命令。通过 [rustup](https://rustup.rs/) 安装 Rust 1.95 或更高版本（依赖 MSRV；`rust-toolchain.toml` 固定工具链 1.100.1）、`rustfmt` 和 `clippy`，另需 Python 3.11 或更高版本。Windows 需要 MSVC 和 Windows SDK，macOS 需要 Xcode Command Line Tools，Linux 依赖见 [CI](.github/workflows/ci.yml)。首次构建可能联网下载依赖。

```sh
cargo test --locked -p aether-protocol --test compat_vectors
cargo run --locked -p aether-viewer -- --help
```

预期协议兼容测试通过，控制端打印用法后退出。两条命令均不会启动远程会话。用以下命令构建桌面应用和两个命令行工具。

桌面端仅使用 Tauri。请先安装 Node.js 22 和项目指定的 pnpm。Linux 还需要 CI 列出的 WebKitGTK 等开发包。构建会将网页资源嵌入程序，直接运行 `target/debug/AetherDesk`（Windows 加 `.exe`）。发布构建加 `--release`。

```sh
python3 scripts/build_desktop.py
```

在 macOS 上，`bash scripts/macos-update-app.sh` 会构建 release 二进制并原地更新 `/Applications/AetherDesk.app`（`--no-launch` 不自动打开应用）。本地构建默认使用 ad-hoc 签名，内容未变化时跳过更新与签名，因此不会访问登录钥匙串；重建改变了二进制后，macOS 可能再次询问一次屏幕录制与辅助功能权限。若希望多次构建保持稳定的 TCC 身份，可先运行一次 `--create-cert`，再设置 `AETHER_MAC_SIGN_ID="AetherDesk Local Signing"`。

运行 `python scripts/verify.py` 完成工作区检查。定位失败时也可以分步执行。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
python scripts/verify.py --static-only
```

开发 [Android](apps/android/README.md) 需要 JDK 17、Android SDK 35、NDK r27 和 `cargo-ndk`。开发 [iOS](apps/ios/README.md) 需要 macOS、Xcode 和 XcodeGen。

验证 Android 前，可先[离线安排 SDK 补测顺序](docs/sdk-regression.md)。保留完整构建和测试计划。

## 核心特性

- **传输**。`DirectP2p` 使用 QUIC 数据报、SIMD 自适应前向纠错和单程时延反馈。启用中继媒体时，`RelayFallback` 使用可逐帧取消的流，不再叠加这层前向纠错。强制中继探测见[自建中继指南](deploy/relay/README.md)。
- **桌面视频**。最初面向 Windows RTX 4090 控制端访问 Apple M2 Pro Mac 的编程场景。编码能力由两端协商，Apple 芯片配置支持 HEVC 10-bit 4:2:0，兼容的 Windows NVENC 被控端还可协商 4:4:4。`StillRefinement` 可以为静止文字补发无损 RGB 图像。
- **无画面访问**。`aether-tunnel/1` 支持 `exec` 执行命令、`shell` 交互式 PTY（如 `zsh` 或 `pwsh`，可运行 `vim` 和 `tmux`）、`forward -L` 或 `-R` 正反向 TCP 转发，以及支持 BLAKE3 或 SHA-256 完整性校验的 `push` 和 `pull` 文件传输。无需开启 SSH 服务，默认只允许转发到回环地址。

## 仓库结构

[crates](crates/) 包含协议、传输、媒体、平台适配、渲染、会话核心与 UniFFI 桥接层。[apps](apps/) 包含 Tauri + HeroUI 桌面应用、被控端与控制端命令行工具、Kotlin/Compose Android 应用和 SwiftUI iOS 应用。另见[图标](assets/icon/)、[打包脚本](packaging/)、[架构规格书](docs/SPEC.md)和[安装恢复指南](docs/installation.md)。

## 开发部署与许可

`aether-viewer service install` 会在 macOS 创建 LaunchAgent。[Windows 双机开发脚本](scripts/dual-dev-test.ps1) 接受 `-Target` 和 `-RemoteRepo`，也可使用 `AETHERDESK_TEST_TARGET` 和 `AETHERDESK_MAC_REPO`。请只在获准的隔离测试设备上运行。脚本默认会构建和安装 Windows 程序，可能停止本地应用和服务。它还会在 Mac 上拉取代码、构建、替换并重新签名应用，在有配置文件时启用被控端自启动，并重启应用。指定 `-SkipMacDeploy` 时只需提供目标。再加 `-SkipWindowsBuild` 可同时跳过本机安装。远程会话测试仍会执行。

## 安全与隐私说明

会话数据采用端到端加密。直连文件传输和端口转发可使用 AES-256-GCM 加密的 TCP 通道，密钥通过已认证的 QUIC 连接协商。中继可观察地址、时间和流量大小。桌面端检查更新时会访问 GitHub 或配置的清单服务器。桌面配置保存时省略中继令牌。移动端默认和专属令牌只在内存中使用，重启后请在设置或设备详情重新输入。中继 URL 中不要嵌入令牌。请保护设备密钥、备份和邀请链接，旧文件或分享链接可能仍含凭据。

普通故障请在 [Issues](https://github.com/5102a/aether-desk/issues) 提供版本、平台和复现步骤。桌面诊断包会脱敏常见标识、令牌、主目录和 IPv4 地址，分享前仍需人工检查。漏洞请按[安全指引](SECURITY.md)[私密报告](https://github.com/5102a/aether-desk/security/advisories/new)。

请阅读[贡献指南](CONTRIBUTING.md)、[行为准则](CODE_OF_CONDUCT.md)和[第三方告知](THIRD_PARTY_NOTICES.txt)。工作区软件包可选择 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 许可。软件许可不授予 AetherDesk 名称或标志的商标使用权。
