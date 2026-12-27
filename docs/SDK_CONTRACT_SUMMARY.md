# AetherDesk 可复用 SDK 与契约摘要（0.9.0）

> 版本：当前源码基线 `0.9.0`（桌面端工作台授权与 Tauri 统一构建）；初版整理源自 `1b5734e`（`0.8.4`）。
> 受众：Spatial Workbench（SPATIAL-01）接入方、AAP（AAP-01）Agent 编排接入方、跨端 UI/运行时维护者。
> 证据口径：以当前源码 `package.json`、`packages/contracts/src/`、`apps/android/aether-client-sdk/`、`sdk/apple/`、`sdk/python/`、`sdk/js/`、`sdk/c/include/aether_client.h` 为准。本文是只读摘要，不替代真源类型定义。
> 历史说明：`docs/CROSS_PLATFORM_SDK.md` 与 `docs/pico-spatial-sdk-contract.md` 已在 HITL-T2 中同步至 `0.8.5`（修复了早期 `0.5.1` 陈旧漂移）；旧已发布 Maven 制品 `sdk/android/maven/.../0.8.4/` 保持冻结不覆盖，切勿将其误当 `0.9.0` HITL T+2 AAR。

## 1. 版本与制品矩阵

| 范围 | 当前版本/坐标 | 平台与构建基线 | 入口/产物 |
| --- | --- | --- | --- |
| 仓库根 | `aetherdesk-monorepo` `0.9.0`；Node `>=20`、pnpm `>=10` | 设计 Token、契约、验证脚本 | `package.json` |
| Android / Pico AAR | `com.aetherdesk:aether-client-sdk:0.9.0` | `minSdk 26`、`compileSdk 35`、Java/Kotlin `11`、`arm64-v8a`、16KB 页对齐的 `libaether_mobile_ffi.so` | `apps/android/aether-client-sdk/` |
| Apple Swift | `swift-tools-version: 5.10` | 当前 `Package.swift` 仅声明 iOS 16（`.iOS(.v16)`）与 macOS 13（`.macOS(.v13)`）；README 提及未来 visionOS 但当前 manifest 无此平台 | `sdk/apple/AetherClientSDK/`：`AetherMobileFFI.xcframework`、`AetherClientSDK`、可选 `AetherClientSDKSwiftUI` |
| Python | `aether-client-sdk` `0.9.0`，Python `>=3.10` | Windows/Linux/macOS，UniFFI `0.33`，带平台 `.dll/.so/.dylib` 包数据 | `sdk/python/aether-client/` |
| C ABI | 头文件 `sdk/c/include/aether_client.h` | C/C++ 消费者；随原生脚本发布 | `libaether_mobile_ffi` / `libaether_c_abi` 生成的 C99 入口 |
| JS / Node Agent Hub | `@5102a/aetherdesk-sdk` `0.9.0`，Node `>=18.18.0`，零运行时依赖 | TypeScript/Node SDK + CLI + MCP stdio | `sdk/js/aether-agent-sdk/`，`aether-hub`、`aether-mcp-hub` |

### 1.1 Android AAR 依赖与兼容边界

- JNA：`net.java.dev.jna:jna:5.17.0@aar`；协程：`org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0`；`androidx.annotation:annotation:1.8.2` 为 implementation 依赖。
- **零 `androidx.compose.*` 传递依赖**，可嵌入 Compose、Android Views 或 Pico OS 6 Spatial SDK 应用。
- 构建脚本为 SDK 的 `arm64-v8a` 原生库设置 16KB `max-page-size` 与 `common-page-size`；这是编译与构建契约，不替代真机制品对齐扫描。
- 仅发布 `release` variant（带 `sourcesJar`）；旧 `mavenLocal()` 流程需确认本机确实存在 `0.9.0`，不能把旧 `0.8.4` 或 `0.5.1` 制品误接入。

### 1.2 Apple / Python / C 的边界

