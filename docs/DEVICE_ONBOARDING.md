# AetherDesk 真机接入检查清单与就绪判定

本文是 **OKR-G3 / item 108** 的真机接入准备清单，配套无人值守性能编排入口 [`scripts/perf/run-unattended.mjs`](../scripts/perf/run-unattended.mjs)、[`scripts/perf/unattended.mjs`](../scripts/perf/unattended.mjs)、模拟弱网方案 [`scripts/perf/simulated-weak-net.mjs`](../scripts/perf/simulated-weak-net.mjs) 与既有 E2E 采集器。本文只定义**只读检查**与**最小处置选项**，不代表任何设备已连接、已安装、已授权或已通过验证。

> 边界：本轮准备不连接、不安装、不卸载、不驱动任何真实设备，不要求提权，也不修改系统功能。真机未就绪期间，KR 2.1–2.4 与全部 E2E 组合继续保持 `blocked` / `unavailable`；任何 harness 或 collector 都不得输出 fake-pass。历史运行时证据（2026-12-19，`0.8.4` 制品）保持原样，见 [`docs/E2E_RUNTIME_EVIDENCE.md`](E2E_RUNTIME_EVIDENCE.md)。

## 0. 一分钟就绪总览

| 设备/平台 | 当前状态 | 只读就绪判定命令 | 未就绪时的表现 |
| --- | --- | --- | --- |
| Pixel（Android 第二端） | 历史上 ADB 可见但安装因签名不一致失败；当前未验证 | `adb devices -l` + `run-unattended.mjs --preflight-only` | `adb_not_found` / `second_endpoint_unauthorized` / `second_endpoint_model_mismatch` 等 blockers，退出码 `2` |
| PICO OS 6 真机 | `unavailable`（无 OS 6 真机 / 无 Spatial Workbench 宿主 / 无多槽位 runner） | `node scripts/e2e/collect-pico.mjs --json` | `e2e_status: unavailable`，退出码 `1` |
| iOS 真机 | `unverified` / `blocked`（仅 CI 未签名 arm64 构建） | 在 macOS 上执行 `xcodebuild` / `codesign` / `devicectl` 只读命令 | Windows 上命令不可用；未签名或未连接即 `blocked` |
| 桌面 Windows/macOS/Linux | 本机 loopback 冒烟通过；真机双端全链路未验证 | `run-benchmark.mjs --validate-only` 与 `run-unattended.mjs --preflight-only` | 缺双端/隔离中继/输入注入器时结构化 `blocked`，退出码 `2` |

Vendor/工具说明：

- `adb` 来自 Android platform-tools。若不在 `PATH`，可安装 platform-tools 或通过 `--adb <path>` / `ADB_PATH` 指定；未找到时 preflight 明确报 `adb_not_found`，不会静默跳过。
- Node 脚本只调用只读命令并解析输出；不会自动执行 `adb install`、`adb uninstall`、`adb shell am start`、系统授权或网络整形命令。
- 任何 token、设备序列号、账号密钥都不写入文档、提交或日志；preflight 只报告“是否存在”，不打印值。

---

## 1. Pixel（Android 第二端 / 被测端）

### 1.1 接入前提与只读检查

物理机：Google Pixel 8a（`akita`）或同族 Pixel；USB 调试已开启、主机 RSA 指纹已在设备上确认、USB 线支持数据传输。历史上该机通过无线 ADB 可见；无论 USB 还是无线 ADB，只读检查口径相同。

```sh
# 1) 设备列表与授权状态：期望状态为 device（不是 unauthorized/offline）
adb devices -l
# 期望类似：
# List of devices attached
# <SERIAL>    device product:akita model:Pixel_8a device:akita transport_id:1

# 2) 型号、系统与序列号（只读 getprop）
adb -s <SERIAL> shell getprop ro.product.manufacturer   # 期望：Google
adb -s <SERIAL> shell getprop ro.product.model          # 期望：Pixel 8a
adb -s <SERIAL> shell getprop ro.product.device         # 期望：akita
adb -s <SERIAL> shell getprop ro.build.version.release  # 历史采集中为 17；以现场为准
adb -s <SERIAL> shell getprop ro.build.version.sdk      # 历史采集中为 37；须 >= 26
adb -s <SERIAL> shell getprop ro.serialno

# 3) 是否已安装 com.aetherdesk（只读）
adb -s <SERIAL> shell pm list packages com.aetherdesk
# 已安装期望：package:com.aetherdesk；未安装则无输出

# 4) 已安装版本与签名（只读，用于判断覆盖安装是否兼容）
adb -s <SERIAL> shell dumpsys package com.aetherdesk | grep -E "versionName|versionCode|signatures"
# 期望看到 versionName/versionCode（历史为 0.8.4/84；当前源码为 0.8.5/85）与 signatures 十六进制前缀
```

