# AetherDesk 跨平台 Client SDK 架构规划（Android / XR · Apple · Windows · Linux）

本文档定义 **AetherDesk Client SDK** 的全平台统一架构、模块边界、产物形态与分阶段落地路线，使第三方应用（AI Agent 工作台、XR 空间应用、桌面客户端、移动端 App、自动化脚本与 IDE 插件）均可通过标准化 SDK 嵌入 AetherDesk 的远程桌面串流、多窗口投送、键鼠控制与无头隧道（终端 / 端口转发 / 文件传输）能力。

---

## 1. 核心设计原则（一次实现，全端复用）

```text
┌──────────────────────────────────────────────────────────────────────────────────┐
│                     宿主应用层（外部项目或 AetherDesk 自研 App）                    │
│  Android / Pico XR / Quest │ iOS / iPadOS / macOS / visionOS │ Windows │ Linux   │
└──────────────┬─────────────────────────┬─────────────────────────┬───────────┬───┘
               ▼                         ▼                         ▼           ▼
┌─────────────────────────┐ ┌─────────────────────────┐ ┌──────────────────────────┐
│ Android/XR SDK (.aar)   │ │ Apple Swift SDK (SPM)   │ │ Desktop SDK (Win / Linux)│
│ - Kotlin + StateFlow    │ │ - Swift + AsyncStream   │ │ - Rust Crate（零 FFI）    │
│ - MediaCodec -> Surface │ │ - VideoToolbox -> Layer │ │ - Python (UniFFI 原生)   │
│ - 零 Compose UI 依赖     │ │ - 零 UIKit/AppKit 锁死  │ │ - C ABI / C# / C++ / Node│
│ - KeyEvent -> USB HID   │ │ - HID 键码映射           │ │ - DX11 / VA-API / wgpu   │
└──────────────┬──────────┘ └────────────┬────────────┘ └────────────┬─────────────┘
               └─────────────────────────┼───────────────────────────┘
                                         ▼
┌──────────────────────────────────────────────────────────────────────────────────┐
│         统一 FFI 边界层（crates/aether-mobile-ffi，基于 UniFFI 0.33）              │
│  - 跨语言对象/回调契约（AetherMobileCore / Viewer / Tunnel / Host）                │
│  - 编译目标：Android .so / Apple XCFramework / Windows .dll / Linux .so           │
└────────────────────────────────────────┬─────────────────────────────────────────┘
                                         ▼
┌──────────────────────────────────────────────────────────────────────────────────┐
│          单一 Rust 核心引擎（aether-protocol · aether-transport · aether-core）    │
│  - QUIC P2P 优先打洞 + SIMD FEC + MoQ 中继可取消流                                │
│  - 主备中继优先级监管、自动故障切换与 Make-Before-Break 无感回切                   │
│  - Ed25519 零信任白名单鉴权 + TLS 1.3 端到端加密                                  │
│  - 统一归一化坐标 + USB HID Usage Page 0x07 + 无头隧道（多 PTY / 转发 / 文件）     │
└──────────────────────────────────────────────────────────────────────────────────┘
```

### 4 条不可违背的 SDK 设计约束
1. **核心逻辑 100% 收敛在 Rust**：传输、打洞、主备中继自动切换/回切、鉴权、协议协商、隧道能力只在 Rust 层写一遍，各端 SDK 绝不重造网络/协议轮子。
2. **零 UI 框架锁死**：SDK 本体**不引入** `androidx.compose.*`、SwiftUI 页面、egui 等强耦合 UI 框架，只暴露纯状态流（`StateFlow` / `AsyncStream` / `watch` / 回调）与底层渲染目标（Android `Surface`、`AVSampleBufferDisplayLayer`、`HWND`/`ID3D11Texture2D`/`wgpu::Surface`）。这样可同时嵌入 Jetpack Compose、PICO Spatial SDK、SwiftUI、UIKit、AppKit、WinUI 3、Unity、Electron 等任意界面框架。
3. **多窗口原生建模**：所有平台 SDK 统一提供 `AetherMultiWindowClient` + `AetherStreamSlot` 抽象，允许单个 App 共享 1 份 Ed25519 身份与 QUIC 运行时，同时把多台 PC/Mac/手机的屏幕投送到不同窗口，并支持**不断连热切输出窗口**。
4. **主备中继设计目标**：所有端 `ConnectTarget` 统一支持 `primaryRelay` + `backupRelays`（共享或独立 Token），实际故障切备和恢复行为取决于配套 Rust 传输层，需另做端到端验证。