- Apple XCFramework 当前按 README 打包 iOS arm64 device/sim 与 macOS arm64；`--universal` 才额外包含 Intel macOS。未提供当前构建的 visionOS slice。
- Apple `AetherStreamSlot` 自带 `displayLayer: AVSampleBufferDisplayLayer`（由 `VideoToolboxStreamRenderer` 驱动），不是 Android 的 `attachSurface/detachSurface` 模型；可选 SwiftUI 目标提供 `AetherVideoLayerView`。
- Python 通过 UniFFI 生成 Kotlin/Swift/Desktop 绑定；Windows/Linux/macOS 本机原生库须与 `0.9.0` 源码匹配重编。
- C ABI 是移动/桌面 FFI 的 C99 子集；目前公开的头文件没有所有高阶 Kotlin/Swift/Python 门面方法（尤其隐私、质量热调、多窗管理和流式事件封装）；C 接入方应按头文件逐函数集成，不假设面面俱到。

## 2. 跨平台 Client SDK 公共模型与路由 API

### 2.1 连接目标 `AetherConnectTarget`

Kotlin/Swift/Python 均提供以下核心字段（语言大小写不同）：

| 字段 | 默认/约束 | 语义 |
| --- | --- | --- |
| `hostId` / `host_id` | 非空 | 目标 Host 的 EndpointId 或标识；SDK 统一 `trim()` 后使用 |
| `directAddr` / `direct_addr` | 默认 `""` | 局域网/直连地址候选 |
| `relayUrl` / `relay_url` | 默认 `""` | 主中继 URL 列表（优先级顺序） |
| `relayToken` / `relay_token` | 默认 `""` | 与主中继按位置配对的 token 列表，或单个裸 token |
| `backupRelayUrls` / `backup_relay_urls` | 默认空 | 备用中继 URL，按优先级顺序 |
| `backupRelayTokens` / `backup_relay_tokens` | 默认空 | 备用 token 位置列表；每个元素只能含一个字段 |
| `qualityPreset` / `quality_preset` | 客户端模型默认 `"smooth"` | 质量档位；配置文件侧枚举为 `Smooth / CodingSharp / BandwidthSaver`，调用方应使用契约定义的精确值并核对各端规范化 |
| `targetFps` / `target_fps` | 默认 60；客户端约束 `1..240` | 共享页契约 `PerHostViewerOverrides.target_fps` 为 `15..240`；UI 以契约范围为默认约束 |
| `viewOnly` / `view_only` | 默认 `false` | 只读门禁；为真时 SDK 不发送输入/隐私/电源等变更 |
| `initialDisplayId` / `initial_display_id` | 可选 | 首屏目标显示器；连接后回放 `selectDisplay` |
| `privacyScreenOverride` / `privacy_screen_override` | 可选布尔 | 控制端对该会话的隐私屏覆盖；`null` 表示不覆盖 |

客户端模型会校验 `hostId` 非空与目标帧率范围；业务层应复用同一约束，不把非法值传入 FFI。

### 2.2 多窗客户端 Facade

**Android Kotlin `com.aetherdesk.sdk.AetherMultiWindowClient`**

- 构造：`AetherMultiWindowClient(dataDir: File, deviceName: String)` 或 `(context: Context, deviceName)`；持有单一 `AetherMobileCore` 与独立 slot 表。
- 版本/身份：`setDeviceName(name)`、`protocolVersion(): UShort`、`sdkVersion(): String`、`localEndpointId`、`shortLocalId`。
- 配对/探活：`parseInviteUri(uri): MobilePairInvite?`、`suspend probeHost(hostId, directAddr, relayUrl, relayToken): MobileProbeResult`。
- 多窗生命周期：`slotIds: StateFlow<List<String>>`、`getOrCreateSlot(slotId)`、`findSlot(slotId)`、`connectSlot(slotId, target, surface?)`、`rerouteSlotSurface(fromSlotId, targetSurface): Boolean`、`disconnectSlot`、`closeSlot`、`closeAll`、`close(): AutoCloseable`。
- `close()` 幂等保护并由内部先 `closeAll()` 再关闭 Core；每个 slot 只能 `release()` 一次。

**Apple Swift `AetherMultiWindowClient`**

