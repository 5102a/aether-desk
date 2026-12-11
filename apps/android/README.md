# AetherDesk Android Client

原生 Kotlin + Jetpack Compose + Hardware `MediaCodec` (`SurfaceView`) 客户端，底层通过 UniFFI 直连 `crates/aether-mobile-ffi`（复用 `aether-core` 全套 QUIC / Iroh / 直连 P2P / FEC / 多终端 / 多端口映射 / 文件传输引擎）。

遵循项目官方设计系统 **`AetherDesk Fusion · Spatial Bento Glass`**（`AGENTS.md` & `design/DESIGN.md`，含 Spatial Dark / Porcelain Light 双模式、Phosphor Icons Regular v2.1.1、悬浮玻璃底部胶囊 Dock、悬浮 Toast）。

## 一键构建与安装

```powershell
# 编译 Rust arm64-v8a JNI 动态库 + 生成 Kotlin 绑定 + 打包 Debug APK
.\scripts\android-build-apk.ps1

# 打包并自动安装启动到已连接的 ADB 真机（支持 USB 或 Wi-Fi 无线调试）
.\scripts\android-build-apk.ps1 -Install
```

## 核心功能模块
- **设备（`DevicesScreen.kt`）**：全部 / 连接中 / 在线 / 历史筛选，实时 RTT/P2P 探测，支持 `aether://pair?...` 配对链接导入与手动添加，点击设备卡进入独立控制详情页。
- **远程桌面（`RemoteDesktopScreen.kt` + `HardwareVideoDecoder.kt`）**：原生 `MediaCodec`（H.264 / HEVC 低延迟硬解）直出 `SurfaceView`，支持触控板/直触双模式、多屏切换、画质切换、只读观摩、防窥屏、快捷指令栏与右下角半透明实时数据面板。
- **工作台（`WorkspaceScreen.kt`）**：支持同时打开多个远程终端（列表→独立交互终端）、配置多条正向/反向端口映射规则（列表→单规则流量详情）及远端文件浏览/上传/下载。
- **设置（`SettingsScreen.kt`）**：本机 Ed25519 ID 一键复制/配对链接（供电脑端加入信任白名单）、默认画质/帧率/触控方式、自定义中继配置与深浅色主题切换。
