# AetherDesk M1 本机调试与验收环境方案

- **适用范围**：M1 阶段（DESK-01..05、UX-01..05、NET-01..05、POWER-01..04 共 19 项）在**单台 macOS 本机**上的调试与验收可行性、无授权冒烟结果与逐项映射。
- **边界与授权**：全部调试/验收只在本机完成（macOS 本机双实例 loopback、iOS/Android 模拟器、本机 colima 容器、本机弱网，以及经本人授权后在本机安装的 UTM + Windows 11 arm64 虚拟机、Rust iOS/Android 目标、Android NDK/cargo-ndk、JDK 17/Gradle 8 等大型软件/虚拟机）；不连接外部真机，不做跨设备调试；不付费，不发布。安装大体积软件/虚拟机（约 5–7 GB ISO、40–64 GB 磁盘）前需取得本人授权，本方案给出成本与可覆盖项；遇到 TCC 授权弹窗记录为「需要本人授权」并停止，不绕过。
- **实测日期**：2027-01-02；**基线**：`main@217cfcb`（已 rebase）；**工作分支**：`test/m1-local-test-plan`。
- **实测产物**：均位于未跟踪目录 `artifacts/local-smoke/`（被 `.gitignore` 忽略，**不入 PR diff/不随提交分发**）；可复现脚本位于 `scripts/local/`。

## 1. 本机条件与总览

| 路径 | 本机条件（实查） | 可行性结论 | 冒烟结果 |
| --- | --- | --- | --- |
| a) macOS 双实例 loopback | macOS 27.3 arm64；Homebrew Rust 1.100.1（仅 `aarch64-apple-darwin` std）；CC 工具链可用 | **可行**（画面采集需 TCC，已授权时无需弹窗；未授权会弹窗→需本人授权） | 构建 + loopback 5/5 帧 + CLI 隧道 5/5 + 实屏采集 99 帧解码通过 |
| b) iOS 模拟器 | Xcode 27.3；iOS 27.3 runtime；`iPhone 18 Pro` 等模拟器；`xcodegen` 可用；**无 `rustup`、无 `aarch64-apple-ios(-sim)` Rust 目标** | **可行，需本人授权安装工具链**：模拟器可启动/截图；当前缺 Rust iOS 目标导致 XCFramework/App 无法构建；安装 `rustup` + iOS 目标（数十 MB）后可按 README 构建 | `xcodegen` exit 0；`ios-build-xcframework.sh` exit 127；`xcodebuild` exit 65；模拟器 boot + 截图成功；**当前未能验证 VideoToolbox** |
| c) Android 模拟器 | SDK `platform-tools`/`emulator`/`build-tools 34/35/37`/`platforms 35/37`；AVD `Pixel_10_API_37`（arm64-v8a）；当前**无 NDK、无 `cargo ndk`、无 `aarch64-linux-android` Rust 目标、仅 JDK 27、Gradle 9.9.4** | **可行，需本人授权安装工具链**：模拟器已可用；安装 Android NDK + `cargo-ndk` + `aarch64-linux-android` 目标 + JDK 17/Gradle 8（或升级 AGP）并确保依赖源可达后可构建 APK | 模拟器 headless 启动 12.1s；`adb` 设备/截图/日志正常；当前未产生 APK，未安装/启动 App |
| d) Linux（colima/docker aarch64） | colima aarch64、docker 29.5.2、Ubuntu 24.04 容器；已有 `rust:1.100.1-slim-bookworm` 镜像；**colima 仅挂载 `~/Developer/AgentOS/linux`**，工作树/`~/.cargo` 不在挂载内 | **可行**：`docker cp` 复制 23MB 源码 + 209MB cargo 缓存，容器内装小体积 pkg-config/ALSA/python3 后离线构建；Linux 桌面采集缺失，仅 `--demo-frames`/隧道可用 | 构建 exit 0（1m42s）；demo-frames 5/5；隧道 CLI 5/5 |
| e) 自建中继 | 本机无公网域名/证书，`deploy/relay` 的 TLS/ACME 一条命令部署不适合本机；可用 cargo 缓存离线构建 `iroh-relay 1.6.0`（与 `deploy/relay/docker-compose.yml` 同版本）`--dev` 纯 HTTP 本机中继 | **等价最小中继可行**（仅本地 HTTP dev，非生产 TLS） | 本地中继 `/ping`=200、`/relay`=400；host 连接首帧走 `RelayFallback` 后自动升级 `DirectP2p`；`probe --test-reconnect` pass |
| f) 弱网/丢包/切网 | `dnctl`/`pfctl` 可用（sudo 非交互可用；pf 已启用，主规则含 `ai-egress`）；但主规则集无 `dummynet-anchor`，`pf.conf` 无自建 anchor | **可行**：无破坏性方案=`scripts/local/weak-net-loopback.sh` 用户态 UDP 代理（免 sudo）+ `dnctl` 专用 pipe（需本人授权时手动挂 anchor）；**系统级切网不可本机自动化** | 5% 丢包 + 30ms 单向延迟：10/10 帧；2s 起始断网：10/10 帧恢复；`dnctl` pipe 4242 配置/删除 exit 0 |
| g) Windows | 未安装 UTM/Parallels/VMware/VirtualBox，`qemu-system-aarch64` 亦不可用；`limactl` 无实例；本人已许可在本机使用模拟器/虚拟机 | **可行，需本人授权安装**：UTM + Windows 11 arm64 + Prism x86_64 功能级冒烟（成本与边界见 §3.1） | 当前未安装，未执行；不阻塞其他本机路径 |
| h) PICO | 无 PICO 真机/ADB 设备，无 PICO AVD（仅 `Pixel_10_API_37`），无 Spatial Workbench 宿主 | **不可行** | `node scripts/e2e/collect-pico.mjs --json` exit 1，`e2e_status=unavailable` |

## 2. 逐项冒烟记录（命令、退出码、输出）

统一环境：仓库根目录；`AETHER_CONFIG_DIR` 与 key 文件均使用临时隔离目录；日志已脱敏（不含 endpoint ID/地址）。

### 2.1 macOS Rust 构建与双实例 loopback（a）