- 构造：`init(dataDirectory: URL, deviceName: String) throws`；属性 `core`、`localEndpointId`、`shortLocalId`、`activeSlotIds`。
- 方法：`setDeviceName`、`protocolVersion`、`sdkVersion`、`parseInviteUri`、`probeHost`、`getOrCreateSlot`、`findSlot`、`connectSlot`、`disconnectSlot`、`closeSlot`、`closeAll`。
- XR/多窗目前复用相同 slot 语义，但 Apple 当前未提供 visionOS 平台目标和 Surface 重绑 API；以现有 `displayLayer` 附着的 UI 生命周期为准，不照搬 Android `Surface` 调用。

**Python `AetherMultiWindowClient`**

- 构造：`AetherMultiWindowClient(data_dir, device_name="AetherDesk Python SDK")`。
- 方法：`sdk_version()`、`protocol_version()`、`parse_invite_uri(uri)`、`probe_host(...)`、`connect_tunnel(...)`、`get_or_create_slot(slot_id)`、`close_slot`、`close_all`，上下文管理器退出时清理。
- Python 侧重桌面/无头集成，不提供原生 Surface 附着；画面通过帧 handler 消费，适合 Agent/桌面嵌入而非 Android/XR 窗口。

### 2.3 单窗流 `AetherStreamSlot`

**共同状态与身份**

- `slotId`、`state` / `stateSnapshot`（Android `StateFlow<AetherStreamState>`，Swift `AsyncStream`/`stateSnapshot`，Python `state` 属性 + handler）。
- 关键状态字段：`connectionState`（`IDLE / CONNECTING / CONNECTED / DISCONNECTED / ERROR`）、`hostId`、`hostName`、`hostOs`、`codec`、`displayWidth`、`displayHeight`、`activeDisplayId`、`displays`、`telemetry`、`qualityPreset`、`targetFps`、`viewOnly`、`privacyActive`、`hostNotice`、`lastError`、`cursorNormX/Y`、`connectedAtMs`；Android 额外有 `hasAttachedSurface`。
- 派生：`isConnected`、`aspectRatio`。

**Android 方法与门禁**

- Surface/解码：`attachSurface(surface: Surface)`、`detachSurface()`；`HardwareVideoDecoder` 走 `MediaCodec -> Surface`。
- 流控与显示：`connect(target)`、`disconnect()`、`release()`、`selectDisplay(displayId: UInt)`、`updateQuality(qualityPreset: String, targetFps: Int)`、`setViewOnly(Boolean)`、`setPrivacyScreen(Boolean)`、`requestKeyframe()`、`sendPowerAction(action: String)`。
- 坐标：`mapViewportPoint(x, y, viewportW, viewportH): Point`（调用 FFI `mapTouchToRemotePoint` 并钳制到 `0..1`）。
- 指针/键鼠：`sendPointerMove(normX, normY, dx=0, dy=0)`、`sendMouseButton(normX, normY, button, pressed)`、`sendMouseClick(normX, normY, button)`、`sendMouseScroll(...)`、`sendHidKey(hidUsage, pressed)`、`sendAndroidKeyCode(keyCode, pressed): Boolean`（映射不到返回 `false`）、`sendVirtualShortcut(name)`、`sendSystemShortcut(name)`。
- 文本/剪贴板：`sendText(text): Boolean`（ASCII 映射为 HID；含非 ASCII 时改发剪贴板并返回 `false`）、`sendClipboardText(text)`；`clipboardEvents: SharedFlow<String>` 接收远端剪贴板。
- 输入门禁：上述发送型方法仅在已连接且 `!viewOnly` 时执行；`disconnect`、`release` 必须按代次（`gen`）丢弃过期回调，不能在旧会话回调里写回新状态。

**Apple 方法差异**

- 使用 `displayLayer: AVSampleBufferDisplayLayer` 与 `VideoToolboxStreamRenderer`，没有 `attachSurface/detachSurface`。
- 对应方法：`connect(target)`、`disconnect()`、`release()`、`mapViewportPoint(...) -> (x, y)`、`sendPointerMove`、`sendMouseButton`、`sendMouseClick`、`sendMouseScroll`、`sendHidKey`、`sendMacKeyCode(_:pressed:)`、`sendText`、`sendVirtualShortcut`、`sendSystemShortcut`、`sendClipboardText`、`selectDisplay`、`updateQuality`、`setViewOnly`、`setPrivacyScreen`、`requestKeyframe`、`sendPowerAction`。
- 状态订阅为 `stateStream() -> AsyncStream<AetherStreamState>`、`clipboardStream()`；`stateSnapshot` 读取最新快照。

