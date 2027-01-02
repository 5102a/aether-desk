# AetherDesk 本机 iOS / Android 工具链与 M5 桌面端实测

- **日期**：2027-01-02；**平台**：macOS 27.3 arm64。
- **基线**：`main@217cfcb`；桌面图形端取 `feat/m5-ui-minimal`（PR #112）`ea442ac`。
- **范围**：只补齐本机工具链并做本机构建/模拟器验证（iOS 模拟器、Android AVD `Pixel_10_API_37`、本机 Tauri 桌面窗口），不跨设备、不连真机、不付费、不发布。
- **与 PR #111 的关系**：`docs/LOCAL-TEST-PLAN.md` 仍在未合并的 `test/m1-local-test-plan` 分支（PR #111），本文件不与其冲突；合并后可把 §2/§3 结果并回该计划。

## 1. 本机安装的工具链（仅本机，未改系统默认）

| 工具 | 版本 | 安装位置 / 方式 |
| --- | --- | --- |
| Rust（rustup） | `1.100.1`（`rust-toolchain.toml` 固定） | `rustup-init 1.29.4`，`$HOME/.rustup/toolchains/1.100.1-aarch64-apple-darwin`；镜像 `https://mirrors.ustc.edu.cn/rust-static`（官方 static.rust-lang.org 本机超时） |
| Rust 目标 | `aarch64-apple-ios`、`aarch64-apple-ios-sim`、`aarch64-linux-android` | `rustup target add`（13.7s，exit 0） |
| `cargo-ndk` | `4.1.2` | `cargo install cargo-ndk --locked`（1m38s，exit 0），`$HOME/.cargo/bin` |
| JDK 17 | Temurin `17.0.21.1+2` | 官方 API 提供的 tarball，SHA-256 `2a88ccb044a8fb00957be93245da6357c11b55717511509d147cbcc5d93b2109` 校验一致；解压到 `$HOME/.local/share/aether-toolchains/jdk-17.0.21.1+2`，只用 `JAVA_HOME` 切换，系统默认 JDK 27 未改动 |
| Gradle | `8.10.2`（与 CI 一致，匹配 AGP 8.7.2） | 官方 SHA-256 `31c55713e40233a8303827ceb42ca48a47267a0ad4bab9177123121e71524c26` 校验一致；解压到 `$HOME/.local/share/aether-toolchains/gradle-8.10.2` |
| Android NDK | `27.2.12479018`（r27c） | 官方 `android-ndk-r27c-darwin.zip`（836,128,272 B），SHA-1 `0217c10ffbec496bb9fbfbb3c6fc2477c6b77297` 与 `repository2-3.xml` 一致；解压到 `$ANDROID_HOME/ndk/27.2.12479018` |
| Android SDK | 既有 `platforms;android-35`、`build-tools;35.0.0`、`platform-tools`、`emulator`、AVD `Pixel_10_API_37` | 无需新增 |
| Xcode / XcodeGen | Xcode 27.3（iOS 27.3 runtime）、XcodeGen 2.49.1 | 既有 |

本机网络到 `static.rust-lang.org`、`services.gradle.org` 与官方 Maven 有间歇性超时，因此 Rust 使用 USTC 镜像、Gradle 发行包使用校验过的腾讯镜像并以官方 SHA-256 核对；Gradle 依赖解析使用本机临时 init 脚本优先 `google()` + `maven.aliyun.com/repository/public`，回退 `mavenCentral()`。仓库内 `apps/android/settings.gradle.kts` 未改动。

## 2. iOS 模拟器

构建源码放在未跟踪的 `artifacts/mobile-tools/ios-src`（`main@217cfcb` 的 `git archive` 快照），不污染工作树。

| 步骤 | 命令 | 耗时 | 退出码 / 结果 |
| --- | --- | ---: | --- |
| Rust 静态库 + Swift 绑定 + XCFramework | `RUSTC="$(rustup which rustc)" bash scripts/ios-build-xcframework.sh` | 93s | 0；生成双切片 `apps/ios/Frameworks/AetherMobileFFI.xcframework` 与 XcodeGen 工程 |
| XcodeGen（单独） | `xcodegen generate --spec apps/ios/project.yml` | 0.02s | 0 |
| 模拟器构建 | `xcodebuild -project apps/ios/AetherDesk.xcodeproj -scheme AetherDesk -destination 'platform=iOS Simulator,name=iPhone 18 Pro' -configuration Debug -derivedDataPath <derived> build` | 10.5s | 0，`** BUILD SUCCEEDED **` |
| 模拟器启动 | `xcrun simctl bootstatus <iPhone 18 Pro UDID> -b` | 3.1s | 0 |
| 安装 | `xcrun simctl install <UDID> <derived>/Build/Products/Debug-iphonesimulator/AetherDesk.app` | 3.3s | 0 |
| 启动 | `xcrun simctl launch <UDID> com.aetherdesk.ios` | 0.2s | 0，返回运行中 PID |
| 截图 | `xcrun simctl io <UDID> screenshot ios.png` | 0.4s | 0；1206×2622 PNG（607,976 B），显示空设备页（设备/工作台/设置三 Tab，可直接添加电脑） |

