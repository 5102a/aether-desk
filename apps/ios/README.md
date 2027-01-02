# AetherDesk iOS / iPadOS Client

原生 SwiftUI + Apple `VideoToolbox` (`AVSampleBufferDisplayLayer`) 客户端，底层通过 UniFFI 直连 `crates/aether-mobile-ffi`（与桌面端及 Android 共用同一套 `aether-core` Rust QUIC / P2P / FEC / 隧道引擎）。

严格遵循项目官方设计系统 **`AetherDesk Fusion · Spatial Bento Glass`**（`AGENTS.md` & `design/DESIGN.md`，含深空暗色 / 瓷白浅色双模式、Phosphor Icons Regular v2.1.1、底部悬浮玻璃 Dock 与非侵入式悬浮 Toast）。

## 在 macOS 上构建 XCFramework 并打开 Xcode 工程

本机工具链要求（与 CI 保持一致）：

- **Rust**：`rust-toolchain.toml` 固定的 `1.100.1`，通过 `rustup` 安装，并添加 `aarch64-apple-ios`（真机）与 `aarch64-apple-ios-sim`（Apple Silicon 模拟器）目标：
  ```bash
  rustup toolchain install 1.100.1
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  ```
- **Xcode**：需包含 iOS 模拟器 runtime（部署目标 `16.0`，见 `project.yml`）。
- **XcodeGen**：生成 `AetherDesk.xcodeproj`。
- 若 PATH 中同时存在 Homebrew Rust 与 rustup，运行 Cargo 前显式指定 rustup 工具链，避免漏掉 iOS 目标：
  `export RUSTC="$(rustup which rustc)"`。

```bash
# 1. 编译 iOS 真机 + 模拟器 Rust 静态库、刷新 UniFFI Swift 绑定并打包 XCFramework
./scripts/ios-build-xcframework.sh

# 2. 若本机未自动执行 XcodeGen，手动生成 AetherDesk.xcodeproj
cd apps/ios && xcodegen generate
open AetherDesk.xcodeproj

# 3. 仅构建并安装到本机 iOS 模拟器（不触达真机或签名）
xcodebuild -project AetherDesk.xcodeproj -scheme AetherDesk \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' \
  -configuration Debug -derivedDataPath /tmp/aether-ios-dd build
xcrun simctl boot "iPhone 18 Pro"
xcrun simctl install "iPhone 18 Pro" /tmp/aether-ios-dd/Build/Products/Debug-iphonesimulator/AetherDesk.app
xcrun simctl launch "iPhone 18 Pro" com.aetherdesk.ios
```

> 提示：已预生成 UniFFI Swift 绑定与 C 桥接头至 `apps/ios/Generated/`，并内置 `Phosphor.ttf` 图标字体与 `project.yml` XcodeGen 工程描述文件。本机实测命令与结果见 `docs/LOCAL-TEST-PLAN-ios-android.md`。

## 中继令牌与备份

默认令牌和设备专属令牌仅用于当前应用进程。重启后如需认证，请在设置中重新输入默认中继令牌并保存网络设置。专属令牌请在设备详情中重新填写并选择“应用本次令牌”。不要把凭据嵌入中继 URL。设备名称、地址和偏好仍会保存在本机。

保存设置时会省略原有明文令牌字段。应用请求系统将移动配置和 core 目录排除在备份外。已有备份和分享链接可能仍含敏感信息，泄漏后应轮换令牌。

## 核心功能模块
- **设备管理（`DevicesView.swift`）**：支持全部 / 连接中 / 在线 / 历史筛选、实时延迟探测、`aether://pair?...` 深度链接导入与独立设备详情控制页。
- **远程桌面（`RemoteDesktopView.swift` + `VideoToolboxRenderer.swift`）**：Annex-B H.264/HEVC 零拷贝解析送入 `AVSampleBufferDisplayLayer` 硬解，支持触控板/直触双模式、多屏切换、控制中心抽屉、快捷操作栏与右下角半透明遥测浮窗。
- **工作台（`WorkspaceView.swift`）**：多终端并发 Shell、多条正向/反向端口映射规则管理、文件浏览/上传（系统文件选择器）/下载。
- **设置（`SettingsView.swift`）**：本机 ID 复制与配对链接生成、控制端默认画质与触控设置、自定义中继与外观主题切换。
