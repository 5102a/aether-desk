# AetherDesk OKR-M4 真实运行时验证证据

本文记录 `OKR-M4-RUNTIME` 在合并后基线 `main@6627c9e80a33c16e87f80db86dc187a289414219` 上的项目内可解运行时验证。验证日期为 2026-12-19。所有结论以本文列出的真实命令、退出码、摘要与采集输出为准；未运行的组合继续保留为 `blocked` 或 `unavailable`。

> 结论边界：Windows loopback 冒烟、Web/Vitest、Android 0.8.4 构建与 Maven 制品验证已完成；Android 真机更新安装因签名冲突失败，未执行启动、日志或截图；PICO 模拟器在降低内存占用的续跑中未启动，PICO 真机/Spatial Workbench/runner 仍为外部阻塞。以上结果不代表 205 个矩阵组合已逐项通过。

## 1. 环境与基线

| 项目 | 实测值 |
| --- | --- |
| 基线提交 | `6627c9e80a33c16e87f80db86dc187a289414219` |
| 工作分支 | `5102a/okr-e2e-runtime` |
| 宿主系统 | Windows x64 |
| Node / Python | `v24.19.0` / `3.12.10` |
| Android 工具链 | JDK 17、Gradle `8.10.2`、Android SDK `35`、arm64-v8a |
| 主仓源码版本 | `0.8.4`（`package.json` / `Cargo.toml`） |
| 主仓 release 二进制 | `aether-host.exe`、`aether-viewer.exe`（见第 2 节摘要与版本说明） |

## 2. Windows 本机 host → viewer loopback

运行真实 `aether-host.exe` 与 `aether-viewer.exe`，使用临时隔离的 key 与 `AETHER_CONFIG_DIR`，通过 loopback 建立 Route A2 会话并发送 `--demo-frames 5`。命令：

```powershell
node scripts/e2e/run-loopback-smoke.mjs `
  --host "$MAIN_REPO\target\release\aether-host.exe" `
  --viewer "$MAIN_REPO\target\release\aether-viewer.exe" `
  --frames 5 `
  --out artifacts\e2e-runtime\loopback-smoke-current.json
```

真实结果（`exit 0`）：

- `status: pass`，`frame_chain_passed: true`。
- host 发送 5 帧，viewer 接收 5 帧：MoQ relay 1 帧、P2P FEC 4 帧。
- viewer 收到 `StillRefinementFrame base_frame_id=5`，并输出 `E2E Route A2 verification completed successfully frames_received=5 still_received=true`。
- 进程退出码：viewer `--print-id` = `0`，viewer = `0`，host = `0`。
- 证据写入 `artifacts/e2e-runtime/loopback-smoke-current.json`（被 `.gitignore` 忽略）；日志中的 endpoint ID、对端标识与地址已由 runner 脱敏。

二进制摘要与版本：

| 二进制 | 字节数 | SHA-256 | 版本/说明 |
| --- | ---: | --- | --- |
| `aether-host.exe` | 27,147,776 | `62c5ff47e4f3e70e4b0da147961706d31341e8c931d9c6fe68d437255471971b` | 主仓现有 release 构建；`--version` 不是受支持参数（退出 1），未从二进制得到版本号 |
| `aether-viewer.exe` | 28,578,816 | `3ba2cf1164525b21da6ba69c7201d8ee8aa3f6e9dac31ae669290da85d62fa2f` | `aether-viewer --version` 自报 `AetherDesk v0.6.1 (3bf42f5) [windows-x86_64]`，退出 0 |

边界：这是真实二进制、真实本机 loopback 协议与真实帧链路的冒烟；帧内容来自 host 的 `--demo-frames` 合成演示源。它证明 handshake、relay/P2P FEC 帧交付、StillRefinement 与进程正常退出，但不等同于真实桌面采集首帧、真实 HID 输入、剪贴板、文件传输或重连 E2E，也不等同于“从当前 0.8.4 基线重新构建的桌面二进制”验证。完整桌面任务需从当前源码构建桌面二进制并接入真实输入/采集 runner，见第 5 节。

## 3. Web / Vitest

在 worktree 根目录使用已安装依赖执行：

```powershell
.\node_modules\.bin\vitest.cmd run --dir apps/web-desktop --maxWorkers=2
```

真实结果（`exit 0`）：`5` 个测试文件通过，`19` 个测试通过，0 失败（运行耗时约 24 秒）。

边界：这是 Web/前端源码测试的真实运行结果，不是 Tauri/egui 桌面进程、真实窗口或两端的串流 E2E。Web 平台在矩阵中仍为 `unsupported`，其余 PC 运行时任务继续 `blocked`。