**Python 方法差异**

- 状态/回调：`set_frame_handler`、`set_state_handler`、`set_clipboard_handler`；`connect(target)`、`disconnect()`。
- 坐标与输入：`map_viewport_point(x, y, viewport_w, viewport_h)`、`send_pointer_move`、`send_mouse_click`、`send_hid_key`、`send_text`、`request_keyframe`、`update_quality`、`set_view_only`、`set_privacy_screen` 等。
- `AetherTunnelClient`：`info()`、`run_exec(command, cwd=None)`、`fs_list(path="")`、`disconnect()`；用于 PTY/执行与文件列表，不等同完整远程文件上传 API。
- 桌面端接收帧后由宿主解码/渲染；Python SDK 不提供 Android `Surface` 或 Apple `displayLayer` 直达。

### 2.4 状态与遥测契约

`ViewerLiveTelemetry`（Zod `ViewerLiveTelemetrySchema` / FFI `MobileTelemetry`）字段：

- `path_mode`: `DirectP2p | RelayFallback`
- `delivery_mode`: `P2pDatagramFec | RelayCancellableStream`
- 非负数值：`rtt_ms`、`fps`、`bitrate_kbps`、`decode_ms`
- `packet_loss_pct`: `0..100`
- 非负整数：`fec_recoveries`、`still_frames`

UI 遥测浮层使用 8 组行展示：`PATH / DELIVERY / CODEC / RTT / FPS / BITRATE / DECODE / LOSS / FEC`；其中 `CODEC` 来自 `ViewerSessionInfo` 的 `codec · bit_depth · chroma` 组合，`LOSS / FEC` 合并展示。码率 ≥1000 kbps 用 `x.xx Mbps`，否则显示整数 kbps；数字统一 `tabular-telemetry`。无遥测时显示“等待会话遥测”，浮层必须鼠标穿透。

`ViewerSessionInfo` 还包括 `host_name`、`host_id`、`still_rgb_enabled`、`display_width`、`display_height`、`displays: DisplayDescriptor[]`；`DisplayDescriptor` 为 `id / name / width / height / is_primary`。

`HostStatus` 为判别联合：

- `stopped`
- `starting`
- `listening`：`relay_online`、`direct_addrs`
- `connected`：`peer_id`、`client_name`、`client_os`、`path_mode`、`delivery_mode`
- `error`：`message`

## 3. 持久化配置、配对与权限契约

`DeskAppConfigSchema` 当前 `schema_version = 2`，关键字段：

- 中继/连接：`device_name`、`relay_url`、`backup_relay_urls`、`allow_relay_fallback`（默认 true）、`allow_relay_media`（默认 false）、`allowed_peers`、`saved_hosts`。
- 媒体/控制：`quality_preset`（默认 `CodingSharp`）、`modifier_map`（`Native / OfficeProductivity`）、`invert_scroll`、`target_fps`（`15..240`，默认 60）、`display_scale_mode`（`fit / actual / stretch`）、`enable_clipboard_sync`、`enable_audio`。
- Host/虚拟显示/安全：`auto_start_host`、`enable_virtual_display`、`match_viewer_resolution`、`virtual_width/height`、`tunnel_capabilities`、`privacy_screensaver`、`allow_power_control`（默认 **false**）、`lock_on_disconnect`、`idle_timeout_mins`。
- 外观/HUD/网络：`theme_mode`（`system / dark / light`）、`show_live_stats_overlay`、`show_host_floating_orb`、`remote_hud_style`（`topbar / floating`）、`socks5_bind_port`、`agent_hub`。

### 3.1 角色分层与覆写

- `Viewer`：控制端与连接他人时的行为；对单台被控端可写 `SavedHost.viewer_overrides`。
- `Host`：被控端默认与服务配置，只影响本机被连接体验。
- `App`：应用外观、常规和窗口/启动行为。
- `Diagnostics`：遥测、审计与导出，不承担权限修改。
- `PerHostViewerOverrides` 可空字段：`quality_preset`、`target_fps`、`display_scale_mode`、`enable_audio`、`enable_clipboard_sync`、`privacy_screen`、`view_only`；空/缺省=沿用 Host 默认，绝不回写远端 Host 原配置。
- `SavedHost`：`id / label / direct_addr / mac_address / last_connected_at / last_os / viewer_overrides / agent_discovery_enabled`。

