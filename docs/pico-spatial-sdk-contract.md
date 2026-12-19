# AetherDesk ↔ Spatial Workbench（Pico Space Pro）跨仓对接契约

本契约定义 `aether-desk` 与 `spatial-workbench` 在 **Pico Space Pro（PICO OS 6）空间串流与远程控制** 中的模块边界、依赖制品与公开 API。

---

## 1. 两仓职责划分

| 层次 | 所属仓库与路径 | 职责范围 |
| --- | --- | --- |
| **底层协议与纯逻辑 Android SDK** | `aether-desk` / `apps/android/aether-client-sdk/` | Rust P2P/Relay 传输（`libaether_mobile_ffi.so`，`arm64-v8a`，16 KB 页对齐）、UniFFI Kotlin 绑定、`MediaCodec -> Surface` 硬件解码、多窗口流槽位状态机（`StateFlow`）、Android `KeyEvent` → USB HID Usage Page 0x07 映射 |
| **PICO Spatial 空间串流复用组件** | `spatial-workbench` / `packages/aether-spatial-panel/` | 消费 `aether-client-sdk`，在 PICO `Planar` `WindowContainer` 挂载视频 `Surface`、将眼手射线/捏合映射为归一化鼠标输入、将空间/蓝牙键盘映射为 HID、提供多窗口槽位注册与「选择投送到哪个窗口」路由 |
| **AI 工作台集成** | `spatial-workbench` / `apps/agent-workbench/` | 复用 `packages/aether-spatial-panel`，让工作台的辅助 `Planar` 窗口可直接承接并操控 PC / Mac / 手机的 AD 串流画面 |
| **独立 Pico 远程控制应用** | `spatial-workbench` / `apps/aether-spatial/` | 复用 `packages/aether-spatial-panel`，提供独立的设备列表、扫码/配对与多窗口副屏工作区 |

---

## 2. SDK 制品与兼容性基线

- **当前版本基线**：`0.8.4`（与根 `package.json`、`Cargo.toml` `[workspace.package]`、`apps/android/aether-client-sdk/build.gradle.kts` 及 `sdk-v0.8.4` / `v0.8.4` 发布标签一致；基线提交 `1b5734e`，标签指向 `8393dbb`）。
- **MavenLocal 坐标**：`com.aetherdesk:aether-client-sdk:0.8.4`
- **发布流程**：
  - 本地开发联调：通过 `.\scripts\android-build-sdk.ps1` 构建 Release AAR 并默认执行 `:aether-client-sdk:publishToMavenLocal`（当前未发布至 Maven Central / 公开私有仓库，详见 [CONTRACT_GATES.md](CONTRACT_GATES.md) 分发限制说明）。
  - 官方 SDK 发布：推送 `sdk-v<MAJOR.MINOR.PATCH>`（如 `sdk-v0.8.4`）触发 `.github/workflows/sdk-release.yml`，校验 `Cargo.toml`、`apps/android/aether-client-sdk/build.gradle.kts`、`sdk/python/aether-client/pyproject.toml`、`sdk/linux/aether-client.pc.in` 与 `sdk/js/aether-agent-sdk/package.json` 版本一致后，产出 `AetherClientSDK-<tag>-android-arm64.aar`、SHA-256 校验清单与构建溯源（attestation）。
- **构建与发布命令**（在 `aether-desk` 仓库根目录执行）：
  ```powershell
  # 若仅修改 Kotlin 封装层（复用已有 arm64-v8a .so）
  .\scripts\android-build-sdk.ps1 -SkipRust

  # 若修改了 Rust crates/aether-mobile-ffi，需要重编 .so 并刷新 UniFFI 绑定
  .\scripts\android-build-sdk.ps1
  ```