## 4. Android 0.8.4 构建、制品与设备

### 4.1 构建

环境变量设置：

```powershell
$env:JAVA_HOME = '<JDK17_HOME>'
$env:ANDROID_HOME = '<ANDROID_SDK>'
$env:ANDROID_SDK_ROOT = '<ANDROID_SDK>'
```

SDK AAR 构建与 MavenLocal 发布（`exit 0`，`BUILD SUCCESSFUL`）：

```powershell
gradle -p apps\android --no-daemon "-Dorg.gradle.jvmargs=-Xmx1200m -Dfile.encoding=UTF-8" `
  :aether-client-sdk:assembleRelease `
  :aether-client-sdk:publishReleasePublicationToMavenLocal
```

Debug APK 构建（`exit 0`，`BUILD SUCCESSFUL`）：

```powershell
gradle -p apps\android --no-daemon "-Dorg.gradle.jvmargs=-Xmx1200m -Dfile.encoding=UTF-8" `
  :app:assembleDebug
```

### 4.2 制品校验

| 制品 | 大小 | SHA-256 | 校验 |
| --- | ---: | --- | --- |
| `apps/android/app/build/outputs/apk/debug/app-debug.apk` | 33,727,750 | `066e2f9a67fe3ca1b2bd9ff3c8774d4904c0a40a13b457d8c162cbdb503417f6` | `aapt2 dump badging` 退出 0：`com.aetherdesk`、`versionCode=84`、`versionName=0.8.4`、`compileSdk 35`、`targetSdk 35`、`minSdk 26`、`native-code: arm64-v8a`；`apksigner verify` 退出 0（Android Debug 证书，SHA-256 `c4a3a58a78624efbc1d2b213c3bce7ab98d624e07c787cc42bd46bd797d3d9c7`） |
| `sdk/android/maven/com/aetherdesk/aether-client-sdk/0.8.4/aether-client-sdk-0.8.4.aar`（仓库内 Maven，Release） | 9,019,170 | `b1ea910625662f50da6220f95f5456b9e446b0f370678c5e1f5232f2183dfce9` | 与 `apps/android/aether-client-sdk/build/outputs/aar/aether-client-sdk-release.aar` 摘要一致；包含 `jni/arm64-v8a/libaether_mobile_ffi.so` |
| `aether-client-sdk-0.8.4-sources.jar` | 47,537 | `9f76e7d16ace15fe42f1fa7fa38053f0880d2677d6b4ed548caea8ee58396d71` | 随 Maven 目录提交并经 `SHA256SUMS.txt` 校验 |
| `aether-client-sdk-0.8.4.pom` | 1,786 | `28567220ef0341b15f31181e1a0823b1fb7ef9e61e8dca35d89d548f078d3af8` | 版本 `0.8.4`，无 `androidx.compose` 依赖 |
| `aether-client-sdk-0.8.4.module` | 4,590 | `dee70132c1565ae9fd1fa8647a15424311b3b1b3b1e684dc392a6efd2102fc5e` | Gradle `8.10.2`；记录 AAR 的 size 与 SHA-256 |

16 KB 对齐：`zipalign -c -P 16 -v 4 apps/android/app/build/outputs/apk/debug/app-debug.apk` 退出 0（`Verification succesful`），APK 内 arm64 `.so`（`libaether_mobile_ffi.so`、`libandroidx.graphics.path.so`、`libimage_processing_util_jni.so`、`libjnidispatch.so`、`libsurface_util_jni.so`）均通过 16 KB 页对齐检查。

仓库内 Maven 坐标与消费方式见 `sdk/android/maven/README.md`：

- 坐标：`com.aetherdesk:aether-client-sdk:0.8.4`
- 本分支固定提交的 raw 仓库地址：`https://raw.githubusercontent.com/5102a/aether-desk/<commit-sha>/sdk/android/maven`
- 合并后可用 `https://raw.githubusercontent.com/5102a/aether-desk/main/sdk/android/maven`
- AAR 直链：`https://raw.githubusercontent.com/5102a/aether-desk/<commit-sha>/sdk/android/maven/com/aetherdesk/aether-client-sdk/0.8.4/aether-client-sdk-0.8.4.aar`

### 4.3 设备安装与运行

ADB 可见两台去重后的 Android 设备：