### 3.2 权限与安全配置

被控端本人确认后，`PeerPermissions::paired()` 在设备层允许九项连接服务。电源与审计为独立管理权限。下表列出新配对的初始值。

| 权限 | 默认 | 说明 |
| --- | --- | --- |
| `desktop_view` | true | 桌面画面查看 |
| `input_control` | true | 指针/键盘输入 |
| `clipboard` | true | 剪贴板同步 |
| `audio` | true | 音频传输 |
| `file_transfer` | true | 文件传输 |
| `port_forward` | true | 端口转发 |
| `remote_terminal` | true | 远程终端 |
| `privacy_screen` | true | 防窥屏控制 |
| `power_control` | **false** | 远程电源/锁屏/重启/关机 |
| `agent_hub` | true | 已开放的 Agent Hub 服务，任务审批独立 |
| `audit_read` | **false** | 安全审计查询 |

仅保留旧授权的 `expires_at_unix` 读取和到期校验。有效旧记录经本机确认可改为长期配对，永久管理权限保留，限时管理权限不续期。旧协议 `AssistPair (0x16)` 一律拒绝，SDK 的 `assist_code` 保留为空，分享链接忽略旧 `code`。待确认请求的十分钟时限、运行时只读及 HITL 一次性审批均独立。

`TunnelCapabilities` 默认：`allow_port_forward=true`、`allow_lan_forward_targets=false`、`allow_remote_terminal=true`、`allow_file_transfer=true`。`PeerEntry` 还支持 `id / label / permissions / expires_at_unix / bound_nic_mac / granted_at_unix`。

`PrivacyScreensaverSettings`：`auto_enable_on_connect`、`block_local_input`、`mode`（`black/color/text/image`，默认 text）、`title`、`subtitle`、`bg_rgb`、`fg_rgb`、`image_path`、`image_fit`（`Cover/Contain/Stretch/Center`，默认 `Cover`）。

### 3.3 配对邀请 `PairInvite`

- `endpoint_id` 必须是 64 个十六进制字符（Ed25519 公钥）。
- 其余可空/默认字符串：`label`、`direct_addr`、`relay_url`、`mac_address`。
- URI 解析在各端使用同一规则（`aether://connect?...` / `aether://pair` 深链）；无效 EndpointId 必须本地拒绝，不写 `SavedHost`、不触发连接。

## 4. 中继凭据与多中继规则（高风险兼容契约）

适用于支持位置多中继的原生运行时：

1. URL 与 token 列表都按优先级顺序处理；分隔符为 `,`、`;`、`\n`、`\r`，`\r\n`（CRLF）只算**一个**分隔符。
2. 配对发生在空位过滤之前：前导/尾随空位必须保留为对应槽“无凭据”。
3. 只有**单个不含分隔符的裸主 token** 可共享给所有主 URL；主 URL 存在且 `backupRelayTokens` 未提供时，裸主 token 也适用于备用 URL。
4. 一旦显式提供备用 token 列表，每个备用槽独立；空位或缺失项表示无凭据，不再继承共享 token。
5. `backupRelayUrls` 与 `backupRelayTokens` 的每个列表元素只能包含一个字段，不能塞入多个逗号/分号/换行槽。
6. 配对后再对 URL 去重并保留首次出现地址与其凭据；比较时 scheme/host ASCII 大小写不敏感，path/query 大小写敏感。
7. 迁移/接入要求：升级 Rust FFI 以支持位置多中继后，必须重编 Android `.so`、Apple XCFramework、Python/桌面动态库；复用旧单中继二进制会造成凭据错配或连接失败。

## 5. Agent Hub / A2A / MCP / HITL 契约

### 5.1 Agent Hub 配置与本地 Agent