```bash
cargo build --release -p aether-host -p aether-viewer
# exit 0，59.71s；target/release/aether-host（23,696,480 B，sha256 dc9e8878…）、
# aether-viewer（22,772,384 B，sha256 9d0b274d…）

node scripts/e2e/run-loopback-smoke.mjs \
  --host target/release/aether-host --viewer target/release/aether-viewer \
  --frames 5 --out artifacts/local-smoke/loopback-smoke.json
# exit 0：status=pass；sent=5 received=5（P2P FEC 4 + MoQ relay 1）；
# still_refinement_received=true；viewer/host 退出码均为 0
```

- 该冒烟使用 `--loopback` + `--demo-frames 5`（合成演示源），**不触发屏幕采集/输入注入**。
- CLI 隧道冒烟（真实双二进制、loopback、隔离配置）：

```bash
bash scripts/local/loopback-tunnel-smoke.sh --out artifacts/local-smoke/tunnel-smoke.json
# exit 0：5/5 pass，耗时 1.6s
# [pass] exec   output marker-ok, remote exit 7 -> cli exit 7
# [pass] push   cmp ok on host（中文+空格文件名 测试 文件.txt）
# [pass] pull   cmp ok on viewer
# [pass] forward local:<dynamic-port> -> host:<dynamic-port> echoed（两端均用临时空闲端口）
# [pass] shell  pty output matched (interactive tty)
```

- 未授权 peer 拒绝（host 仅 `--allow-peer` viewer key）：

```bash
aether-viewer exec --key-file other.key --loopback --direct-addr <host> --timeout 5 <host-id> -- /bin/echo pwned
# exit 1：Error: transport error: ... connection lost（Zero-Trust ACL 拒绝）
```

- 真实屏幕采集 + 解码 + 重连（`aether-viewer probe`，需要 Host 端屏幕录制 TCC；本机终端已授予 `preflightSC=1 AX=1`，全程无弹窗）：

```bash
bash scripts/local/local-relay-probe.sh --out artifacts/local-smoke/local-relay-probe.json
# 等价于：iroh-relay --dev --config-path <动态空闲端口 toml> + host --relay-url http://127.0.0.1:<free-port>/ +
# viewer probe --relay-url http://127.0.0.1:<free-port>/ --duration 2 --test-reconnect --json <host-id>
# exit 0：pass=true；decoded_frames=99；decode_errs=0；3840x2160；lost_frames=0；
# reconnect_ms=6；frames_after_reconnect=122；path_mode=DirectP2p（首帧前为 RelayFallback）
```

- probe 的 `input_probe` 明确自报：`pointer_events_sent=0`、`hardware_injection_verified=false`，并注明"protocol-level pointer probe does not verify OS injection or photon latency"——**真实输入注入未在本轮冒烟中执行**（需辅助功能权限；且自动化注入会向本机桌面发送事件，需本人授权后在专用会话执行）。
- 观测到的问题（不影响本轮结论，供后续修复）：`aether-viewer shell` 在**无 TTY 的管道 stdin** 下会空转占满 CPU 且不转发命令（实测 96.8% CPU、`timeout` 终止 exit 124）；改用真实 PTY 驱动后正常（`scripts/local/loopback-tunnel-smoke.sh` 使用 python `pty`）。

**TCC 授权边界（macOS）**：

| 能力 | 需要的 TCC 权限 | 本机实测 | 未授权时行为 |
| --- | --- | --- | --- |
| loopback 演示帧（`--demo-frames`） | 无 | 通过，无弹窗 | — |
| 隧道 `exec/shell/forward/push/pull` | 无（仅需本机文件/进程权限） | 通过，无弹窗 | — |
| Host 真实屏幕采集（ScreenCaptureKit） | 屏幕录制（Screen Recording） | 终端进程已授权（`preflightSC=1`），采集到 3840x2160 实屏 | 弹系统授权弹窗 → **需本人授权**，不绕过 |
| Host 真实键鼠注入（CGEvent） | 辅助功能（Accessibility） | 已授权（`AX=1`），本轮未实际注入 | 弹系统授权弹窗 → **需本人授权**，不绕过 |
| Viewer 解码（VideoToolbox） | 无（本机播放硬件解码） | 99 帧 0 错 | — |

### 2.2 iOS 模拟器（b）

```bash
bash scripts/ios-build-xcframework.sh
# exit 127：scripts/ios-build-xcframework.sh: line 16: rustup: command not found
# （本机为 Homebrew Rust，无 rustup，且 rustlib 仅含 aarch64-apple-darwin，无 iOS 目标）

cd apps/ios && xcodegen generate
# exit 0，生成 AetherDesk.xcodeproj

xcodebuild -project AetherDesk.xcodeproj -scheme AetherDesk \
  -destination 'platform=iOS Simulator,name=iPhone 18 Pro' -configuration Debug \
  -derivedDataPath /tmp/aether-ios-dd build
# exit 65：There is no XCFramework found at 'apps/ios/Frameworks/AetherMobileFFI.xcframework'

xcrun simctl boot "iPhone 18 Pro" && xcrun simctl bootstatus "iPhone 18 Pro" -b
# exit 0；xcrun simctl io booted screenshot artifacts/local-smoke/ios-sim-home.png 成功（71 KB）
```

- 结论：模拟器运行时与截图可用；**在补齐 Rust iOS 目标（`rustup` 或等价 toolchain + `aarch64-apple-ios-sim` std）前无法产出 XCFramework，无法构建/安装 App，因此本轮未能跑到 `VideoToolbox` 解码**。
- 可执行路径（需本人授权安装工具链）：安装 `rustup` 并 `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`（下载约数十 MB std），或提供含 iOS 目标的离线 toolchain；之后重跑 `ios-build-xcframework.sh` → `xcodebuild` → `simctl install/launch`。本轮尚未授权/执行安装。

### 2.3 Android 模拟器（c）

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
"$ANDROID_HOME/emulator/emulator" -avd Pixel_10_API_37 -no-window -no-audio \
  -no-boot-anim -gpu swiftshader_indirect -no-snapshot -read-only &
