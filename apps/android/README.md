# AetherDesk Android Client

原生 Kotlin + Jetpack Compose + Hardware `MediaCodec` (`SurfaceView`) 客户端，底层通过 UniFFI 直连 `crates/aether-mobile-ffi`（复用 `aether-core` 全套 QUIC / Iroh / 直连 P2P / FEC / 多终端 / 多端口映射 / 文件传输引擎）。

遵循项目官方设计系统 **`AetherDesk Fusion · Spatial Bento Glass`**（`AGENTS.md` & `design/DESIGN.md`，含 Spatial Dark / Porcelain Light 双模式、Phosphor Icons Regular v2.1.1、悬浮玻璃底部胶囊 Dock、悬浮 Toast）。

## 安装与恢复

首次安装前，请确认发行说明明确列出 Android，包名为 `com.aetherdesk`。比对该版本 SHA256SUMS.txt 中的摘要，再运行 Android SDK 的 `apksigner verify --verbose --print-certs <APK>`。只有退出码为零且签名证书 SHA-256 与独立可信来源公布的发行指纹一致时才可继续。仅凭文件名或摘要无法确认发行者身份。

验证失败或没有可信指纹时，请停止安装。更新中断时保留原应用和数据，重新打开并检查设备列表。不要卸载、清除数据、重新签名或用 Debug 包覆盖正式安装。

## 本地开发构建

确认 SDK 变更后、安排补测前，可在仓库根目录运行 `python -I -B scripts/sdk_regression_advisory.py INPUT.json`。按[输入与回放说明](../../docs/sdk-regression.md)复核测试顺序和缺口。已有全量任务时直接查看其结果，避免重复排队。

需要 Android SDK Build Tools 35.0.0。脚本通过签名验证后才会调用 ADB。验证成功仅表示签名有效，不能确认发行者身份。未配置签名时，`-Release` 仅生成供检查的未签名构建。

本机工具链要求（与 Gradle/CI 保持一致）：

- **JDK 17**（Temurin 17 或等价发行版），通过 `JAVA_HOME` 切换，不修改系统默认 JDK。
- **Gradle 8.10.2**（AGP 8.7.2 对应版本）。
- **Android SDK**：platform `android-35`、build-tools `35.0.0`、NDK `27.2.12479018`（r27c），设置 `ANDROID_HOME` / `ANDROID_NDK_HOME`。
- **Rust 1.100.1**：`rustup target add aarch64-linux-android`，以及 `cargo-ndk`（`cargo install cargo-ndk --locked`）。

```powershell
# 编译 Rust arm64-v8a JNI 动态库 + 生成 Kotlin 绑定 + 打包 Debug APK
.\scripts\android-build-apk.ps1

# 打包并自动安装启动到已连接的 ADB 真机（支持 USB 或 Wi-Fi 无线调试）
.\scripts\android-build-apk.ps1 -Install
```

macOS/Linux 本机构建（仅构建 arm64-v8a，使用 Debug APK）：

```bash
export JAVA_HOME="$HOME/.local/share/aether-toolchains/jdk-17.0.21.1+2/Contents/Home"
export ANDROID_HOME="$HOME/Library/Android/sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
# 16 KB 页对齐标志只作用于 Android 目标；全局 RUSTFLAGS 会把 ELF 的 -z 链接参数带到 macOS 宿主构建脚本。
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS='-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384'
cargo ndk -t arm64-v8a build --profile release-unstripped -p aether-mobile-ffi
mkdir -p apps/android/aether-client-sdk/src/main/jniLibs/arm64-v8a
cp target/aarch64-linux-android/release-unstripped/libaether_mobile_ffi.so \
  apps/android/aether-client-sdk/src/main/jniLibs/arm64-v8a/libaether_mobile_ffi.so
cargo run -p aether-uniffi-bindgen --bin uniffi-bindgen -- generate \
  --library target/aarch64-linux-android/release-unstripped/libaether_mobile_ffi.so \
  --language kotlin --out-dir apps/android/aether-client-sdk/src/main/java --no-format
printf 'sdk.dir=%s\n' "$ANDROID_HOME" > apps/android/local.properties
cd apps/android && gradle :aether-client-sdk:testDebugUnitTest :aether-client-sdk:assembleDebug :app:assembleDebug --no-daemon
```

模拟器验证（仅本机 AVD，不连接真机）：

```bash
$ANDROID_HOME/platform-tools/adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk
$ANDROID_HOME/platform-tools/adb shell am start -n com.aetherdesk/.MainActivity
$ANDROID_HOME/platform-tools/adb exec-out screencap -p > /tmp/aether-android.png
$ANDROID_HOME/platform-tools/adb logcat -d -s AetherDesk:I AndroidRuntime:E
```

> 本机实测命令与结果见 `docs/LOCAL-TEST-PLAN-ios-android.md`。签名调试 APK 仅用于本机安装，不用于发布。

## 中继令牌与备份

默认令牌和设备专属令牌仅用于当前应用进程。重启后如需认证，请在设置中重新输入默认中继令牌并保存网络设置。专属令牌请在设备编辑页重新填写。不要把凭据嵌入中继 URL。设备名称、地址和偏好仍会保存在本机。

保存设置时会省略原有明文令牌字段。Android 备份规则排除移动配置和 core 目录。已有备份和分享链接可能仍含敏感信息，泄漏后应轮换令牌。

## 核心功能模块
- **设备（`DevicesScreen.kt`）**：全部 / 连接中 / 在线 / 历史筛选，实时 RTT/P2P 探测，支持 `aether://pair?...` 配对链接导入与手动添加，点击设备卡进入独立控制详情页。
- **远程桌面（`RemoteDesktopScreen.kt` + `HardwareVideoDecoder.kt`）**：原生 `MediaCodec`（H.264 / HEVC 低延迟硬解）直出 `SurfaceView`，支持触控板/直触双模式、多屏切换、画质切换、只读观摩、防窥屏、快捷指令栏与右下角半透明实时数据面板。
- **工作台（`WorkspaceScreen.kt`）**：支持同时打开多个远程终端（列表→独立交互终端）、配置多条正向/反向端口映射规则（列表→单规则流量详情）及远端文件浏览/上传/下载。
- **本机配对**　保存或导入设备仅用于向外连接。关闭被控后，在设置中核对完整 ID 并确认配对。原先只保存在设备列表里的电脑需重新确认。解除配对会断开该设备，名单清空时停止被控。录屏和辅助功能仍需 Android 系统单独授权。
- **设置（`SettingsScreen.kt`）**：本机 Ed25519 ID 一键复制/配对链接（供电脑端加入信任白名单）、默认画质/帧率/触控方式、自定义中继配置与深浅色主题切换。