- `AgentHubConfig`：`enabled`（默认 true）、`expose_to_peers`（true）、`auto_wake_agents`（true）、`local_http_port`（默认 `17860`）、`max_hops`（`1..32`，默认 `6`）、`task_timeout_secs`（最小 10，默认 `600`）、`agents: LocalAgentConfig[]`。
- `LocalAgentAdapter`：`codex-cli / claude-cli / agy-cli / a2a-http / custom-cli`。
- `LocalAgentConfig` 主要字段：`id / name / description / adapter / enabled / expose_to_peers / executable / endpoint_url / auth_token / default_cwd / model / extra_args / skills / auto_approve`。`auth_token` 属敏感凭据，不进入普通 UI、日志或遥测。

### 5.2 A2A 与任务状态

- Node/TS SDK `AetherAgentHubClient` 方法：`health`、`getStatus`、`listAgents`、`discoverPeers`、`listTasks`、`registerAgent`、`unregisterAgent`、`fetchAgentCard`、`stageBytes`、`stageFile`、`sendTask`、`streamTask`、`getTask`、`cancelTask`。
- A2A v0.3 JSON-RPC 2.0 方法：`message/send`、`message/stream`（SSE）、`tasks/get`、`tasks/cancel`；target 形如 `<peer>:<agent_id>` 或 `<agent_id>`（本地）。
- SDK 索引/状态契约：`AgentCard`、`RemotePeerCatalog`、`HubTaskSummary`、`AgentHubSnapshot`；任务六状态：`submitted / working / input-required / completed / failed / canceled`。
- UI 状态映射（`A2A_TASK_STATE_META`）：`submitted→neutral`、`working→accent`、`input-required→warn`、`completed→success`、`failed→danger`、`canceled→neutral`。
- 流式事件：`streamTask` 只把非终态 `status-update` 标记为 `isLiveDelta`；CLI 避免把最终文本重复打印。
- artifact：`stageBytes`/`stageFile` 返回 `artifact_id / uri (aether://artifact/...)/ name / mime_type / size_bytes / blake3_hex`；本地文件先分块/登记到 BLAKE3 artifact store 再引用。
- 本地 descriptor：`agent-hub.json`，`AETHER_HUB_DESCRIPTOR` 可覆盖路径；Windows `%APPDATA%/AetherDesk`、macOS `~/Library/Application Support/AetherDesk`、Linux `$XDG_CONFIG_HOME/aether-desk` 或 `~/.config/aether-desk`。
- CLI：`aether-hub status|list|discover|send|tasks|cancel|mcp-hub`；MCP：`aether-mcp-hub`，协议版本 `2024-11-05`，工具 `hub_list_agents / hub_send_task / hub_get_task / hub_cancel_task / hub_stage_file`。
- Android SDK 另有 `AetherAgentHubClient`：`discoverRemoteAgents`、`callRemoteAgentRpc`、`streamRemoteAgentRpc`、`startLocalAgentHost`，复用 E2EE QUIC 隧道（`ALPN_AETHER_TUNNEL_V1`）和远端 Agent Catalog。

### 5.3 Human-in-the-Loop（HITL）

`ToolApprovalRequest`：

- `risk`：`low / medium / high / critical`；UI 风险映射为 `neutral / accent / warn / danger`。
- `status`：`pending / approved / denied / expired`，默认 `pending`。
- `action_kind`：`shell_exec / file_write / remote_power / privacy_override / agent_dispatch / port_forward`。
- 其他字段：`request_id`、`task_id`、`agent_id`、`source_device_name`、`target_device_name`、`title`、`summary`、`command_preview?`、`requested_at_unix`。
- 执行原则：批准针对单个 `request_id`，不得复用为永久授权；过期、拒绝、来源/目标变化或高风险升级必须重新确认；意外超时先 `getTask` 对账，不自动重复发送有副作用的动作。

## 6. C ABI 速查（`sdk/c/include/aether_client.h`）

公开函数：

- 版本/工具：`aether_string_free`、`aether_protocol_version`、`aether_sdk_version`、`aether_map_viewport_point`、`aether_parse_pair_uri_json`。
- Core：`aether_core_create`、`aether_core_destroy`、`aether_core_local_endpoint_id`、`aether_core_probe_host_json`。
- Viewer：`aether_viewer_connect`、`aether_viewer_send_pointer_move`、`aether_viewer_send_mouse_button`、`aether_viewer_send_mouse_wheel`、`aether_viewer_send_key`、`aether_viewer_select_display`、`aether_viewer_request_keyframe`、`aether_viewer_disconnect`。
- Tunnel：`aether_tunnel_connect`、`aether_tunnel_run_exec`、`aether_tunnel_fs_list_json`、`aether_tunnel_disconnect`。