# Boot completed in 12069 ms；adb devices -> emulator-5554 device
adb -s emulator-5554 shell getprop ro.build.version.release   # 17
adb -s emulator-5554 shell getprop ro.product.cpu.abi          # arm64-v8a
adb -s emulator-5554 shell wm size                             # Physical size: 1080x2424
adb -s emulator-5554 exec-out screencap -p > artifacts/local-smoke/emulator-home.png  # 1.39 MB
adb -s emulator-5554 logcat -d -t 5                            # 正常输出
```

- APK 构建**失败/阻塞**（非耗时问题）：
  - SDK 目录无 `ndk/`，`cargo ndk` 未安装，Rust 仅 `aarch64-apple-darwin`；`rustc --target aarch64-linux-android` 报 `E0463: can't find crate for std`。
  - `gradle -p apps/android :app:assembleDebug`（JDK 27、Gradle 9.9.4）在线拉取依赖时长时间无输出（6 条到镜像 CDN 的连接滞留），4.5 分钟后终止（exit 143）；`--offline` exit 1：缺 `kotlin-gradle-plugin-2.0.21-gradle85.jar` 等插件依赖。
  - 仓库与 Maven 目录中仅有 `sdk/android/maven/.../0.8.4/` 的 AAR（含 `libaether_mobile_ffi.so`），与当前源码 `0.9.0`/`versionCode 90` 不一致；未伪造成可安装 APK。
- 结论：**模拟器自身完全可用**（启动、adb、截图、logcat）；APK 构建路径可行但需**本人授权安装工具链**：Android NDK + `cargo-ndk` + `aarch64-linux-android` Rust 目标，以及与 AGP 8.7.2 匹配的 Gradle 8.x + JDK 17（或升级 AGP 兼容新 Gradle/JDK）与可用依赖源；本轮尚未授权/执行安装。

### 2.4 Linux / colima 容器（d）

- 环境：`colima status` aarch64 Ubuntu 24.04.4；`docker info` → `aarch64`；已有 `rust:1.100.1-slim-bookworm` 镜像。
- 限制：colima 仅挂载 `~/Developer/AgentOS/linux`，`docker run -v <worktree>:/src` 在容器内为空目录；未重启 colima（会中断其他项目正在运行的 postgres/redis 容器）。改用 `tar | docker cp` 复制源码（23 MB，排除 `target/`、`node_modules/`、`artifacts/`）+ `docker cp ~/.cargo/registry/{cache,index}`（约 209 MB）到容器，再离线构建：

```bash
docker run -d --name ad-linux-smoke rust:1.100.1-slim-bookworm sh -c 'sleep 3600'
tar --exclude=./target --exclude=./node_modules --exclude=./artifacts \
    --exclude=./apps/android/.gradle --exclude=./apps/android/local.properties -cf - . \
  | docker cp - ad-linux-smoke:/src
docker cp "$HOME/.cargo/registry/cache" ad-linux-smoke:/usr/local/cargo/registry/
docker cp "$HOME/.cargo/registry/index" ad-linux-smoke:/usr/local/cargo/registry/
docker exec -w /src ad-linux-smoke cargo build --release --offline -p aether-host -p aether-viewer
# 结果记录在 artifacts/local-smoke/linux-build.log（实测见下方“Linux 实测结论”）
```

**Linux 实测结论**（容器内，aarch64）：
- 首次构建失败 exit 101：`alsa-sys` 需要 `pkg-config`/ALSA 头（`The pkg-config command could not be found`）。在**临时容器内**安装小体积构建依赖 `pkg-config libasound2-dev libudev-dev python3` 后重试成功（未改动本机系统）。
- `cargo build --release --offline -p aether-host -p aether-viewer`：exit 0，1m 42s，产出 `/src/target/release/aether-host`、`aether-viewer`（Linux aarch64）。
- 合成帧 loopback 冒烟：host `--loopback --demo-frames 5 --once` + viewer `--expect-frames 5`，viewer exit 0，5/5 帧收到，`StillRefinementFrame` 与 `E2E Route A2 verification completed successfully` 均出现，`path_mode=DirectP2p`（仅合成帧，无真实桌面采集）。
- 隧道 CLI 冒烟：`bash scripts/local/loopback-tunnel-smoke.sh` 在容器内 exit 0，**5/5 pass**（exec 退出码 7 传播、push/pull 中文+空格文件 `cmp` 一致、forward -L 回显、shell PTY 输出），证据 `artifacts/local-smoke/linux-tunnel-smoke.json`。
- 结论：Linux 容器可作为无画面被控端/控制端协议与 CLI 冒烟环境；**Linux 桌面实时画面采集不可用**，DESK-01 画面类验收不适用于本容器方案。

**Linux 被控端限制（代码事实）**：Linux Host 无实时桌面画面采集实现（`E2E_MATRIX.md` 标 experimental；X11 输入依赖 `xdotool`，原生 Wayland 输入不可用）。容器内只能验证无画面能力：`exec`/`shell`/`forward`/`push`/`pull` 隧道、`--demo-frames` 合成帧冒烟、`--loopback` 协议链路；真实桌面画面验收在 Linux 上**不可声称通过**。

### 2.5 本机自建中继与 RelayFallback 探测（e）

- `deploy/relay/` 面向公网干净 Linux 服务器（DNS + ACME 80/443 + UDP 7842 + `iroh-relay v1.6.0`）；本机无公网域名/证书，不做一条命令公网部署（归 NET-04 的跨设备/外部服务器项）。
- 等价最小中继：从本地 cargo 缓存复制 `iroh-relay-1.6.0` 源码到可复用临时构建缓存，离线编译 `--features server --bin iroh-relay`，`iroh-relay --dev --config-path` 在**动态分配的空闲本机端口**提供纯 HTTP relay（与 `deploy/relay` 同版本配置语义，仅去 TLS；避免固定 3340 端口冲突）：

```bash
bash scripts/local/local-relay-probe.sh --out artifacts/local-smoke/local-relay-probe.json
# 脚本自动选空闲端口（如 http://127.0.0.1:<free-port>/），校验 /ping=200、/relay=400；
# exit 0：pass=true；Host 日志：home is now relay http://127.0.0.1:<free-port>/；
# authorized peer connected path_mode=RelayFallback delivery_mode=RelayCancellableStream；
# 随后 authenticated direct UDP hole punched → DirectP2p；probe 解码 99 帧、reconnect 6ms
# 也可用 --relay-bin PATH 复用已有二进制，或 AETHER_LOCAL_RELAY_URL 指向已运行中继
```

- 证据：`artifacts/local-smoke/local-relay-probe.json`、`artifacts/local-smoke/local-relay-host.log`。
- 边界：`--dev` 为明文 HTTP，只能证明本机 `RelayFallback` 探测、中继转发与直连自动升级；不等同于生产 TLS/令牌/域名部署。