- **独立 Release AAR 路径**：`apps/android/aether-client-sdk/build/outputs/aar/aether-client-sdk-release.aar`
- **兼容性约束与版本策略**：
  - **零 `androidx.compose.*` 传递依赖**：可与 PICO Spatial SDK 的 `exclude("androidx.compose.ui", ...)` 和平共处（由 `scripts/verify_sdk_contracts.py` 强制校验）。
  - **JVM 字节码目标**：`Java 11` / `jvmTarget = "11"`，同时兼容 `spatial-workbench`（Java 11 / Kotlin 2.1）与 `aether-desk:app`（Java 17 / Kotlin 2.0）。
  - **ABI 与页对齐**：`arm64-v8a`，SDK AAR 包含 16 KB 页对齐的 `libaether_mobile_ffi.so`，JNA 由 Gradle 依赖 `net.java.dev.jna:jna:5.17.0@aar` 提供。
  - **Android SDK 基线**：`minSdk = 26`，`compileSdk = 35`。
  - **语义化版本兼容建议**（完整提案见 [CONTRACT_GATES.md](CONTRACT_GATES.md)，待下游 `spatial-workbench` 正式确认签署）：
    - `PATCH`（如 `0.8.4` → `0.8.5`）：保持 Kotlin API 与 Rust/UniFFI 二进制兼容，仅修复缺陷或内部实现。
    - `MINOR`（如 `0.8.x` → `0.9.0`）：向后兼容增量能力（新增可选字段、新方法或新错误码），不破坏既有调用方。
    - `MAJOR` 或 wire/ABI 破坏性变更：需提前通知下游并提供 N-1 兼容保留窗口（`aether-protocol` 当前支持 `ALPN_AETHER_V2` 与 `ALPN_AETHER_V1` 双栈协商）。

### 在 `spatial-workbench` 中引入

在 `settings.gradle.kts` 的 `dependencyResolutionManagement.repositories` 中确保包含 `mavenLocal()`，随后在 `packages/aether-spatial-panel/build.gradle.kts`（或对应 App）添加：

```kotlin
dependencies {
    implementation("com.aetherdesk:aether-client-sdk:0.8.4")
}
```

---

## 3. 核心 Kotlin API 速查（`com.aetherdesk.sdk`）

### 3.1 多窗口入口：`AetherMultiWindowClient`

```kotlin
val client = AetherMultiWindowClient(context = appContext, deviceName = "Pico Space Pro")
val invite = client.parseInviteUri("aether://connect?...") // 可选：解析配对/共享链接

// 每个 PICO WindowContainer 绑定一个命名槽位（如 "workbench_aux_stream_1"）
val slot = client.connectSlot(
    slotId = "workbench_aux_stream_1",
    target = AetherConnectTarget(
        hostId = targetEndpointId,
        directAddr = "",
        relayUrl = primaryRelayUrl,
        relayToken = primaryRelayToken,
        backupRelayUrls = listOf(backupRelayUrl), // 可选：需要支持多中继的 Rust FFI
        backupRelayTokens = listOf(),             // 可选：空列表仅可共享已绑定的裸主令牌，显式列表按位传入
        qualityPreset = "coding_sharp",           // "coding_sharp" | "smooth" | "bandwidth_saver"
        targetFps = 60,
    ),
    surface = windowSurface, // 也可稍后调用 slot.attachSurface(surface)
)
```

- **动态切换投送目标窗口（不断连、秒出关键帧）**：
  ```kotlin
  // 将已有实时流无缝改投到另一个 PICO 窗口的 Surface
  client.rerouteSlotSurface(fromSlotId = "workbench_aux_stream_1", targetSurface = windowBSurface)
  ```
- **释放**：单窗口关闭调用 `client.closeSlot(slotId)`；`client.closeAll()` 只清空窗口。应用退出调用 `client.close()` 同时释放核心。

多中继必须使用同版本、支持按位置解析令牌的 Rust FFI。升级时先完整重编原生库，不得复用旧版单中继库。主地址串支持逗号、分号或换行分隔。未带分隔符的单个主令牌可在主地址组内共享。多个主令牌按原始地址的位置配对，空地址和重复地址也占位。每个备用列表元素只允许一个值。只有备用令牌列表为空、主地址已绑定且主令牌是单个共享值时，备用地址才可沿用它。仅对受信且使用相同凭据的中继启用共享。显式令牌列表的空位和缺项均表示无令牌。无法无歧义编码的配置会被拒绝。

### 3.2 单窗口流与交互：`AetherStreamSlot`

仅在已连接且关闭只读模式时发送键鼠、剪贴板和电源操作。

- **状态订阅（无 Compose 依赖）**：
  - `slot.state: StateFlow<AetherStreamState>`：包含 `connectionState`、`hostName`、`hostOs`、`displayWidth`、`displayHeight`、`aspectRatio`、`activeDisplayId`、`displays`、`telemetry`、`privacyActive`、`viewOnly`、`lastError`、`hasAttachedSurface`。
  - `slot.clipboardEvents: SharedFlow<String>`：远端剪贴板同步事件。