- Google Pixel 8a（`akita`），Android 17 / API 37，无线 ADB 在线；已有 `com.aetherdesk` 0.8.4（versionCode 84，targetSdk 37，签名 `34810fb`）。
- Pico `B3110`（`swan`），Android 16 / API 36，ADB 在线；它是 Android 设备，不是 PICO OS 6 Spatial Workbench 宿主，也没有证据可充当已验证的 AetherDesk Host 对端。

安装当前 worktree 的 Debug APK：

```powershell
adb -s <pixel-wireless-transport> install -r -d apps\android\app\build\outputs\apk\debug\app-debug.apk
```

真实结果（`exit 1`）：

```text
INSTALL_FAILED_UPDATE_INCOMPATIBLE: Existing package com.aetherdesk signatures do not match newer version; ignoring!
```

现有设备包签名与本次 debug 签名不一致，因此没有覆盖安装。为避免清除用户数据，没有执行 `adb uninstall` 或 `adb install -r` 绕过签名；因此没有启动 app、没有 logcat、没有截图，也没有执行任何 Android 真机 pairing/streaming/input E2E。该结果必须记为 `fail`（安装阶段）/ `blocked`（后续 E2E），不得记为 pass。

`node scripts/e2e/collect-mobile.mjs --json --out artifacts/e2e-runtime/mobile-collector.json` 的真实退出码为 `1`，输出：

- `e2e_status: blocked`
- `reason: Android device/artifacts detected, but no real E2E runner executed.`
- `artifacts.apk_built: true`，`artifacts.aar_built: true`
- `prerequisites.second_peer: true` 仅表示设备数量/去重后可见；`system_capture_consent: false`、`accessibility_enabled: false`、`e2e_runner_configured: false`
- 输出已保存至 `artifacts/e2e-runtime/mobile-collector.json`（忽略文件，含敏感设备标识不提交）

## 5. PICO 与外部阻塞清单

### 5.1 本轮 PICO 采集

按“降低内存占用、停止模拟器、优先制品与测试”的续跑要求，未启动 AVD `Pico`，未运行 PICO 模拟器软件冒烟；仅执行只读采集：

```powershell
node scripts/e2e/collect-pico.mjs --json --out artifacts/e2e-runtime/pico-collector.json
```

真实结果（`exit 1`）：

- `e2e_status: unavailable`
- `artifacts.aar_built: true`（0.8.4 AAR 已构建并提交）
- `blockers: ["no_pico_device", "spatial_workbench_host_missing", "pico_slot_surface_runner_not_configured"]`
- `prerequisites`: `pico_os_6=false`、`spatial_workbench_host=false`、`sdk_aar_0_8_4=true`、`multi_slot_runner=false`、`surface_hot_switch_probe=false`、`input_mapping_probe=false`、`rotation_probe=false`、`disconnect_probe=false`
- 未发现 PICO OS 6 真机、`hdc` 设备或 `PICO_DEVICE_SERIAL`；未发现 `SPATIAL_WORKBENCH_PATH` 指向的宿主
- 输出保存至 `artifacts/e2e-runtime/pico-collector.json`

### 5.2 外部/工程阻塞清单与解除条件

| 范围 | 当前状态 | 缺失资源 | 责任方 | 解除条件 |
| --- | --- | --- | --- | --- |
| Windows 完整桌面 E2E | blocked | 从当前 `0.8.4` 基线构建的桌面二进制、真实桌面采集、真实 HID/剪贴板/文件/重连 runner 与第二对端 | 桌面运行时维护者 | 产出当前基线二进制摘要并完成真实桌面任务采集 |
| macOS / Linux 桌面 E2E | blocked / experimental | macOS 真机与屏幕录制/辅助功能权限；Linux 需区分 X11（`xdotool`）与原生 Wayland，Host 实时桌面捕获未实现 | macOS / Linux 桌面维护者 | 提供对应真实主机、权限与采集/输入实现后跑 runner |
| Android 真机安装与 E2E | install fail；E2E blocked | 与设备已安装包匹配的 release 签名 keystore，或用户授权清除现有包数据；系统屏幕捕获同意、Accessibility 授权、真实配对/串流 runner 与可用 Host 对端 | Android 维护者 + 设备所有者 | 提供签名一致的 APK 或明确授权卸载；在设备完成安装、首帧、输入、剪贴板、重连等真实证据 |
| PICO OS 6 / Spatial E2E | unavailable | PICO OS 6 物理头显 + `hdc` 调试授权/`PICO_DEVICE_SERIAL`；Spatial Workbench 宿主 + `SPATIAL_WORKBENCH_PATH`；多槽位/Surface 热切/HID/转屏/断连 runner | 用户（设备/物理连接授权）+ PICO/Spatial 维护者（宿主与 runner） | 头显连接并授权；宿主路径可用；runner 产出各槽位与 Surface/HID/断连回执；之后再决定是否补 AVD `Pico` 软件冒烟 |
| iOS 真机 E2E | unverified / blocked | macOS + Xcode、Apple 开发者签名/provisioning、真实 arm64 设备与第二对端 | iOS 维护者 + Apple 账号所有者 | 提供签名证书、provisioning 和真机，跑真实 E2E |
| 205 组合矩阵 | 205 blocked | 每个 `task::platform::network` 的真实结果、日志与制品；`run-e2e-matrix.mjs --results` 适配输入 | 各平台维护者 + 集成负责人 | 按矩阵提交逐 case 真实结果；不得用本文件中的局部冒烟或构建结果填充未执行组合 |