### 2.6 弱网/丢包/断网恢复（f）

脚本：`scripts/local/weak-net-loopback.sh`（不常驻、不修改 `/etc/pf.conf`、不 flush 现有 pf 规则）。

```bash
# 用户态 UDP 代理：5% 丢包 + 30ms 单向延迟
bash scripts/local/weak-net-loopback.sh userspace-smoke --frames 10 --loss 0.05 --delay-ms 30 \
  --out artifacts/local-smoke/weaknet-loss5.json
# exit 0：status=pass frames_received=10/10 still=1 elapsed_ms=355

# 用户态 UDP 代理：起始断网 2s 后恢复
bash scripts/local/weak-net-loopback.sh userspace-smoke --frames 10 --loss 0.0 --delay-ms 0 --outage-ms 2000 \
  --out artifacts/local-smoke/weaknet-outage2s.json
# exit 0：status=pass frames_received=10/10 still=1 elapsed_ms=3327
```

- `dnctl` 路径（需 `sudo`，属本机系统配置变更，须本人授权后执行；脚本只操作专用 pipe 4242）：
  - 实测 `sudo dnctl pipe 4242 config bw 50Mbit delay 30ms plr 0.05` exit 0（`dnctl list` 显示 `50.000 Mbit/s 30 ms 50 sl.plr 0.050000`），`sudo dnctl pipe 4242 delete` exit 0。
  - **不自动启用**：macOS pf 需要主规则集引用 `dummynet-anchor` 才生效；脚本 `print-pf-anchor` 仅打印需本人手动加入 `/etc/pf.conf` 的两行与 **按端口限定的 anchor 规则**（`proto udp to 127.0.0.1 port <RELAY_PORT|HOST_PORT>`），并明确警告 `on lo0 all` 会作用于本机全部 loopback 流量（含本地数据库/开发服务），不应无条件使用；不覆盖现有 `ai-egress` 等规则。
- 切网：真实 Wi-Fi↔蜂窝切换、iOS/Android 网络切换本机不可自动化（需要构建移动 App + 真机/模拟器网络控制）；可用替代：本机中继场景 `probe --test-reconnect`（`reconnect_ms=6`）、弱网 UDP 代理断网恢复、`crates/aether-core`/`crates/aether-transport` 路由状态机单测（`MAINLINE_NET03_NET05_ROUTE_RECOVERY.md`）。

## 3. Windows 与 PICO 评估（g / h）

### 3.1 Windows（UTM + Win11 arm64，可行但需本人授权安装）

- 现状：本机未安装 UTM/Parallels/VMware/VirtualBox，无 `qemu-system-aarch64` CLI，`limactl` 无实例；本人已许可本机使用模拟器/虚拟机。
- 方案：安装 **UTM**（Apple Silicon 免费开源虚拟机）并创建 **Windows 11 arm64** 虚拟机，用 Windows 内置 **Prism** 模拟运行 x86_64 的 `aether-host.exe` / `aether-viewer.exe`；如需源码构建，再在 VM 内装 Rust/VS Build Tools/WebView2（或使用已发布的 Windows 制品并记录版本）。
- 成本（需本人授权）：
  1. 下载约 **5–7 GB** Windows 11 arm64 ISO/评估镜像；
  2. VM 磁盘约 **40–64 GB**（本机剩余磁盘 1.6 TB，可容纳）；
  3. 首次安装/配置与 Tauri 构建耗时较长，需本人在本机界面完成 Windows 首次配置与登录。
- 能力边界：
  1. **Prism 是 x86_64 指令模拟**，延迟/帧率/CPU 占用显著失真：只用于**功能级冒烟**（启动、配对/ACL、连接握手、首帧、输入事件、文件/终端隧道），**不用于 DESK-01/04 延迟与 NET-03/05/性能门槛判定**；
  2. VM 显示为虚拟显示器：可覆盖 Windows 侧画面/输入功能与副屏功能验证，但不能代表真实 Windows GPU/多显示器热切与 WOL/固件电源行为；
  3. 可覆盖范围：**DESK-05**（Windows 主屏 + macOS 副屏功能级）、**DESK-01**（Windows 侧功能冒烟，macOS 仍用本机实测）、**UX-01/02/05**（Windows 桌面 UI 功能走查的补充；主走查仍可在本机 macOS 桌面构建上完成）、DESK-02/03/04 的 Windows 侧功能冒烟；
  4. 不覆盖：POWER-01..04 的真实睡眠/关机/WOL、PICO、真实 Windows 真机输入/性能门槛。
- 结论：**UTM + Win11 arm64 是本机可执行的 Windows 路径，可行但需本人授权安装与大体积下载**；在当前未授权/未安装状态下该项记为「待授权」，不再表述为「留给真实 Windows 机」。

### 3.2 PICO（h）

- `~/Library/Android/sdk/emulator/emulator -list-avds` 仅 `Pixel_10_API_37`，无 PICO AVD；`adb devices` 无 PICO 设备；`node scripts/e2e/collect-pico.mjs --json` exit 1，`e2e_status=unavailable`，blockers：`no_pico_device`、`spatial_workbench_host_missing`、`aether_client_sdk_aar_not_built`、`pico_slot_surface_runner_not_configured`。
- 仓库内 `sdk/android/maven/com/aetherdesk/aether-client-sdk/0.8.4/` 为 0.8.4 制品，当前源码为 0.9.0 且本机无法构建 AAR（缺 Android NDK/Rust 目标）。
- 结论：**PICO 本机不可行**（无模拟器/宿主/runner/真机），如实记为不可复现。

## 4. M1 19 项验收逐项本机映射

图例：**本机可复现**＝本机单机可独立完成并留下可复核输出；**部分可复现**＝核心/CLI/协议层可在本机复现，真实 UI/多平台/物理副作用不可；**需本人授权/操作**＝弹 TCC、锁屏、系统电源、管理员网络配置等；**不可本机复现**＝缺平台/设备/构建条件。每项的「替代证据」都是已有真实现场/离线证据，不计作原验收通过。