- **关键注意点**：本机同时装有 Homebrew Rust 1.100.1（`/opt/homebrew/bin/rustc`）与 rustup；默认 PATH 会解析到 Homebrew 的 `rustc`，它没有 iOS 目标，导致首次构建 `E0463: can't find crate for std`。构建前设置 `RUSTC="$(rustup which rustc)"`（或确保 `$HOME/.cargo/bin` 排在 PATH 前面）后通过。该要求已写入 `apps/ios/README.md`。
- **未验证**：iOS 模拟器 App 只验证到启动与空设备页；未在模拟器内完成配对，因此 iOS 端 `VideoToolbox` 解码未单独验证。macOS 桌面端的 `VideoToolbox` 解码在同日实测通过（见 §4）。

## 3. Android APK 与 AVD

源码快照位于未跟踪的 `artifacts/mobile-tools/android-src`（`main@217cfcb`）。

| 步骤 | 命令 / 工具 | 耗时 | 退出码 / 结果 |
| --- | --- | ---: | --- |
| JNI 动态库 + Kotlin 绑定 | `cargo ndk -t arm64-v8a build --profile release-unstripped -p aether-mobile-ffi` + `uniffi-bindgen generate` | 2s（增量） | 0；`libaether_mobile_ffi.so` 22,217,080 B |
| SDK 单测 + Debug AAR/APK | `gradle :aether-client-sdk:testDebugUnitTest :aether-client-sdk:assembleDebug :app:assembleDebug --no-daemon --parallel --build-cache`（JDK 17 + Gradle 8.10.2） | 5m36s（首次拉取依赖；第二次重试后成功） | 0；JUnit 22 项通过、0 失败；`app-debug.apk` 34,985,525 B（SHA-256 `ddb3abb68b4596d1e219b76c02c69b5adc3b464afb5acf3bed2217b494768528`） |
| 签名校验 | `build-tools/35.0.0/apksigner verify --verbose --print-certs app-debug.apk` | <1s | 0；APK Signature Scheme v2 有效，Android Debug 证书（仅本机调试） |
| 16 KB 对齐 | NDK `llvm-readelf -l` 检查 APK 内全部 5 个 `.so` | <1s | 0；全部 `LOAD` 对齐 `0x4000`（`libaether_mobile_ffi.so` + 4 个依赖库） |
| AVD 启动 | `emulator -avd Pixel_10_API_37 -no-window -no-audio -no-boot-anim -gpu swiftshader_indirect -no-snapshot -read-only` | 8.6s（emulator 日志 Boot completed）/ 9s 到 `sys.boot_completed=1` | 0；Android 17，`arm64-v8a` |
| 安装 | `adb -s emulator-5554 install -r app-debug.apk` | — | 0；`Success` |
| 启动 | `adb shell am start -W -n com.aetherdesk/.MainActivity` | 2,281 ms（COLD） | 0；`Status: ok`，`topResumedActivity=com.aetherdesk/.MainActivity` |
| 截图 / logcat | `adb exec-out screencap -p > android-screen.png`；`adb logcat -d` | — | 0；1080×2424 PNG（180,559 B），渲染空设备页（全部/连接中/在线/历史筛选 + 底部 设备/工作台/设置）；无 AndroidRuntime 崩溃记录 |

- **关键注意点（macOS 宿主）**：`scripts/android-build-apk.ps1` 设置的全局 `RUSTFLAGS='-C link-arg=-Wl,-z,max-page-size=16384 ...'` 会被 Cargo 同时传给 macOS 宿主构建脚本（`cc`/`ld` 不认识 ELF 的 `-z`），导致宿主 `proc-macro2`/`libc` 构建脚本链接失败。macOS 上应改用目标专属变量 `CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS`；该配方已写入 `apps/android/README.md`。Windows 上 PowerShell 脚本保持原样。
- **依赖下载**：首次 Gradle 依赖解析经历约 6 分钟并从 Maven Central 出现一次 TLS 握手中断；重试并复用 `~/.gradle` 缓存后成功。缓存已保留在本机 `~/.gradle/caches`，二次构建可直接复用。
- **未验证**：未在 Android 模拟器内配对/远控；未构建 release 签名包；不连接真机。

## 4. M5 Tauri 桌面端（PR #112 `ea442ac`）

在隔离源码快照 `artifacts/mobile-tools/m5` 中构建（不修改 #112 原工作树）：