- **手势 / 射线 → 鼠标**：
  - `val (nx, ny) = slot.mapViewportPoint(x, y, viewportW, viewportH)`（自动按画面宽高比扣除黑边并归一化至 `[0..1]`）
  - `slot.sendPointerMove(nx, ny, dx, dy)`
  - `slot.sendMouseClick(nx, ny, AetherMouseButton.LEFT)` / `AetherMouseButton.RIGHT`
  - `slot.sendMouseButton(nx, ny, button, pressed)`（用于捏合拖拽/框选）
  - `slot.sendMouseScroll(nx, ny, deltaX, deltaY)`
- **键盘输入 → USB HID**：
  - `slot.sendAndroidKeyCode(keyEvent.keyCode, pressed = keyEvent.action == KeyEvent.ACTION_DOWN)`
  - `slot.sendText(text)`（纯 ASCII 走 HID 敲击，含中文/非 ASCII 自动退回远端剪贴板同步）
  - `slot.sendVirtualShortcut("ctrl_c" | "cmd_c" | "alt_tab" | "esc" | "tab" | ...)`
- **多屏与画质控制**：
  - `slot.selectDisplay(displayId)`、`slot.updateQuality(preset, fps)`、`slot.setViewOnly(...)`、`slot.setPrivacyScreen(...)`、`slot.requestKeyframe()`

---

## 4. HITL v2 规划摘要（T+1 待实现 — 当前源码尚未落地）

> **状态声明**：以下内容仅反映 **T+0 已冻结契约**（完整条款见 [HITL_CONTRACT_T0.md](HITL_CONTRACT_T0.md)），**并非当前 `0.8.4` 源码已实现能力**。当前 `crates/aether-mobile-ffi/src/agent_hub_ffi.rs` 中 `auto_approve` 仍为硬编码 `true`、`audit_logger` 仍传入 `None`、`MobileAgentHostCallback` 仅提供 `on_agent_rpc` v1，且仓内尚无 `approval.rs`。

- **T+1 待实现项（规划）**：
  - `MobileAgentHostCallback::on_agent_rpc_v2`（承载审批上下文、风险等级与 `canonical_args_sha256`）— **T+1 待实现**；
  - `agent_hub_ffi.rs` 改为默认 `auto_approve = false` 并接入 `audit_logger`（T2/T3 严格 fail-closed）— **T+1 待实现**；
  - Rust 侧 `approval.rs`（T0–T3 状态机、TTL、`MAX_PENDING_APPROVALS = 8`/设备、同任务 1 条 pending、FIFO、T2/T3 物理确认、`approve_once`）— **T+1 待实现**；
  - `TunnelStreamKind` 暂定保留位（`crates/aether-protocol/src/tunnel.rs` 当前仅实现至 `0x1A`）：`0x1B ApprovalRequest`、`0x1C ApprovalDecision`、`0x1D ApprovalStatus/Event` — **T+1 待实现**。
- **冻结错误码（canonical，首席裁决）**：`-32005 ApprovalRequired`、`-32006 ApprovalDenied`、`-32007 ApprovalExpired`、`-32008 AuditSinkUnavailable`、`-32009 RequestCanceledOrTimedOut`、`-32010 UpstreamOrCallbackError`、`-32011 ApprovalBypassRejected`。
- **上游交付前的 Spatial 策略**：对 `unverified-peer` 仅放行 T0 只读安全子集，其余分级一律 `HARD_DENY`。
- **真机验收限制**：PICO 真机尚未就绪，模拟器结果**不能替代真机验收**。

---

## 5. `aether-desk` 后续演进预留（Phase 2+）

1. **CI / Release 同步更新**：工作流已按模块是否存在选择原生库和绑定目录，后续治理变更仍通过独立 PR 提交。
2. **动态虚拟副屏**：在 `aether-protocol` 与 Win/Mac Host 增加「按 Pico 窗口分辨率动态创建/销毁虚拟副屏」指令。
3. **单连接多视频轨**：当前阶段通过「每空间窗口一个 `AetherStreamSlot`」实现多屏同显；后续可升级为单 QUIC 连接多显示流复用。
4. **SDK 契约门禁**：通过 `scripts/verify_sdk_contracts.py` 与 `contracts/sdk-contract-snapshot.json` 校验版本一致性、Kotlin 公共 API、FFI/C ABI 符号及协议常量。