| 编号 | 验收要求摘要 | 本机可复现方法（脚本/命令） | 授权/人工依赖 | 本机判定 | 替代证据 / 不可复现原因 |
| --- | --- | --- | --- | --- | --- |
| DESK-01 | 画面与实际输入、反向操作、旋转缩放落点、无卡键 | macOS 双实例：`run-loopback-smoke.mjs`（演示帧）；`local-relay-probe.sh`（真实屏幕采集 + VideoToolbox 解码 99 帧、0 错 + `--test-reconnect`）；输入注入需辅助功能权限未执行；经授权安装 UTM+Win11 arm64 后可补 Windows 侧功能冒烟（Prism 不测延迟）；移动端待工具链授权后构建模拟器验证 | 屏幕录制 + 辅助功能 TCC（本机终端已授权则无弹窗；否则**需本人授权**）；真实键鼠注入需本人授权/专用会话；Windows VM/移动工具链需本人授权安装 | **部分可复现**（macOS→macOS 画面/解码/重连已实测；Windows VM 授权后可补功能冒烟；输入、iOS/Android/PICO 待授权/不可） | 画面替代=`local-relay-probe.json`（真实 3840x2160 采集解码）；输入未验证：`input_probe.hardware_injection_verified=false`；Prism VM 不代表性能 |
| DESK-02 | 标准 SSH 与 AD 终端、多终端隔离、失败原因明确 | `scripts/local/loopback-tunnel-smoke.sh` 实测 `exec` 退出码 7 传播、`shell` PTY 输出；可扩展并发两个 `exec` | 无 | **部分可复现**：AD 内置隧道 `exec/shell` 可复现；**标准 SSH 不可**（仓库未实现 SSH server，仅 `ssh-proxy` stdio 桥） | 内置终端证据=`tunnel-smoke.json` + `crates/aether-core` `desk02_04_*` 测试；标准 SSH 属能力缺口非环境问题 |
| DESK-03 | 双向文件含中文/空格/同名、断网恢复、只读拒绝、摘要一致 | `scripts/local/loopback-tunnel-smoke.sh` 实测 `push`/`pull`（中文+空格文件名 `cmp` 一致）；可加 `--no-overwrite`/只读目录/弱网代理复验；中断恢复由核心层单测覆盖 | 无 | **部分可复现**（正常/Unicode 往返已实测；冲突/只读/断网恢复可脚本化或已有单测） | 证据=`tunnel-smoke.json`、`MAINLINE_DESK02_04_TERMINAL_FILES_MUX.md` 集成测试；跨端真实网络中断需两设备 |
| DESK-04 | 两路画面+控制并行不串控、另向 NAS 传文件 | 可在本机起 2 个 `aether-host` + 2 个 viewer loopback、并发 `exec`/文件传输；核心层并发隔离已有集成测试；GUI 多路画面不可复现 | 无（协议层） | **部分可复现**（协议/CLI 层）；真实双路 GUI 与独立 NAS 不可 | `MAINLINE_DESK02_04_*` DESK-04 测试；GUI 多路需构建桌面应用 + 本人操作 |
| DESK-05 | Windows 主屏 + Mac 副屏、PICO 空间窗口、焦点跨屏键鼠 | 经本人授权安装 UTM + Windows 11 arm64 后，可在本机 VM 起 Windows 主屏 + macOS 副屏做功能级复现（焦点跨屏键鼠、副屏全屏/退出）；PICO 空间窗口无 PICO 模拟器/宿主，不可本机复现 | **需本人授权安装 VM**（5–7 GB ISO、40–64 GB 磁盘）并本人操作；PICO 需真机 | **部分可复现**（Windows VM 授权后可覆盖主屏+副屏功能；PICO 不可；Prism 不代表延迟/真实 GPU） | 未授权前仅有设计/静态审计与副屏源码审查；授权后以 VM 内分屏+焦点切换录屏为证；PICO 需真机/Spatial Workbench |
| UX-01 | 新用户/已有用户入口发现、首屏无需填参数、录屏步数 | **本机可复现**：`pnpm install --offline`、`pnpm --filter @aetherdesk/web-desktop build`、`cargo check --offline --manifest-path apps/desktop-tauri/Cargo.toml` 均已实测 exit 0；构建/启动桌面端并连接本机 loopback host，由本人走查新用户/已有用户入口与录屏；`node scripts/e2e/audit-pc-ux.mjs --json` 可做静态辅助 | **需本人走查/录屏**（真实用户可用性测试；TCC 弹窗需本人授权） | **本机可复现（需本人走查）** | 构建实测：`pnpm-install.log`、`web-desktop-build.log`、`desktop-tauri-check.log`（exit 0）；`pc-ux-audit.json` 静态 14/14；走查录屏由本人补齐 |
| UX-02 | 连接≤3 步、SSH/文件/任务直达、退出返回原条目 | **本机可复现**：同上桌面端构建 exit 0；启动桌面端 + 本机 loopback host/viewer，或 `probe`（`connect_ms` 本次 3030ms，含中继冷启动，仅作连接基线），由本人走查连接步数/返回原条目/设备仍配对并录屏 | **需本人走查/录屏** | **本机可复现（需本人走查）** | 桌面端 web + Tauri `cargo check` 构建 exit 0；`pc-ux-audit.json` 静态路径审计 + `local-relay-probe.json` 连接基线；步数与返回行为由本人走查记录 |
| UX-03 | 旧配置升级后高级设置保留、名称可辨可改 | **本机可复现**：桌面端构建已实测 exit 0（web-desktop build + desktop-tauri `cargo check`）；CLI 层 `aether-viewer config show/set ...`、`peer add/remove/list`（隔离 `AETHER_CONFIG_DIR`）可脚本化对比旧配置；桌面端旧配置升级与高级菜单由本人走查 | **需本人走查/录屏**（桌面端升级 UI） | **本机可复现（需本人走查）** | PR #90 离线单测、`MAINLINE_*` 文档 + 本机桌面构建证据（exit 0）；升级前后 UI 差异由本人记录 |
| UX-04 | 区分离线/在线/已连接/控制中、直连/中继/重连与最后更新 | **本机可复现**：协议状态信号已实测（`local-relay-host.log` 的 `RelayFallback→DirectP2p`、`probe --test-reconnect`、弱网断网恢复）；桌面端构建 exit 0，可启动桌面端连本机 loopback host 由本人观察 UI 状态区（离线/在线/连接中/直连/中继/重连/最后更新） | **需本人走查/录屏**（UI 状态观察） | **本机可复现（需本人走查）** | 协议状态=`local-relay-probe.json`、`weaknet-*.json`；UI 状态呈现由本人走查 + 桌面端构建（exit 0） |
| UX-05 | 两台同名设备辨认、关闭画面/停控/断开/解授权区分、取消危险操作、无障碍 | **本机可复现**：桌面端构建已实测 exit 0；本机起两个同名 host 实例（隔离配置/密钥）验证标识独立与 ACL；由本人在桌面端走查同名设备辨认、关闭画面/停控/断开/解授权文案区分、取消危险操作与键盘焦点/文字放大/读屏等无障碍 | **需本人走查/录屏**（真实辅助技术/无障碍检查） | **本机可复现（需本人走查）** | 桌面端构建 exit 0 + 双 host 同名隔离/ACL 可脚本复现；静态审计（`aria-label` 等）；UI 走查由本人完成 |
| NET-01 | 配对同意/拒绝/撤销/重连、重启保留、撤销后旧凭据失效 | 本机 loopback 可复现：`--allow-peer` 白名单允许（实测 exec 成功）与未授权 peer 拒绝（实测 exit 1）；key 持久化与撤销可脚本（重启 host 重读配置） | 无（仅本机）；移动端扫码/配对 UI 需图形端 | **部分可复现**（macOS 双实例 ACL/拒绝/持久化）；其他平台方向不可 | 实测拒绝日志 + `crates/aether-core` 配对/ACL 测试；移动端需可构建 App |
| NET-02 | 禁画面时终端/文件/Agent 独立工作、视频流量为零 | `scripts/local/loopback-tunnel-smoke.sh`（host 未开画面）实测 `exec/shell/forward/push/pull` 正常，host 日志「已接入无画面隧道客户端」；**Agent 任务未实测**（需先把 Harness 入网，属 HUB-01/02 前置）；**视频传输量为零未计量**（仅日志无视频帧，未做抓包/字节计数器；有/无画面切换后的独立通道也需补测） | 无（CLI/协议）；Agent 任务需本机 Harness 入网与授权 | **部分可复现**（仅终端/文件 CLI 隧道已实测；Agent 任务与视频零流量计量/开关画面后通道独立未验证） | `tunnel-smoke.json` + host 日志「无画面隧道客户端」；缺口：Agent 任务与抓包/计数器零视频流量证据需补充；不能把终端/文件冒烟外推为 NET-02 全部通过 |
| NET-03 | 直连优先、只允许中继时走中继、直连恢复回切 | `scripts/local/local-relay-probe.sh` 实测：本地中继 `RelayFallback` 建连 → 自动升级 `DirectP2p`；"只允许中继"需阻断直连（pf/防火墙，**需本人授权**）或用无直连地址场景 | 阻断直连规则需本人授权；可信生产 TLS 中继不在本机 | **部分可复现**（中继路径与回切已实测；纯中继持续场景需网络阻断授权） | `local-relay-host.log`（RelayFallback→DirectP2p）+ 路由状态机测试；生产 TLS 中继需公网服务器 |
| NET-04 | 一条命令在干净 Linux 服务器部署中继、健康检查、两端实际经中继传输 | 本机不可完整复现（无公网域名/证书/干净远程 Linux）；可跑离线契约测试与本地 `iroh-relay --dev` 等价健康探针（`/ping`=200、`/relay`=400） | 需公网 Linux 服务器与 DNS/证书（跨设备/外部） | **不可本机复现（完整项）**；本地等价最小中继已冒烟 | `python -m pytest scripts/tests/test_net04_relay_deploy_contracts.py`（离线契约）+ 本机 dev relay 实测；完整 NET-04 需外部服务器 |
| NET-05 | 切 Wi-Fi/蜂窝、断开中继、自动重连、恢复后先查询不重复执行 | 本机可复现：`weak-net-loopback.sh`（5% 丢包+30ms→10/10；断网 2s→10/10 恢复）；`probe --test-reconnect`（reconnect_ms=6，122 帧恢复）；真实切网不可本机自动化 | 真实切网/移动网络需真机；管理员网络整形需授权 | **部分可复现**（丢包/延迟/断网恢复/重连已实测）；真实切网不可 | `weaknet-loss5.json`、`weaknet-outage2s.json`、`local-relay-probe.json`、route recovery 单测；切网需真机 |
| POWER-01 | 控制端锁屏/退后台/挂起恢复：远端继续、恢复先查询、旧帧不显示、不重复提交 | 本机不可自动化（锁屏/挂起会打断本机用户，需本人操作；无可用移动 App 模拟器构建）；可用 `weaknet` 断网恢复 + `probe --test-reconnect` 近似验证「恢复不重复」协议面 | **需本人授权/操作**（锁屏/退后台）；真实手机需真机 | **不可本机自动化** | 替代：断网恢复实测 + `MAINLINE_POWER_STATE_MACHINE.md` 状态机/单测；真机锁屏按 `MAINLINE_POWER_CHECKLIST.md` 由本人执行 |
| POWER-02 | 远端系统锁屏与正常认证、错误保持锁定、不保存密码、普通锁屏与磁盘认证分开 | 本机不可自动化（不能触发用户 Mac 锁屏/FileVault 重启）；锁屏认证状态机与密码不落盘契约可用单测 | **需本人授权/操作**（专用测试机/VM 锁屏与 FileVault） | **不可本机自动化** | `LockScreenAuthMachine` 单测（`STORES_PASSWORD=false`）+ checklist；真机/VM 由本人执行 |
| POWER-03 | 远程锁定/重启/关机：权限校验、影响说明、取消/拒绝无动作、幂等、结果不乐观 | 本机不可自动化（高风险管理操作会锁屏/重启/关机当前 Mac，禁止）；CLI `aether-viewer power` 存在，可在专用 VM 由本人执行；协议/幂等账本可由单测覆盖 | **需本人授权**（专用可恢复测试机/VM） | **不可本机自动化** | 状态机/幂等/审计单测 + `MAINLINE_POWER_CHECKLIST.md` §3；物理动作需本人 |
| POWER-04 | 睡眠/休眠/关机与 WOL/常在线节点/云管理唤醒、超时不谎报 | 本机不可完整复现（无 WOL 环境/第二设备/PICO；不能对用户 Mac 执行睡眠/关机；经授权安装 UTM+Win11 后可在 VM 内测睡眠/唤醒，但无法验证真实网卡 WOL/关机后上电与固件行为） | **需本人授权**（专用测试机/VM、网卡 WOL、固件/供电条件） | **不可本机闭环**（VM 睡眠/唤醒仅部分替代） | 唤醒规划/超时 `NeedsVerification` 状态机单测 + checklist §4；真实 WOL/关机启动需硬件条件 |