## 6. 验证命令与真实退出码

以下为本次收尾复跑记录；所有命令在 worktree 根目录执行。

| 命令 | 真实退出码 | 结果摘要 |
| --- | ---: | --- |
| `node scripts/e2e/check-external-refs.mjs --json` | 0 | 3/3 `merged_verified`，`missing=0`、`mismatched=0`、`blocked=0` |
| `node scripts/e2e/check-external-refs.mjs --json --allow-unmerged` | 0 | 与默认一致，兼容开关不放宽校验 |
| `node --test scripts/e2e/e2e.test.mjs` | 0 | 26 项确定性测试全部通过（含非祖先提交 fail-closed） |
| `python -B scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations` |
| `node packages/tokens/scripts/verify-tokens.mjs` | 0 | Token 校验通过 |
| `node scripts/e2e/run-e2e-matrix.mjs --json` | 1 | 205/205 组合仍 blocked（无逐 case 真实结果）；属于预期状态 |
| `node scripts/e2e/audit-pc-ux.mjs --json` | 0 | 14/14 静态检查通过；`source_mode=static_source_audit`、`runtime_executed=false` |
| `.\node_modules\.bin\vitest.cmd run --dir apps/web-desktop --maxWorkers=2` | 0 | 5 个测试文件、19 个测试通过 |
| `node scripts/e2e/run-loopback-smoke.mjs --host ... --viewer ... --frames 5 --out artifacts\e2e-runtime\loopback-smoke-current.json` | 0 | 5/5 帧，仍为 `--demo-frames`，viewer 自报 0.6.1 |
| `gradle -p apps\android --no-daemon "-Dorg.gradle.jvmargs=-Xmx1200m -Dfile.encoding=UTF-8" :aether-client-sdk:assembleRelease :aether-client-sdk:publishReleasePublicationToMavenLocal` | 0 | Release AAR 与 MavenLocal 发布成功 |
| `gradle -p apps\android --no-daemon "-Dorg.gradle.jvmargs=-Xmx1200m -Dfile.encoding=UTF-8" :app:assembleDebug` | 0 | Debug APK 成功，0.8.4 / versionCode 84 |
| `aapt2 dump badging apps\android\app\build\outputs\apk\debug\app-debug.apk` | 0 | 版本、SDK、ABI 与上述表一致 |
| `zipalign -c -P 16 -v 4 apps\android\app\build\outputs\apk\debug\app-debug.apk` | 0 | 16 KB 对齐通过 |
| `apksigner verify --print-certs apps\android\app\build\outputs\apk\debug\app-debug.apk` | 0 | Android Debug 证书有效 |
| `adb ... install -r -d apps\android\app\build\outputs\apk\debug\app-debug.apk` | 1 | `INSTALL_FAILED_UPDATE_INCOMPATIBLE`，签名不一致 |
| `node scripts/e2e/collect-mobile.mjs --json --out artifacts\e2e-runtime\mobile-collector.json` | 1 | `e2e_status=blocked`，无真实 runner |
| `node scripts/e2e/collect-pico.mjs --json --out artifacts\e2e-runtime\pico-collector.json` | 1 | `e2e_status=unavailable`，缺设备/宿主/runner |

## 7. 证据路径与复现

本工作树生成的未跟踪证据（`.gitignore` 忽略 `artifacts/`，不随提交分发）：

- `artifacts/e2e-runtime/loopback-smoke-current.json`
- `artifacts/e2e-runtime/mobile-collector.json`
- `artifacts/e2e-runtime/pico-collector.json`

可复现制品：

- `sdk/android/maven/com/aetherdesk/aether-client-sdk/0.8.4/`（AAR、POM、module、sources、SHA256SUMS）
- `apps/android/app/build/outputs/apk/debug/app-debug.apk`（Gradle 构建输出，不提交）

