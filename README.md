# AetherDesk

跨平台、超低延迟、端到端 P2P 优先的自研远程控制引擎与多端应用，采用 **路线 A2** 架构：**Rust + `iroh 1.5` QUIC 双轨传输 + SIMD FEC + OWD 延迟梯度控速 + 混合写代码锐利管线 + `wgpu` 统一零拷贝渲染**。

> 完整架构设计（v2.0 / 路线 A2）、硬件能力矩阵、二进制协议定义、双轨传输与拥塞控制、跨系统键鼠映射、安全模型与五端演进路线详见 [docs/SPEC.md](docs/SPEC.md)。

## 核心特性

- **一期优先场景**：Windows（RTX 4090）控制端 ↔ macOS（Apple Silicon M2 Pro）被控端，满足高强度远程写代码办公。
- **双轨自适应传输（路线 A2）**：
  - **`DirectP2p` 模式**：QUIC Datagram + `reed-solomon-simd`（AVX2/Neon）自适应 FEC + OWD 单程延迟梯度控速（防止 QUIC 拥塞控制引入排队延迟）；
  - **`RelayFallback` 模式**：自动关闭 FEC（避免在可靠 TCP/TLS 443 中继上浪费冗余带宽），切至 MoQ 风格**按帧可取消的单向 QUIC Stream**，新帧到达直接取消过期旧帧。
- **混合写代码锐利画质**：
  - 动态画面走全硬件编码（Mac M2 Pro 跑 `HEVC 10-bit 4:2:0`，Win 4090 Host 原生跑 `HEVC 4:4:4`）；
  - 停手静止 150–250ms 后自动下发无损 RGB 脏区补帧（`StillRefinement`），写代码字体 100% 像素级锐利。
- **无画面零信任隧道（`ALPN aether-tunnel/1`）**：
  - 与远程桌面复用同一条 Ed25519 鉴权 + P2P 打洞 / 私有中继 QUIC 隧道，无需开启系统 SSH 或配置路由器；
  - 支持 **TCP 正向/反向端口转发**（`forward -L / -R`）、**流式远程命令执行**（`exec`）、**原生交互式 PTY 终端**（`shell`，支持 `zsh`/`pwsh`/`vim`/`htop`/`tmux`）与 **SHA-256 校验双向文件快传**（`push` / `pull`）；
  - 被控端支持独立实时权限开关（端口转发默认仅限 `127.0.0.1`，可按需放开局域网目标）。
- **全端统一内核**：桌面端（Win / Mac / Linux，统一 `wgpu` 渲染）与移动端（Android / iOS，经 `UniFFI` 桥接）共享同一套 Rust 协议、传输与加密引擎。

## 仓库结构

```text
aether-desk/
├── docs/SPEC.md               # 完整技术规格书（v2.0 / 路线 A2）
├── crates/
│   ├── aether-protocol/       # 二进制帧格式、位深/4:4:4 协商、OWD 探针、静止 RGB 补帧、跨平台键鼠协议
│   ├── aether-transport/      # iroh 1.5 QUIC 双轨传输、Ed25519 身份与 ACL、SIMD FEC 编解码器
│   ├── aether-media/          # 零拷贝帧抽象、抓屏/硬编/硬解 Trait、OWD 延迟梯度控速与静止补帧调度
│   ├── aether-platform/       # Windows / macOS / Linux 原生采集、编解码、虚拟屏与键鼠注入桥接
│   ├── aether-core/           # 会话编排、硬件能力交集协商与强类型配置模型
│   └── aether-mobile-ffi/     # Android (Kotlin) / iOS (Swift) UniFFI 共享绑定层
├── apps/
│   ├── aether-desk/           # 一体化原生桌面图形客户端（Host + Viewer，egui + wgpu）
│   ├── aether-host/           # 被控端命令行守护进程（Mac / Win / Linux）
│   ├── aether-viewer/         # 控制端命令行 / 独立窗口工具（Win / Mac / Linux）
│   ├── android/               # Android 原生客户端（Kotlin + Jetpack Compose + MediaCodec + 16 KB UniFFI）
│   └── ios/                   # iOS / iPadOS 原生客户端（Swift + SwiftUI + VideoToolbox/Metal + UniFFI）
├── assets/icon/               # 应用图标（PNG / Windows ICO）
├── packaging/                 # Windows Inno Setup (.iss) 与 macOS (.dmg) 打包脚本
└── deploy/relay/              # 私有 iroh-relay + Caddy TLS 443 部署套件
```