### 4.1 需要本人授权/人工操作的项

1. **TCC 系统弹窗**：macOS Host 屏幕录制（Screen CaptureKit）与辅助功能（CGEvent/输入注入）。本机终端当前已授予，故本轮冒烟无弹窗；若在新终端/新二进制签名下运行出现弹窗，立即停止并记录「需要本人授权」。
2. **真实键鼠注入**：`aether-viewer probe --expect-cursor`/指针探测或 GUI 输入会向本人桌面发事件，需本人在专用会话授权后执行。
3. **系统级网络整形**：`dnctl` pipe 可非交互配置，但让规则生效需本人在 `/etc/pf.conf` 添加 `dummynet-anchor` 并重载（修改系统网络配置）；本方案默认只使用免 sudo 的 `weak-net-loopback.sh userspace-smoke`。
4. **电源/锁屏项（POWER-01..04）**：锁屏、退后台、睡眠、重启、关机与唤醒会中断本机或需要专用可恢复测试机/VM，全部需本人按 `MAINLINE_POWER_CHECKLIST.md` 在专用环境操作。
5. **真实用户 UI 走查（UX-01..05）**：桌面端 web 构建（`pnpm --filter @aetherdesk/web-desktop build`）与 Tauri `cargo check` 已在本机实测 exit 0；启动桌面端进行真实走查/录屏需本人操作。iOS/Android 模拟器构建需先经本人授权安装 `rustup` + iOS 目标、Android NDK + `cargo-ndk` + `aarch64-linux-android` 目标 + JDK 17/Gradle 8（或升级 AGP）与可用依赖源。
6. **Windows 本机虚拟机（UTM + Win11 arm64）**：可行但需本人授权安装：下载约 5–7 GB ISO、分配约 40–64 GB 磁盘，并完成 Windows 首次配置；Prism 运行 x86_64 仅作功能冒烟（不计延迟/性能门槛），可覆盖 DESK-05（Windows 主屏+Mac 副屏功能级）、DESK-01 Windows 侧与 UX/桌面功能走查。
7. **外部设备/服务器项**：PICO 真机（无模拟器/宿主/runner）、公网 Linux 中继服务器（NET-04 完整部署需域名/ACME/TLS）、真实 Wi-Fi↔蜂窝切网与真机移动网络——不在本机单机范围，需外部条件或真机。