确定性测试覆盖：

- 外部引用 v2：合并提交为 HEAD 祖先、提交与 HEAD blob 摘要一致、归一化工作树摘要一致、必需字段存在；缺失、漂移、非祖先提交与非法清单均 fail-closed，`--allow-unmerged` 不放宽。
- loopback runner：严格参数、帧计数/退出码判定与日志脱敏，不能伪造 pass。
- Maven 仓库：文件存在、`SHA256SUMS.txt` 与 AAR/module 元数据一致、AAR 含 arm64 FFI `.so`、无 Compose 依赖。

所有未列出的平台、设备、网络组合与用户任务仍保持 blocked/unavailable，直到有真实执行证据。

## 8. 2026-12-20 真机接入准备（OKR-G3 / item 108）

本节记录**准备工作**，不产生新的真机运行时证据，也不修改第 1–7 节的历史实测数字与结论。

- 新增 [`docs/DEVICE_ONBOARDING.md`](DEVICE_ONBOARDING.md)：Pixel（USB/无线 ADB、RSA 授权、只读 `getprop`/`pm list packages`/`dumpsys package` 与无人值守 preflight）、`INSTALL_FAILED_UPDATE_INCOMPATIBLE` 成因与最小处置选项（匹配 keystore 或经用户明确授权卸载旧包；只列选项，不代执行）、PICO（AVD/真机 + Spatial Workbench 对端）、iOS（macOS/Xcode 签名与真机）只读就绪判定，以及 `matrix.json` 205 组合按设备/网络归类。
- 新增 [`scripts/perf/unattended.mjs`](../scripts/perf/unattended.mjs) 与 [`scripts/perf/run-unattended.mjs`](../scripts/perf/run-unattended.mjs)：前置检查（Pixel 在线与型号、探测 URL/token、relay 可达、主机侧采样器、磁盘与时长预算）→ 逐硬件 profile 执行（默认 30 次重复、8h soak 按 16×1800s 分段与 `checkpoint.json` 断点续跑）→ 可核验证据包（`preflight.json`、`checkpoint.json`、`summary.json`、`MANIFEST.json`、原始 `runs/**/result.json` 与 `runner.log`）。前置缺失结构化 `blocked`（exit `2`），不建立 checkpoint/不启动单元；单元 `release_gate_eligible` 由 `evaluateReleaseGate` 重算，不信任自报；无 fake-pass。
- 新增 [`scripts/perf/simulated-weak-net.mjs`](../scripts/perf/simulated-weak-net.mjs)：仅生成模拟弱网计划（Linux 专用 network namespace 内 `lo` + `tc netem`，默认 RTT 80ms / 抖动 15ms / 丢包 3%），显式标注「模拟弱网」、`simulated: true`、`eligible_for_real_hardware_profile: false`、`eligible_for_soak_conclusion: false`；不执行任何网络命令，拒绝 `--apply`/`--revert`，不得计入真实硬件 profile、8h soak 或 205 组合 E2E 结果。
- 当前真机与 E2E 状态保持不变：Pixel 历史安装失败（签名不一致）后未执行启动/日志/截图，Android E2E 仍 `blocked`；PICO 仍 `unavailable`（无 PICO OS 6 真机、无 Spatial Workbench 宿主、无多槽位/Surface runner）；iOS 仍 `unverified`/`blocked`（仅 CI 未签名 arm64 构建）；205/205 矩阵组合仍 `blocked`；KR 2.1–2.4 与 8h soak 无真实硬件证据。
- 本轮未连接、未安装、未卸载、未驱动任何真实设备，未启动/停止 `aether-host`，未修改 `AetherDeskHostDaemon` 计划任务，未执行桌面捕获/输入注入或网络整形命令。低层双端真实硬件 executor 尚未实现：即使真机前置就绪，`run-benchmark.mjs --hardware-runner` 对硬件 profile 仍按设计输出 `blocked`（exit `2`），无人值守编排会在首个单元 halt 并保留断点，不会用本机回环或模拟弱网数据填充。
- 本切片的静态检查、确定性测试、CLI 前置缺失实测与 `--validate-only` 真实退出码记录在本次交付的 PR 描述与 worker 回执中；未实测项（真实 Pixel/PICO/iOS、真实 relay、真实 `tc netem`、8h 双端 soak）在上文与 [`docs/PERF_HARNESS.md`](PERF_HARNESS.md) 第 15 节如实列明。