| 步骤 | 命令 | 耗时 | 退出码 / 结果 |
| --- | --- | ---: | --- |
| 前端 + Rust host/viewer + Tauri 桌面二进制 | `python3 scripts/build_desktop.py --offline`（pnpm 11.22.0 + Cargo 1.100.1，`--features custom-protocol`） | 62.7s | 0；产出 `target/debug/AetherDesk`（debug，112,221,392 B） |
| 设备列表 | 以隔离 `AETHER_CONFIG_DIR` 启动桌面二进制，本机 `aether-host --loopback --no-relay --allow-peer <viewer-id>` 提供被控端 | 启动 ~2s | 0；设备卡先显示“探测未响应”（离线目标），连接本机被控端后显示“在线 · UDP P2P · 1.9 ms · 127.0.0.1:<port>” |
| 连接中 | 点击“尝试连接”（目标为不可达的 `127.0.0.1:1`） | — | 进入“正在连接”三步骤页（进度 2/3、核对设备与权限 / 建立加密连接·进行中 / 等待远端画面、取消连接按钮），超时后返回并可取消；截图存本地 |
| 远控中（合成帧） | 连接 `--demo-frames 1200` 的本机被控端 | — | 进入远控页：`返回工作台`、显示器标签 `macOS Display 4 (Primary) 3840×2160`、`控制`、`断开远控`、`演示被控安全小浮窗`；日志显示 `DirectP2p` 接收 1199 帧。**注意：合成 demo 帧不是合法 HEVC 码流，VideoToolbox 无输出（dec_out=0），不能用它验证解码** |
| 远控中（真实屏幕采集） | 连接不带 `--demo-frames` 的本机被控端（ScreenCaptureKit -> VideoToolbox） | 首帧 <1s | 进入远控页且画面可见（截图显示真实桌面窗口）；宿主日志 `SCStream started successfully (3840x2160 @ 60fps)`、`encoded first Annex-B video frame`、`VTDecompressionSession ready`、`decoded first VideoToolbox frame`；遥测 `dec_in=135 dec_out=135 dec_none=0`，`DirectP2p`、`decode_ms=2.7` |

- **TCC 权限**：宿主/桌面二进制运行时 `preflightSC=1 AX=1`，未触发系统授权弹窗；真实采集只在本机 loopback 使用，未注入键鼠（`disable_os_input=true`）。
- **走查限制**：设备列表、连接中、远控中三屏均通过本机真实窗口 + 无障碍树 + 截图确认；未做真实用户可用性测试与录屏，不能计 UX-01/02 完整通过。

## 5. 对 M1 19 项中 UX 相关项的可复现性更新

| 编号 | 之前判定（PR #111 计划） | 本次实测后 | 变化说明 |
| --- | --- | --- | --- |
| UX-01 | 不可本机复现（真实用户测试） | **部分可复现** | 本机已可启动 Tauri 桌面端（设备列表页）与 iOS/Android 模拟器空设备页并截图；真实新用户录屏/可用性仍需本人 |
| UX-02 | 不可本机复现 | **部分可复现** | 桌面端点选设备 → “正在连接”三步骤 → 远控页（返回/断开/控制）可本机实走并留截图/无障碍树；步数计时与真实用户走查、移动端配对仍未做 |
| UX-03 | 部分可复现（CLI/配置层） | 部分可复现（不变） | 桌面 GUI 现在可运行，但本轮使用隔离空配置与单设备配置，未构造旧版本配置升级场景做 UI 对比 |
| UX-04 | 部分可复现（协议状态信号） | **部分可复现（增强）** | 桌面 UI 实测区分“探测未响应”（离线）、“在线 · UDP P2P · RTT”、“正在连接”与远控中遥测；iOS/Android 仅启动空列表；完整状态 UI 走查仍需本人 |
| UX-05 | 不可本机复现（UI 验收） | **部分可复现** | 桌面端设备卡、断开/返回/清除等操作与安全小浮窗可经无障碍树观察；未验证两台同名设备辨认、取消危险操作与真实辅助技术（VoiceOver/TalkBack）；iOS/Android 未配对 |

其余项不因本轮工具链补齐而改变完整验收结论（仍无真机/外部服务器/物理操作项）。

## 6. 剩余缺口

1. 移动端未做“模拟器 App 内配对并远控”：iOS/Android 只验证到构建、安装、启动与空设备页；`VideoToolbox` 解码在 macOS 桌面端已验证（135/135），移动端解码仍未验证。
2. Android 仅 Debug 包、未做 release 签名；首次 Gradle 依赖拉取受本机网络抖动影响，需要重试；仓库 `scripts/android-build-apk.ps1` 仅面向 Windows PowerShell，macOS 命令目前写在 `apps/android/README.md`。
3. Tauri 桌面端演示帧（`--demo-frames`）不是合法 HEVC 码流，不能用它验证 VideoToolbox；真实采集验证依赖本机已授予 Screen Recording/Accessibility 权限。
4. UX-01/02/05 的真实用户走查、录屏、VoiceOver/TalkBack 与两台同名设备场景仍需本人操作。
5. 本文件在独立 PR 中提交；PR #111 合并后需人工合并两处 iOS/Android 章节，避免覆盖。