## 本地构建与验证

- **Rust 工具链**：Rust `>= 1.91`（匹配 `iroh 1.5` MSRV，通过 [rustup](https://rustup.rs/) 安装）。
- **Windows**：Visual Studio 2022 Build Tools（MSVC + Windows 10/11 SDK）。
- **macOS**：Xcode Command Line Tools（用于 `ScreenCaptureKit` / `VideoToolbox` / `Metal` / `CGEvent` 桥接）。

```bash
# 零参数本地完整验收（格式化 + Clippy 严检 + 锁定依赖测试 + 静态安全/防旁路自检）
python scripts/verify.py

# 或分步执行 Cargo 检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

## 安全与隐私说明

- **默认拒绝白名单**：Host 强制校验对端 Ed25519 `EndpointId` 白名单（空白名单默认拒绝全部连接），所有 P2P 与自建中继流量全程走 QUIC TLS 1.3 端到端加密。
- **凭据不落盘**：`relay_token` 支持通过 `AETHER_RELAY_TOKEN` 环境变量或 `--relay-token` 参数注入（兼容读取旧配置），但绝不明文重新写入 `app-config.json`。
- **诊断包脱敏**：内置导出诊断包会自动脱敏设备名、EndpointId、Bearer/Relay Token、用户主目录路径与 IPv4 地址。
- **漏洞上报**：请通过 [SECURITY.md](SECURITY.md) 中列出的 GitHub Security Advisories 私密上报通道提交，勿在公开 Issue 披露。

## 下载与安装

> **Android 暂停安装 v0.5.1**。该版本 APK 与校验清单一致，但签名验证失败。即使下载页或第三方更新工具仍列出此包，也请取消安装，保留现有应用和数据。见 [验包与恢复说明](apps/android/README.md#安装与恢复)。桌面端使用独立的更新包。

仓库已内置 [ci.yml](.github/workflows/ci.yml) 与 [release.yml](.github/workflows/release.yml)（GitHub Actions 自动构建原生桌面安装包与 `SHA256SUMS.txt`）：

- **直接安装产物**：
  - Windows x86_64：`AetherDesk-<tag>-windows-x86_64-setup.exe`（Inno Setup 6 图形安装向导）
  - macOS Apple Silicon (M1–M4)：`AetherDesk-<tag>-macos-arm64.dmg`（拖入 Applications 即装即用）
  - macOS Intel：`AetherDesk-<tag>-macos-x86_64.dmg`
- **发版方式**：打语义化版本 Tag 并推送（或在 GitHub Actions 手动触发 `Release` 工作流）：
  ```bash
  git tag -a v0.2.0 -m "Release v0.2.0"
  git push origin v0.2.0
  ```

## 开发部署与许可

macOS 通过 `aether-viewer service install` 根据已安装的程序位置和当前用户目录生成 LaunchAgent。Windows 双机开发脚本使用 `-Target` 和 `-RemoteRepo`，也可通过 `AETHERDESK_TEST_TARGET` 和 `AETHERDESK_MAC_REPO` 设置，跳过 Mac 部署时只需指定目标。

工作区 Cargo 包声明 `MIT OR Apache-2.0`，可选择 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。参与贡献请阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 与 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)，第三方素材和组件见 [第三方告知](THIRD_PARTY_NOTICES.txt)。软件许可证不授予 AetherDesk 名称或标志的商标使用权。