判定标准：

- `adb devices -l` 出现 `device` 状态且型号为 Pixel（`Pixel 8a` / `akita` 或同族 Pixel）；`unauthorized` 时须由设备所有者在本机弹窗点“允许 USB 调试”，本清单不代处理。
- Android API 级别满足 `minSdk 26`（Build 约束见 `apps/android/app/build.gradle.kts`）。
- 系统屏幕捕获同意、前台服务、Accessibility 授权属于真机运行阶段；仅“设备在线”不等于 E2E 或性能证据就绪。

无人值守 preflight 只读判定（对设备只做 `adb devices -l` 与 `getprop`，不安装/启动应用）：

```sh
node scripts/perf/run-unattended.mjs \
  --profile lan-p2p-1080p60 --repeats 1 --soak-seconds 60 --soak-segment-seconds 60 \
  --output-dir artifacts/perf/unattended-preflight \
  --preflight-only --json
```

- 期望（真机、工作树干净、主机采样器可用、磁盘充足）：退出码 `0`，JSON `status: "ready"`，`blockers: []`，`device.model: "Pixel 8a"` 且不包含任何 token 值；证据包写 `preflight.json` + `MANIFEST.json`（`artifacts/perf/` 已忽略，不提交）。
- 缺任一前置：退出码 `2`，`status: "blocked"`，`blockers[]` 含结构化代码（如 `adb_not_found`、`adb_devices_failed`、`second_endpoint_not_found`、`second_endpoint_unauthorized`、`no_second_endpoint_online`、`second_endpoint_model_mismatch`、`host_sampler_unavailable`、`disk_budget_insufficient`、`duration_budget_exceeded`、`worktree_dirty`、`probe_url_missing`、`probe_token_missing`、`relay_unreachable`、`network_impairment_interface_missing`）。preflight 不通过时不会创建 `checkpoint.json` 或 `runs/`，不会启动任何单元。
- `wan-relay-1080p60` 额外要求 `AETHER_PROBE_URL` 与 `AETHER_PROBE_TOKEN`（token 只从环境变量或 `--relay-token-env` 指定变量读取，不落命令行、不进日志）；`lan-p2p-1080p60` 不要求中继凭据。

### 1.2 `INSTALL_FAILED_UPDATE_INCOMPATIBLE` 成因与最小处置选项

历史事实（见 [`docs/E2E_RUNTIME_EVIDENCE.md`](E2E_RUNTIME_EVIDENCE.md) 第 4.3 节与 5.4 节）：

- 设备上已安装 `com.aetherdesk` 0.8.4（`versionCode 84`，签名十六进制前缀 `34810fb`）；
- 该 worktree 构建的 Debug APK 使用 Android Debug 证书（SHA-256 `c4a3a58a78624efbc1d2b213c3bce7ab98d624e07c787cc42bd46bd797d3d9c7`），与设备现有包签名不一致，`adb install -r ...` 返回 `INSTALL_FAILED_UPDATE_INCOMPATIBLE`（exit 1）。

成因：Android 包管理器禁止用**签名不同**的 APK 覆盖已安装的同 `applicationId` 包；`-r` 只能替换签名一致且版本允许的包。

最小处置选项（**只列选项，不代执行，不在本任务中改动设备**）：