生命周期与内存所有权：

1. 回调可能在工作线程先于 `connect` 返回触发；`user_data` 与回调代码在 `disconnect` 完成后才可释放，并需由调用方自行同步。
2. 回调中的字符串/帧字节只在回调期间借用，回调返回后不得保留指针。
3. 返回的每个非空 `char *`（含错误字符串）用 `aether_string_free` 恰好释放一次；可选 `err_out` 每次调用会被覆盖，复用前先释放旧值。
4. 每个 owned handle 在所有使用它的调用结束后只能 destroy/disconnect 一次。
5. 中继 `relay_url` / `relay_token` 的多槽与共享规则见第 4 节；C 调用方必须原样保留前导/尾随分隔符。

## 7. 面向 Spatial Workbench（SPATIAL-01）的接入清单

1. 本仓当前发布 `com.aetherdesk:aether-client-sdk:0.9.0`；但下游 `spatial-workbench` H1 当前仍冻结 pin `com.aetherdesk:aether-client-sdk:0.8.4`（见 `docs/CONTRACT_GATES.md` §3 与 `contracts/downstream-consumers.json`）。升级下游 pin 由 Spatial 单独变更，本仓不得代改；`0.8.4` 静态 Maven 目录保持冻结。
2. 应用级单例 `AetherMultiWindowClient` + 每空间窗口一 `AetherStreamSlot`（用 WindowContainer ID 作 `slotId`）；不要每窗重复创建 Core。
3. 生命周期：
   - 创建窗口：`getOrCreateSlot` → `attachSurface` → `connect(target)`（或 `connectSlot`）。
   - 切 Surface/窗口移动：`rerouteSlotSurface`；返回 `false` 时保留旧画面并报错。
   - 关闭窗口：`disconnectSlot` 或 `closeSlot`；应用退出：`close()` 一次。
4. 状态源：订阅 `slot.state`；只有 `CONNECTED` 展示交互层，`CONNECTING` 给可取消等待，`ERROR` 展示 `lastError` 并提供重试/返回，`privacyActive` 与 `viewOnly` 在 HUD 持久显示。
5. 输入：先 `mapViewportPoint` 映射；只在已连接且 `!viewOnly` 调用鼠标/键盘/剪贴板/电源；按压/释放成对。
6. 多中继：使用 `AetherConnectTarget` 的主/备字段并验证位置 token 规则；升级传输层后重编 `.so` 并复验 16KB 对齐。
7. 验收边界：静态接入与 API 可编译不代表真机通过；应为双窗口独立流、Surface 热切失败回退、只读门禁、隐私屏、重连、干净释放建立设备实测与制品 SHA-256。

## 8. 面向 AAP（AAP-01）的接入清单

1. 本地编排器优先读取 `agent-hub.json`（或 `AETHER_HUB_DESCRIPTOR`），用 `AetherAgentHubClient.fromLocalGateway()` 发起；不要将 descriptor 的 `auth_token` 暴露到 UI 或任务日志。
2. 只读发现：`health`、`getStatus`、`listAgents`、`discoverPeers`、`listTasks`；远端 agent 不可达时保留错误信息，不伪造在线或能力。
3. 发送任务：固定使用 `message/send` 或 `message/stream`，持久化 `task_id/context_id` 与目标；SSE 只渲染 `isLiveDelta`，重复/终态事件去重。
4. 对账与取消：超时、断网或进程重启后先 `getTask`；确需终止用 `cancelTask`；不得因超时自动重发产生双执行。
5. 附件：仅对用户指定/批准路径调用 `stageFile` 或 `files`；返回的 `aether://artifact/...` 与 BLAKE3 校验值作为追踪信息。
6. HITL：收到 `input-required`、`ToolApprovalRequest` 或 `risk=high/critical` 时暂停自动执行；展示源/目标、动作类型、命令预览与风险；只有明确批准当前 `request_id` 后才继续。`remote_power`、`file_write`、`shell_exec`、`port_forward`、`privacy_override`、`agent_dispatch` 默认不可静默通过。
7. MCP 集成：使用 `aether-mcp-hub`（协议 `2024-11-05`）及五个工具；工具调用结果同样遵守审批与对账，不把模型建议当用户许可。
8. 验收边界：本轮未启动真实 Agent CLI/远端 Host；需要在隔离环境验证本地/远端任务、流式、取消、断线恢复、高危审批拒绝与两端文件 artifact。