---

## 2. 全平台统一概念模型（跨语言一致 API）

| 抽象概念 | 职责 | Android / Kotlin | Apple / Swift | Desktop / Rust · Python · C# |
| --- | --- | --- | --- | --- |
| **Client 门面** | 持有唯一 `AetherMobileCore` 身份，管理多窗口槽位与节点探测 | `AetherMultiWindowClient` | `AetherMultiWindowClient` | `AetherClient` |
| **Stream 槽位** | 单窗口独立会话 + 独立硬解器，支持不断连热切输出目标 | `AetherStreamSlot` | `AetherStreamSlot` | `AetherStreamSlot` |
| **连接目标** | 主/备中继优先级、直连地址、画质/帧率、初始屏与防窥覆写 | `AetherConnectTarget` | `AetherConnectTarget` | `AetherConnectTarget` |
| **响应式状态** | 连接态、宽高比、显示器列表、遥测、错误、防窥态 | `StateFlow<AetherStreamState>` | `AsyncStream<AetherStreamState>` / `@Observable` | `watch::Receiver` / 回调 |
| **硬件解码输出** | 零拷贝硬解上屏（H.264 / HEVC Annex-B） | `HardwareVideoDecoder` (`MediaCodec -> Surface`) | `VideoToolboxStreamRenderer` (`AVSampleBufferDisplayLayer`) | `MF/D3D11`（Win）/ `VA-API`/`wgpu`（Linux）或原始帧回调 |
| **键鼠输入桥** | 视口坐标归一化 + OS 键码 → USB HID 0x07 | `AndroidKeyToHidMapper` | `AppleKeyToHidMapper` | `WinKeyToHidMapper` / `XkbToHidMapper` |
| **无头工作台** | 远程终端 PTY、本地/反向端口转发、文件读写传输 | `MobileTunnelSession` | `AetherTunnelSession` | `TunnelClient` |

---

## 3. 四大平台 SDK 规划与目录布局

### 3.1 Android / XR 通用 SDK（当前版本基线 0.9.0）
- **适用范围**：Android 8.0–17 手机/平板、Pico Space Pro（PICO OS 6）、Meta Quest、Android XR / TV / 车机。
- **代码位置**：`apps/android/aether-client-sdk/`
- **产物与坐标**：
  - Maven：`com.aetherdesk:aether-client-sdk:0.9.0`（当前支持 `mavenLocal()` 与构建目录离线 AAR；旧 `0.8.4` 仓库内 Maven 目录保持原样不覆盖）
  - 独立制品：`apps/android/aether-client-sdk/build/outputs/aar/aether-client-sdk-release.aar`
  - 构建脚本：`scripts/android-build-sdk.ps1`
- **关键技术规格**：`arm64-v8a`（16 KB 页对齐）、`minSdk = 26`、`compileSdk = 35`、`jvmTarget = 11`、零 `androidx.compose.*` 传递依赖。
- **HITL v2 能力（0.8.5 新增，详见 `docs/HITL_T2_FFI_SDK.md`）**：保留 v1 `MobileAgentHostCallback` 不变，新增 `MobileAgentHostCallbackV2`（`on_agent_rpc_v2`、`on_approval_required`、`on_cancel_rpc`，统一由 Tokio `aether-mobile-rt` 线程池 `spawn_blocking` 分发，非 Android 主线程）、链式 `audit_logger` 注入与校验（T2/T3 失败 fail-closed `-32008`）、单次审批票据与取消语义及错误码 `-32005..-32011` 一致映射。
- **对接文档**：见 `docs/pico-spatial-sdk-contract.md` 与 `docs/HITL_T2_FFI_SDK.md`。