| 选项 | 做法 | 影响 | 前置条件 |
| --- | --- | --- | --- |
| A. 使用与设备现有包一致的 keystore 签名新 APK | 在构建环境配置 `ANDROID_KEYSTORE_PATH`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEYSTORE_ALIAS`、`ANDROID_KEYSTORE_KEY_PASSWORD` 后运行 Gradle `assembleRelease`；或使用历史 0.8.4 Debug 构建所用的同一把 debug keystore；用 `apksigner verify --print-certs <apk>` 核对证书摘要与设备已安装包一致 | 保留设备应用数据、配对与设备 ID；不丢失已有会话 | 持有与设备现有包一致的密钥；未配置 release 签名时构建只输出 `app-release-unsigned.apk`，绝不回退 debug keystore |
| B. 用户明确授权后卸载旧包再装新 APK | 由设备所有者在设备上或明确授权后执行 `adb -s <SERIAL> uninstall com.aetherdesk`，再 `adb -s <SERIAL> install <apk>` | **清除应用数据**：本地配对、设备 ID、设置全部丢失，需要重新配对 | 设备所有者明确授权；本仓库工具不自动执行卸载或安装 |

禁止：

- 不得用忽略签名校验的 `adb install -r`、`--bypass-low-target-sdk-block` 或其他绕过手段强行覆盖；签名不一致是安全边界，不是 harness 应绕过的错误。
- 不得自动卸载、自动安装、自动点击设备授权或系统捕获同意。
- 在选项 A/B 落地后，仍须由真机执行阶段实际安装并记录 APK 摘要、包版本与设备签名前缀；未执行前安装与 E2E 保持 `blocked`。

---

## 2. PICO（PICO OS 6 真机 / AVD + Spatial Workbench 对端）

### 2.1 前提与只读判定

真机证据前提：

- PICO OS 6 物理头显、`hdc` 调试授权，可选 `PICO_DEVICE_SERIAL` 指定设备；第二真实对端（Android/桌面）。
- 可运行的 Spatial Workbench 宿主（环境变量 `SPATIAL_WORKBENCH_PATH` 指向其路径）。
- `aether-client-sdk` AAR（历史 0.8.4 已在 `sdk/android/maven/`；当前源码版本 0.8.5）与多槽位/Surface/HID/转屏/断连 runner。
- 注意：`Pico B3110`（`swan`，Android 16/API 36）只是 Android ADB 可见设备，**不是 PICO OS 6 / Spatial 宿主**，不能据此声明 PICO 就绪。

AVD 选项：

- AVD `Pico` 仅可用于本地软件冒烟/UI 布局预检，**不是真机**，不能计入真实 PICO 硬件 profile、8h soak 或矩阵 E2E pass；低内存环境下不得为跑 AVD 而牺牲主机头寸。是否启动 AVD 由后续任务单独决定，本轮未启动、未验证。

只读检查：

```sh
node scripts/e2e/collect-pico.mjs --json
node scripts/e2e/collect-mobile.mjs --json
```

期望与未就绪输出：

- 未就绪：`collect-pico.mjs` 退出码 `1`，`e2e_status: "unavailable"`，blockers 形如 `no_pico_device`、`spatial_workbench_host_missing`、`pico_slot_surface_runner_not_configured`；`collect-mobile.mjs` 显示 Android readiness，`e2e_status: "blocked"`（仅只读，不代表 E2E 通过）。
- 就绪判定：`collect-pico.mjs` 看到 `pico_os_6=true`、`spatial_workbench_host=true`、`multi_slot_runner` 等真实前提；即使采集器不再 unavailable，仍需真实 runner 产出各槽位与 Surface/HID/断连回执后才算 pass。当前状态：`unavailable`。

---

## 3. iOS（签名与真机）

### 3.1 前提与只读判定

前提：

- macOS + Xcode（含对应 iOS SDK）。
- Apple 开发者签名身份与 provisioning profile（真机安装必需）；仓库 CI 的未签名 arm64 device build **不等于**可安装或 E2E 通过。
- 至少一台真实 arm64 iOS 设备及第二真实对端；真机信任与屏幕录制/辅助功能（或系统对应能力）授权。

在 macOS 上的只读检查：

```sh
xcodebuild -version
# 期望：Xcode <版本> / Build version <号>；缺失则 blocked

xcrun devicectl list devices
# 期望：列出已连接/已信任的物理 iOS 设备（名称、UDID、连接状态）；未列出真机则 blocked
# 备用：xcrun xctrace list devices