## 9. 已确认的缺口、风险与旧文档漂移

| 风险 | 事实 | 建议 |
| --- | --- | --- |
| 旧 SDK 文档版本漂移（历史） | 早期 `CROSS_PLATFORM_SDK.md`、`pico-spatial-sdk-contract.md` 曾写 `0.5.1`，已在 HITL-T2 中同步到 `0.8.5` | 历史基线 `docs/USER_PATHS.md` 与 `design/INTERACTION_DESIGN_SYSTEM.md` 受 `external-references.json` SHA-256 冻结（2026-12-20 re-pin 至合并提交 `4b75991`），仍记录当时 `0.8.4` 审计事实 |
| 旧 Kotlin API 描述可能不完整 | 旧契约文档未覆盖当前多窗 Surface 热切、多中继位置凭据、代理 Hub 方法等 | 按 `AetherMultiWindowClient.kt`/`AetherStreamSlot.kt`/`AetherAgentHubClient.kt` 校核 |
| visionOS 未在当前 Package.swift 落地 | manifest 仅 `.iOS(.v16)` / `.macOS(.v13)`；README 仅说未来可复用 UIKit 适配 | 在 Pico/visionOS 支持完成前不将 visionOS 列为已支持制品 |
| Android qualityPreset 默认大小写差异 | Kotlin/Python `AetherConnectTarget` 默认 `"smooth"`，Zod `QualityPresetSchema` 是 `"Smooth"/"CodingSharp"/"BandwidthSaver"` | 集成方传精确契约值或在桥接层统一规范化；补跨端契约测试 |
| C ABI 功能子集小于高级 facade | 头文件未覆盖隐私、质量热调、多窗 slot 管理、流式 Hub 等 | C 接入层只按头文件声明能力；缺项由高阶绑定或扩展 ABI 处理 |
| 16KB 对齐未在本任务实机扫描 | 构建脚本设置 `max-page-size/common-page-size=16384`；本轮只做文档静态校验 | 发布前对 AAR 内 `.so` 做 `llvm-readelf` 对齐检查和目标设备验证 |
| 真实链路未验证 | 本任务未运行 Android/iOS/macOS 构建、签名、Pico Surface、远端 Agent CLI 或网络断开 | 列为集成验收遗留项，不宣称生产实测完成 |

## 10. 离线核对入口

- `node packages/tokens/scripts/verify-tokens.mjs`：既有设计 Token/OpenDesign 镜像同步校验。
- `node scripts/verify-ux-docs.mjs`：核对本文、交互设计系统与用户路径文档覆盖当前版本、布局 token、导航入口、状态枚举和关键边界；`design/DESIGN.md` 回退为 `16:10`（可执行 token 为 `16 / 9.5`）或与 OpenDesign 镜像漂移时直接 `FAIL`，历史 SDK 文档 `0.5.1` 漂移仍输出 `WARN`。
- `python scripts/verify_sdk_compat.py --check`（`pnpm verify:sdk-compat`）：对比 `contracts/sdk-compat-baseline.json`（0.8.4 快照）与当前 `contracts/sdk-contract-snapshot.json`，拒绝删除/重排/改义，允许增量新增。
- `python scripts/verify_downstream_contracts.py --check`（`pnpm verify:downstream`）：只读核对 Spatial Workbench 冻结的协议常量与 Android SDK 0.8.4 静态制品摘要。
- `python scripts/verify.py --static-only`：在仓库根运行，要求新文件已暂存，以 `git ls-files` 检查静态边界；本轮不把它等同于完整 Rust 编译、前端 lint/typecheck/test/build 或真机验证。