---

### 3.2 Apple 统一 Swift SDK（Phase 2 · 一套包覆盖 iOS + iPadOS + macOS + visionOS）
- **适用范围**：iOS 16+、iPadOS 16+、macOS 13+（Apple Silicon & Intel）、visionOS 1+（空间多窗口）。
- **规划路径**：`sdk/apple/AetherClientSDK/`（标准 Swift Package，`Package.swift`）
  ```text
  sdk/apple/AetherClientSDK/
  ├── Package.swift                        # platforms: [.iOS(.v16), .macOS(.v13), .visionOS(.v1)]
  ├── Frameworks/
  │   └── AetherMobileFFI.xcframework      # 多平台 Fat XCFramework：ios-arm64 + ios-sim + macos-arm64/x86_64
  └── Sources/
      ├── AetherClientFFI/                 # UniFFI 生成的 AetherMobileFFI.swift
      ├── AetherClientSDK/
      │   ├── AetherClientModels.swift     # AetherConnectTarget（含 backupRelayUrls）+ AetherStreamState
      │   ├── AetherStreamSlot.swift       # 单窗流 + VideoToolboxStreamRenderer + 热切 Layer
      │   ├── AetherMultiWindowClient.swift
      │   ├── VideoToolboxStreamRenderer.swift  # 从 apps/ios 抽离，移除 UIKit 依赖（改用 CGColor），全 Apple 通用
      │   └── AppleKeyToHidMapper.swift    # UIKeyboardHIDUsage / Carbon CGKeyCode -> USB HID 0x07
      └── AetherClientSDKSwiftUI/          # 可选薄适配层（UIViewRepresentable / NSViewRepresentable）
  ```
- **构建脚本**：`scripts/apple-build-sdk.sh`（基于现有 `scripts/ios-build-xcframework.sh` 扩展，同时编译 `aarch64-apple-ios`、`aarch64-apple-ios-sim`、`aarch64-apple-darwin`、`x86_64-apple-darwin` 并合并进同一个 Multi-platform `XCFramework`）。
- **零重复复用**：`apps/ios/` 改为直接依赖本地 Swift Package `sdk/apple/AetherClientSDK`。

---

### 3.3 Windows 桌面 SDK（Phase 3 · Rust 原生 + 跨语言动态库）
- **适用范围**：Windows 10/11（`x86_64` 优先，预留 `aarch64`），覆盖 Rust、Python（AI Agent / 自动化）、C# / WinUI 3 / WPF / Unity、C++、Electron / Tauri。
- **分层接入形态**：
  1. **Rust 宿主（已可直接接入）**：直接依赖 workspace crate `aether-core`、`aether-transport`、`aether-platform`（DXGI / MF D3D11 / NVDEC）、`aether-renderer`（`wgpu` 零拷贝渲染）。
  2. **Python 宿主（极低成本，UniFFI 0.33 原生生成）**：
     - 规划路径：`sdk/python/aether-client/`
     - 产物：`aether_mobile_ffi.dll`（Win）/ `.dylib`（Mac）/ `.so`（Linux）+ `uniffi-bindgen --language python` 生成的 `aether_client` Python 包（适合 AI Agent 直接通过隧道执行命令、拉取远端屏幕关键帧做视觉理解或发送键鼠操作）。
  3. **C / C++ / C# / Unity / Node 宿主**：
     - 规划路径：`crates/aether-c-abi/` + `sdk/windows/`
     - 产物：`aether_client_c.dll` + `aether_client.h`（`cbindgen` 生成稳定 C ABI）+ 可选 C# P/Invoke 封装（`sdk/dotnet/AetherDesk.ClientSdk`，支持绑定 `HWND` / `ID3D11Texture2D` 或原始帧回调）。
     - 硬件解码选择：
       - **模式 A（原始帧回调）**：通过 `on_video_frame` 吐出 Annex-B H.264/HEVC，由宿主（Unity / Electron / 自研播放器）解码。
       - **模式 B（内置硬解上屏）**：通过 `aether-platform`（Windows Media Foundation D3D11）+ `aether-renderer`（`wgpu`）直接渲染到宿主传入的 `HWND` 窗口句柄。