### 4.2 本机 19 项可复现比例估计（修正版）

| 分类 | 项数 | 项目 |
| --- | ---: | --- |
| 本机可复现（需本人走查/录屏；桌面端构建已实测通过） | 5 | UX-01、UX-02、UX-03、UX-04、UX-05 |
| 部分可复现（核心/CLI 已实测；其余需授权安装 VM/移动工具链、阻断直连授权或补充计量） | 9 | DESK-01、DESK-02、DESK-03、DESK-04、DESK-05、NET-01、NET-02、NET-03、NET-05 |
| 不可本机闭环（需外部服务器/真机/物理电源操作） | 5 | NET-04、POWER-01、POWER-02、POWER-03、POWER-04 |

- **当前已跑通本机可复核冒烟**：10/19（约 **53%**：9 项部分可复现 + 桌面端构建/静态审计；UX 5 项的真实走查/录屏需本人操作，尚未计入已跑通）。
- **按本机可复现（含需本人走查 + 经授权安装 UTM/Win11 与移动工具链）口径**：14/19（约 **74%**，5 项 UX 走查 + 9 项部分）；剩余 5 项仍不可本机闭环。
- **按完整通过该验收条目的全部通过条件口径**：当前 **0/19**；即使补齐桌面走查、UTM+Win11、iOS/Android 工具链，NET-04（公网 Linux 服务器）、POWER-01..04（真实锁屏/电源/WOL/物理操作）与 PICO 仍无法由本机单机完整闭环，Windows VM 的 Prism 结果也不能计入延迟/性能门槛。
- 上一版修正：UX-01/02/05 判为「不可本机复现」不成立（桌面端本机可构建，需本人走查）；NET-02 不再计为唯一完整可复现项（隧道 CLI 冒烟不等于 Agent 任务与视频零流量证据，已降为部分可复现）。

## 5. 本机可复现命令与退出码汇总