security find-identity -v -p codesigning
# 期望：至少 1 个有效签名身份（"Apple Development: ..." 或 "Apple Distribution: ..."），
#       且 "N valid identities found" 中 N >= 1
```

判定标准：

- Windows 本机无法执行以上 macOS 命令时，iOS 直接标记 `blocked`，不得用 CI 未签名构建替代。
- 只有当“有效签名身份 + provisioning + 已连接真机 + 第二对端”全部满足，才可进入真机安装与 E2E；本轮未验证，iOS 仍为 `unverified` / `blocked`。

---

## 4. 205 组合按设备与网络归类

数据来源：`scripts/e2e/matrix.json`（14 项主任务 × 7 平台 × 各自网络集合），展开共 **205** 组合，其中 **P0 147** 个；与 `scripts/e2e/run-e2e-matrix.mjs` 一致。当前 205 组合全部为 `blocked`（无逐 case 真实结果）。

### 4.1 按平台（设备/宿主）

| 平台 | 组合数 | P0 | 活跃组合（非 unsupported） | supported | experimental | unsupported | 需要的设备/宿主 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| windows | 29 | 21 | 27 | 21 | 6 | 2 | Windows x64 桌面 Host/Viewer 双真实进程；真实采集/输入权限 |
| macos | 29 | 21 | 27 | 21 | 6 | 2 | Apple Silicon macOS Host/Viewer；屏幕录制/辅助功能权限 |
| linux | 29 | 21 | 27 | 0 | 27 | 2 | Linux X11（`xdotool`）；原生 Wayland 输入不可用、Host 实时捕获未实现 |
| android | 30 | 21 | 30 | 27 | 3 | 0 | Pixel/Android 真机 + 真实 Host 对端；系统捕获同意、Accessibility |
| ios | 29 | 21 | 27 | 0 | 27 | 2 | macOS + Xcode + 签名/provisioning + arm64 真机 + 第二对端 |
| web | 29 | 21 | 0 | 0 | 0 | 29 | 无真实协议/视频/输入能力（demo bridge only），不计 pass |
| pico | 30 | 21 | 24 | 0 | 24 | 6 | PICO OS 6 头显 + Spatial Workbench 宿主 + AAR + 第二对端 |

平台合计：205；活跃 162（`windows/macos/linux/ios` 各 27 + `android` 30 + `pico` 24）；web 29 全部 unsupported。

### 4.2 按网络

全量网络分布：`direct_p2p` 91、`relay_fallback` 91、`network_switch` 7、`reconnect` 9、`offline` 7（合计 205）。活跃组合分布：`direct_p2p` 71、`relay_fallback` 71、`network_switch` 6、`reconnect` 8、`offline` 6（合计 162）。

| 网络 | 需要的环境 | 说明 |
| --- | --- | --- |
| `direct_p2p` | 同一局域网内双真实终端（或真机 + 真实 Host 对端） | 覆盖配对、握手、首帧、多屏、键鼠/触控、剪贴板、文件、PTY、端口转发、安全视图/断开等 |
| `relay_fallback` | 可达的隔离中继 + 禁止直连或跨网环境；性能 harness 需 `AETHER_PROBE_URL` / `AETHER_PROBE_TOKEN` | 重点验证中继回退路径与鉴权；不得把 loopback smoke 当作 relay 证据 |
| `network_switch` | 可控主机网络（Wi-Fi/热点切换、隔离环境） | 仅在 `disconnect-reconnect`（各平台）与 `pico-multislot-hotswitch`（Android/PICO）出现 |
| `reconnect` | 可控断网/恢复（隔离网络命名空间、虚拟网卡或热点） | `disconnect-reconnect` 全平台 + Android/PICO `pico-multislot-hotswitch` |
| `offline` | 可控离线环境 | `disconnect-reconnect` 全平台；验证离线语义与恢复后状态 |

### 4.3 按设备拆分到任务

- **Android 30 组合**：`pair-invite`、`connect-handshake`、`open-stream-first-frame`、`multiscreen-switch`、`keyboard-input`、`pointer-touch-input`、`clipboard-sync`、`file-transfer`、`pty-terminal`、`port-forward-socks5`、`security-view-only`、`secure-disconnect` 各 `direct_p2p` + `relay_fallback`（12×2=24，全部 supported）；`disconnect-reconnect` 为 `network_switch` + `reconnect` + `offline`（3，supported）；`pico-multislot-hotswitch` 为 `direct_p2p` + `relay_fallback` + `reconnect`（3，experimental，需 Android + PICO 双端）。合计 30（supported 27 / experimental 3）。
- **PICO 30 组合**：`pair-invite`、`connect-handshake`、`open-stream-first-frame`、`multiscreen-switch`、`keyboard-input`、`pointer-touch-input`、`clipboard-sync`、`security-view-only`、`secure-disconnect` 各 `direct_p2p` + `relay_fallback`（9×2=18）；`disconnect-reconnect` 3（`network_switch`/`reconnect`/`offline`）；`pico-multislot-hotswitch` 3（`direct_p2p`/`relay_fallback`/`reconnect`）——以上 24 个 experimental；`file-transfer`、`pty-terminal`、`port-forward-socks5` 各 `direct_p2p` + `relay_fallback`（6 个 unsupported）。合计 30。
- **iOS 29 组合**：与 Android 同任务结构，但除 `pico-multislot-hotswitch` 2 个 unsupported 外，其余 27 个全部 experimental；需 macOS/Xcode/签名/真机。
- **Windows/macOS/Linux 各 29 组合**：活跃 27；2 个 unsupported 均为 `pico-multislot-hotswitch` 的 `direct_p2p` + `relay_fallback`。Windows/macOS 为 21 supported + 6 experimental；Linux 为 27 experimental。Web 29 组合全部 unsupported。
- **`pico-multislot-hotswitch`（实验性）**：Android 3 与 PICO 3 共 6 个组合，需要 Android 与 PICO OS 6 双端同时在线；当前两端均未就绪。

### 4.4 模拟弱网与真实网络证据的边界

- `scripts/perf/simulated-weak-net.mjs` 仅提供 **plan-only** 的网络整形命令模板（Linux 隔离 network namespace 内 `lo` + `tc netem delay 40ms 15ms distribution normal loss 3%`；源自 `profiles.json` 的 `weak-net` 默认 RTT 80ms / 抖动 15ms / 丢包 3% / 突发 0.5%）。它**不执行任何命令**，拒绝 `--apply` / `--revert`。
- 其输出与 future 回执必须显式标注 `simulated: true`、`label: "模拟弱网"`、`evidence_class: "simulated-weak-net"`、`eligible_for_real_hardware_profile: false`、`eligible_for_soak_conclusion: false`。模拟弱网结果**不得**计入真实硬件 profile、`measured`、发布门禁或 8h soak 结论，也不得填入 205 组合的真实 E2E 结果。
- 矩阵中的 `network_switch` / `reconnect` / `offline` 仍需真实可控主机网络/热点与隔离环境；`weak-net` 性能 profile 在真机上需要真实可控网络损伤接口（如独立损伤网关或经批准的 `tc netem`）与固定 seed，不能用回环模拟替代。
- `burst_pct` 仅作为参数元数据记录，当前 netem 模板未模拟突发丢包；seed 仅作元数据，不保证逐包可复现。

---

## 5. 就绪后的执行顺序（概述）

1. 先跑只读 preflight（`run-unattended.mjs --preflight-only`），确认 exit 0 / `status: "ready"` 且证据包 manifest 可校验；缺前置时按 `blockers[]` 补齐，不跳过。
2. 确认设备签名/安装与系统授权后，接入真实硬件 runner；真实双端 executor 已实现（`scripts/perf/hardware-executor.mjs`），就绪时 `run-benchmark.mjs --hardware-runner --target <endpoint-id> --host-isolation isolated` 会真正执行 `aether-viewer probe <target>`（绝不 `--loopback`）并产出 `result.json`/probe/trace/日志，任一真实前置缺失仍结构化 `blocked`（exit 2），无人值守编排会在首个单元按设计 halt 并保留断点，不会 fake-pass。本轮未在任何真实双端硬件上执行。
3. 8h soak 按 `--soak-seconds 28800`（默认 16×1800s 分段）执行；中断后用同一 `--output-dir` 加 `--resume` 续跑，只重跑未完成/被中断/结果复验失败的单元，summary 如实报告段间 gap；`single_continuous_session` 仅在单段配置且该段完成并通过结果复验时为 `true`。
4. 证据包用 `node scripts/perf/run-unattended.mjs --verify-bundle <dir> --json` 校验（exit 0 为完整、exit 1 为缺失/篡改/未列文件，或任一 `completed` 单元的 `result.json` 复验失败）。
5. 只有在真实设备、真实 Host 对端、真实网络与完整证据齐备后，才更新矩阵与运行时证据状态；本轮所有真机/E2E 条目继续保持 `blocked` / `unavailable`。