- **构建脚本**：`scripts/windows-build-sdk.ps1`。

---

### 3.4 Linux 桌面与无头节点 SDK（Phase 4 · Rust + Python + C ABI）
- **适用范围**：Ubuntu / Debian / Arch / Fedora / SteamOS / ARM64 开发板（`x86_64-unknown-linux-gnu`、`aarch64-unknown-linux-gnu`），兼顾桌面远程控制与服务器/Agent 网关无头接入。
- **规划路径**：与 Windows 共享 `crates/aether-c-abi/` 与 `sdk/python/aether-client/`，Linux 专属打包放 `sdk/linux/`：
  - `libaether_mobile_ffi.so`（UniFFI Python / Kotlin JVM）
  - `libaether_client_c.so` + `aether_client.h` + `aether-client.pc`（`pkg-config` 标准集成，便于 CMake / Meson / Go cgo / C++ 接入）
  - 可选窗口渲染模式：绑定 X11 Window ID / Wayland `wl_surface` via `wgpu`（Vulkan），或无头模式直接消费解码帧 / 隧道 API。
- **构建脚本**：`scripts/linux-build-sdk.sh`。

---

## 4. 命名演进与向后兼容策略

- 当前底层 FFI crate 路径为 `crates/aether-mobile-ffi`（早期为 Android/iOS 命名），但实际已承载全平台通用客户端能力。
- **v0.5.x 保持零破坏**：保留 `crates/aether-mobile-ffi` crate 路径与现有 UniFFI 符号（`com.aetherdesk.ffi` / `AetherMobileFFI`），避免破坏已发布的 Android/iOS 绑定与 CI 脚本；对外各平台 SDK 包统一命名为 **`AetherClientSDK` / `aether-client-sdk`**。
- **v1.0 演进**：如需统一 Rust 内部命名，可将 `aether-mobile-ffi` 抽为薄 re-export，核心迁入 `crates/aether-client-ffi`。

---

## 5. 分阶段落地路线与验收标准

| 阶段 | 目标产物 | 核心交付 | 验收标准 |
| --- | --- | --- | --- |
| **Phase 1** | Android / XR SDK | `apps/android/aether-client-sdk` + `scripts/android-build-sdk.ps1` + 主备中继参数编码 | `:aether-client-sdk:testDebugUnitTest`、Release AAR、`publishToMavenLocal`、`:app:assembleDebug`，另验收实际中继切换 |
| **Phase 2（下一步推荐）** | Apple 统一 Swift SDK（iOS + macOS + visionOS） | `sdk/apple/AetherClientSDK`（Swift Package + Multi-platform XCFramework + 无 UIKit 的 `VideoToolboxStreamRenderer` + `AetherMultiWindowClient`） | macOS CI / 本机 `swift test` + `xcodebuild` 验证 iOS & macOS 双端编通，`apps/ios` 切换依赖零回归 |
| **Phase 3** | Desktop Python + C ABI SDK（Win / Mac / Linux） | `sdk/python/aether-client`（UniFFI Python）+ `crates/aether-c-abi`（`aether_client.h` + `.dll`/`.dylib`/`.so`）+ 构建脚本 | Python & C 最小 Demo 实连本地 loopback `aether-host`，走通建连、收帧、键鼠与隧道 `exec` |
| **Phase 4** | C# / Unity / 内置 `HWND`/`wl_surface` 渲染适配 + 发版流水线 | `sdk/dotnet`、原生窗口句柄渲染绑定、独立 `ci:` PR 接入多平台 SDK 产物发布（GitHub Release / Maven / SPM / PyPI） | 三平台 CI 自动产出校验过的 SDK 制品与 SHA256 |

> **工程门禁说明**：按本仓 `scripts/meta_gate.py` 治理隔离规范，各阶段 SDK 代码实现与 `.github/workflows/` 发布流水线改动保持拆分为独立 PR（业务 `feat:` PR 与工作流 `ci:` PR 分离）。