| 命令 | 退出码 | 结果摘要 |
| --- | ---: | --- |
| `cargo build --release -p aether-host -p aether-viewer` | 0 | 59.71s，产出 macOS 原生二进制（摘要见 §2.1） |
| `node scripts/e2e/run-loopback-smoke.mjs --host target/release/aether-host --viewer target/release/aether-viewer --frames 5 --out artifacts/local-smoke/loopback-smoke.json` | 0 | pass，5/5 帧，StillRefinement true |
| `bash scripts/local/loopback-tunnel-smoke.sh --out artifacts/local-smoke/tunnel-smoke.json` | 0 | 5/5：exec/push/pull/forward/shell |
| 未授权 peer `exec`（`--key-file other.key`） | 1 | `connection lost`，ACL 拒绝 |
| `bash scripts/local/local-relay-probe.sh --out artifacts/local-smoke/local-relay-probe.json` | 0 | 本地中继 `RelayFallback`→`DirectP2p`；99 帧解码 0 错；reconnect 6ms |
| `bash scripts/local/weak-net-loopback.sh userspace-smoke --frames 10 --loss 0.05 --delay-ms 30` | 0 | pass，10/10 帧，elapsed 355ms |
| `bash scripts/local/weak-net-loopback.sh userspace-smoke --frames 10 --loss 0 --outage-ms 2000` | 0 | pass，断网 2s 后恢复 10/10 帧，elapsed 3327ms |
| `sudo dnctl pipe 4242 config bw 50Mbit delay 30ms plr 0.05` / `delete` | 0 / 0 | 语法与清理实测；未加载 pf 规则 |
| `bash scripts/ios-build-xcframework.sh` | 127 | `rustup: command not found`（缺 iOS Rust 目标） |
| `cd apps/ios && xcodegen generate` | 0 | 生成 Xcode 工程 |
| `xcodebuild ... -destination 'platform=iOS Simulator,name=iPhone 18 Pro' build` | 65 | 缺 `Frameworks/AetherMobileFFI.xcframework` |
| `xcrun simctl boot "iPhone 18 Pro"` + `bootstatus -b` + `io booted screenshot` | 0 | 模拟器启动、截图成功（71 KB） |
| Android 模拟器 headless 启动 + `adb devices/screencap/logcat` | 0 | Boot 12.1s；Android 17 arm64；截图 1.39 MB；日志正常 |
| `gradle -p apps/android :app:assembleDebug --offline` | 1 | 缺 kotlin-gradle-plugin 等依赖；在线构建挂起后终止（143） |
| `node scripts/e2e/collect-pico.mjs --json` | 1 | `unavailable`，无 PICO 设备/宿主/runner |
| `node scripts/e2e/collect-mobile.mjs --json` | 1 | `blocked`，APK/AAR 未构建、仅单模拟器 |
| `node scripts/e2e/audit-pc-ux.mjs --json` | 0 | 静态 14/14；`runtime_executed=false` |
| `node --test scripts/e2e/e2e.test.mjs` | 0 | 确定性测试全部通过（见 `artifacts/local-smoke/e2e-test.log`） |
| `pnpm install --offline` | 0 | 复用本地 store，608/694 包离线安装完成 |
| `pnpm --filter @aetherdesk/web-desktop build` | 0 | 323ms 产出 `apps/web-desktop/dist` |
| `cargo check --offline --manifest-path apps/desktop-tauri/Cargo.toml` | 0 | 需先构建 `web-desktop/dist`（首次因缺 dist exit 101，构建 dist 后 exit 0） |
| `python scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations`（本次修订提交前） |
| Linux 容器：`cargo build --release --offline -p aether-host -p aether-viewer` | 0 | 1m 42s，aarch64 Linux 二进制（首次缺 pkg-config/ALSA 失败，容器内补齐小依赖后通过） |
| Linux 容器：demo-frames loopback（5 帧） | 0 | 5/5 帧 + StillRefinement |
| Linux 容器：`bash scripts/local/loopback-tunnel-smoke.sh` | 0 | 5/5 pass（exec/push/pull/forward/shell） |

## 6. 已知缺口与下一步（不改变本方案结论）

1. **iOS/Android 构建链缺口（需本人授权安装）**：本机当前无 rustup/iOS 目标、无 NDK/cargo-ndk、缺 `aarch64-linux-android` Rust 目标，JDK27+Gradle9.9 与 AGP 8.7.2 不匹配、依赖镜像拉取超时；授权安装 `rustup` + iOS 目标、Android NDK/cargo-ndk/JDK17/Gradle8 并确保依赖源可用后，可跑通 iOS 模拟器 VideoToolbox 首帧与 Android 模拟器安装/启动/截图。
2. **桌面图形端**：web-desktop 生产构建与 `cargo check --offline --manifest-path apps/desktop-tauri/Cargo.toml` 已实测 exit 0（注意 `apps/desktop-tauri` 的 `frontendDist` 指向 `../web-desktop/dist`，必须先 build web-desktop 再 cargo check）；UX-01..05 的真实界面走查/录屏与 TCC 弹窗观察需本人操作补齐。
3. **Windows 虚拟机**：UTM + Windows 11 arm64 可行但需本人授权安装（约 5–7 GB ISO、40–64 GB 磁盘）；Prism x86_64 仅功能冒烟，不测延迟/性能；可覆盖 DESK-05/01 Windows 侧与 UX 桌面功能走查。
4. **NET-02 证据缺口**：隧道 CLI 已实测无画面终端/文件，但 Agent 任务需先入网 Harness，且「视频传输量为零」「开关画面后其他通道不受影响」需补抓包/字节计数器与切换测试，当前只算部分可复现。
5. **输入注入**：`probe` 当前只验证协议级指针/光标信号，`hardware_injection_verified=false`；真实 HID/CGEvent 注入需辅助功能授权与专用会话，可用 `MAINLINE_POWER_CHECKLIST` 同款「本人执行 + 记录」方式验收。
6. **shell 非 TTY 缺陷**：管道 stdin 驱动 `aether-viewer shell` 会占满 CPU 且不转发输入，自动化工具有必要在后续修复或统一用 PTY 驱动（本仓库脚本已用 PTY）。
7. **colima 挂载限制**：本机 colima 只挂载固定目录，容器冒烟需 `docker cp` 复制源码与 cargo 缓存；未重启 colima，避免中断其他项目正在运行的容器。
8. **NET-04 / 中继 TLS**：本机仅验证 `iroh-relay 1.6.0 --dev`（动态端口、明文 HTTP）等价最小中继；生产域名/ACME/令牌与干净 Linux 服务器部署仍按 `deploy/relay/README.md` 在外部服务器验收。

## 7. 复现脚本与清理

| 文件 | 用途 |
| --- | --- |
| `scripts/local/loopback-tunnel-smoke.sh` | macOS 本机 loopback：exec/shell/forward/push/pull 五项自动冒烟（临时目录、隔离配置、自动清理） |
| `scripts/local/local-relay-probe.sh` | 本地 `iroh-relay`（动态空闲端口 + 可复用构建缓存，或 `--relay-bin`）dev 中继 + host/viewer `probe --test-reconnect`，验证 `RelayFallback`、直连升级与重连 |
| `scripts/local/weak-net-loopback.sh` | 用户态 UDP 代理弱网（丢包/延迟/断网恢复）自动冒烟；`dnctl-apply/revert/print-pf-anchor` 供本人授权后使用，不写破坏性 pf 规则、不常驻 |

- 脚本全部使用 `mktemp` 临时目录并在 `trap` 中清理子进程/临时文件；`weak-net-loopback.sh` 的 UDP 代理为子进程，退出即关；`local-relay-probe.sh` 仅在 `$TMPDIR` 留下可复用的 iroh-relay 构建缓存（无进程常驻）。
- `artifacts/` 已被 `.gitignore` 忽略，所有实测产物仅保留在本机，**不出现在 PR diff**；他人复现请运行 `scripts/local/` 脚本重新生成。
- 本轮冒烟后已停止本机模拟器、临时中继与容器；未修改系统 TCC、pf 主规则、任何业务代码或 M0 负责文档（README/SPEC/AD-MAINLINE/AGENTS/E2E_MATRIX）。
