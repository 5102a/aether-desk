# AetherDesk 技术规格书（Technical Specification v2.0 — 路线 A2）

- **项目名称**：`AetherDesk`
- **代码仓库**：`https://github.com/5102a/aether-desk`（Public Open Source，`MIT OR Apache-2.0`）
- **核心架构**：**路线 A2** — **Rust + `iroh 1.5` QUIC 双轨传输（P2P: Datagram + SIMD FEC + OWD 控速 / 中继: 关 FEC + MoQ 按帧可取消流）+ 混合画质管线（硬件 10-bit 4:2:0 / 4:4:4 + 静止无损 RGB 脏区补帧）+ `wgpu` 跨平台零拷贝渲染**
- **目标平台**：
  - **一期优先**：Windows 控制端（RTX 4090 Viewer） ↔ macOS Apple Silicon（M2 Pro）被控端（Host）
  - **二/三期扩展**：Windows 被控端、macOS 控制端、Linux 双端
  - **四期移动扩展**：Android（Kotlin + Jetpack Compose + MediaCodec）、iOS / iPadOS（Swift + SwiftUI + VideoToolbox/Metal），经 `UniFFI` 共享 Rust 核心引擎
- **工具链基线**：Rust `>= 1.95`（依赖 MSRV；`rust-toolchain.toml` 固定工具链 1.100.1）。当前 MSRV 1.95 为声明值，CI 固定工具链 1.100.1、不运行 1.95 作业。
- **文档版本**：`v2.0`（2026-12-07，由 v1.0/A1 升级为 A2，修正硬件 4:4:4 矩阵、传输双轨拥塞控制与统一渲染栈；2026-12-19 核对 `crates/aether-protocol` 同步 §4 Wire v1/v2 与 ALPN 常量）

---

## 1. 设计目标与量化性能指标（SLA）

本系统将**连接稳定性、端到端低延迟、写代码文字像素级清晰度**列为最高优先级（P0），所有架构决策均围绕该目标展开。

### 1.1 端到端延迟预算（Glass-to-Glass）

| 管线阶段 | 目标耗时（P2P 直连） | 目标耗时（国内私有中继） | 核心保障手段 |
| --- | --- | --- | --- |
| 屏幕采集（Capture） | ≤ 2 ms | ≤ 2 ms | `ScreenCaptureKit` / `DXGI` GPU 零拷贝 |
| 硬件编码（Encode） | 2 – 4 ms | 2 – 4 ms | `VideoToolbox` / `NVENC` RealTime + 0 B 帧 + Intra-Refresh |
| 打包 / FEC（仅 P2P） | < 1 ms | 0 ms（中继关 FEC） | P2P 走 `reed-solomon-simd`（AVX2/Neon）；中继走 MoQ 可取消单向流 |
| 网络单程传输 | 5 – 15 ms | 15 – 35 ms | `iroh 1.5` QUIC（先中继秒通，后台打洞热切 P2P）+ OWD 延迟梯度控速 |
| FEC 还原 + 组帧 | < 1 ms | < 0.2 ms | 无丢包零拷贝直出；丢包收到任意 `K` 片即刻还原 |
| 硬件解码（Decode） | 1 – 3 ms | 1 – 3 ms | `NVDEC/DXVA` / `VideoToolbox` / `MediaCodec` |
| GPU 呈现（Present） | 1 – 2 ms | 1 – 2 ms | `wgpu` 导入硬解纹理零拷贝上屏（`PresentMode::Immediate` / Mailbox）+ 静止 RGB 图块合成 |
| **端到端总延迟** | **15 – 30 ms** | **30 – 55 ms** | **对标 Parsec / Moonlight 顶尖水准** |

### 1.2 画质与稳定性目标

- **写代码清晰度（混合画质管线，突破硬件 4:4:4 限制）**：
  - **动态运动 / 滚动阶段**：全硬件实时流（Mac M2 Pro Host 跑 **HEVC 10-bit 4:2:0**；Windows RTX 4090 Host 原生跑 **HEVC Main 4:4:4**），2–4ms 极速编码；
  - **静止精细阶段**：连续无屏幕变化约 150–250ms 后，自动下发一帧**无损/近无损 RGB 脏区补帧（`StillRefinement`）**，由 Viewer 的 `wgpu` 合成器覆盖到对应脏区，使人眼阅读代码时的 12px 彩色语法高亮字体保持 **100% 像素级 4:4:4 锐利度**，零色度渗色。
- **可变帧率节能**：静止补帧完成后降入 `Idle` 节能态（仅 1fps 心跳保活），有输入或脏区变化时 1 帧内恢复 60/120fps。
- **连接自愈能力**：
  - 支持 Wi-Fi / 热点 / 出口 IP 变化时的 **QUIC Connection Migration**（连接不断、会话不重建）；
  - 被控端唤醒或断网重连后 **≤ 3 秒**恢复在线；
  - 连续办公 8 小时无内存泄漏、无音画/键鼠卡死、断联与失焦零卡键。

---

## 2. 总体架构与多端统一分层

### 2.1 分层拓扑图

```text
┌────────────────────────────────────────────────────────────────────────────┐
│                               应用表现层 (Apps)                             │
│  apps/aether-viewer (Win/Mac/Linux) │ apps/aether-host (Mac/Win/Linux)     │
│  apps/android (Kotlin+Compose)      │ apps/ios (Swift+SwiftUI)             │
└──────────────────┬──────────────────────────────┬──────────────────────────┘
                   │                              │ (Mobile via UniFFI 0.33)
                   ▼                              ▼
┌────────────────────────────────────┐   ┌───────────────────────────────────┐
│   crates/aether-core (会话编排层)   │◄──┤ crates/aether-mobile-ffi (SDK桥接) │
│  Config / 能力协商 / Session FSM   │   └───────────────────────────────────┘
└──────┬───────────────────┬─────────┘
       │                   ├──────────────────────────┐
       ▼                   ▼                          ▼
┌─────────────────┐ ┌──────────────────────┐ ┌──────────────────────────────┐
│aether-transport │ │   aether-media       │ │       aether-platform        │
│- Transport Trait│ │- Zero-Copy Handle    │ │- macOS: SCK/VT/CGEvent/VD    │
│- iroh 1.5 QUIC  │ │- Trait Abstractions  │ │- Win: DXGI/NVENC/NVDEC/RawIn │
│- 双轨(P2P/MoQ)  │ │- OWD 延迟梯度控速     │ │- Linux: PipeWire/VAAPI/uinput│
│- RS-SIMD FEC    │ │- 静止 RGB 补帧调度    │ │- Desktop Render: wgpu 零拷贝 │
└────────┬────────┘ └──────────┬───────────┘ └──────────────┬───────────────┘
         └─────────────────────┼────────────────────────────┘
                               ▼
                  ┌───────────────────────────┐
                  │  crates/aether-protocol   │
                  │  Wire v1/v2 / HID / Media │
                  │  BitDepth / OWD / StillRGB│
                  └───────────────────────────┘
```

### 2.2 Workspace 依赖约束（严禁循环与反向依赖）

1. `aether-protocol`：**零平台依赖、零网络运行时依赖**，仅依赖 `bytes` / `serde` / `postcard` / `thiserror`，保证 5 个平台协议字节级一致。
2. `aether-transport` / `aether-media` / `aether-platform`：仅依赖 `aether-protocol`（`aether-platform` 实现 `aether-media` Trait），彼此解耦；`aether-transport` 对外暴露可插拔 `Transport` 抽象，后续可无缝追加 `WebSocket/TLS 443` 后端而不改动上层。
3. `aether-core`：组合上述 4 个 crate，提供统一异步会话引擎、编解码能力协商与安全状态机。
4. `aether-mobile-ffi`：通过 `UniFFI 0.33` 将 `aether-core` 的网络建连、解包后的原始编码帧（Annex-B / HVCC NALUs）与控制/输入 API 暴露给 Kotlin 和 Swift；移动端原生层直接对接 `MediaCodec` / `VideoToolbox` 做零拷贝硬解上屏。

---

## 3. 传输引擎与连接稳定性设计（`aether-transport` — 路线 A2 双轨模型）

### 3.1 为什么选择 `iroh 1.5`（QUIC）并升级为双轨模式

- **端到端 P2P 优先 + 无缝中继兜底**：两端启动 `iroh::Endpoint` 后立即与自建私有 `iroh-relay`（TLS 443）建连；发起会话时**先经中继秒级建立连接并出首帧**，后台并发 UDP 打洞，**一旦打通毫秒级无感热切 P2P 直连**。
- **切网不中断（Connection Migration）**：基于 QUIC Connection ID，切 Wi-Fi 或出口 IP 变更时会话不中断。
- **天然适配公司“只出不进”网络**：Host 端全部为主动出站连接（无需公网 IP 或端口映射）。
- **企业代理扩展预留**：针对强制 HTTP Forward Proxy / TLS 审查环境，`aether-transport` 以 Trait 隔离底层链路，二/三期可在不改协议的前提下接入标准 `WebSocket over TLS 443` 中继后端。

### 3.2 四通道数据分工与 P2P/中继双轨自适应

单条 QUIC 连接内按业务语义划分通道，并根据 `PathMode` 动态切换视频轨策略：

| 通道类型 | QUIC 承载形式 | 适用路径 | 可靠性 / 顺序 | 承载内容 | 设计原因 |
| --- | --- | --- | --- | --- | --- |
| **Control Stream** | Bidirectional Stream（首条） | 全路径 | 可靠、有序 | `Hello`/`Welcome`、偏好更新、切屏、关键帧请求、光标形状、剪贴板、HUD 遥测、静止 RGB 精细补帧通知 | 体积小但绝不可丢包或乱序 |
| **Reliable Input Stream** | Unidirectional Stream（`StreamKind::ReliableInput`） | 全路径 | 可靠、有序 | 鼠标按下/抬起、滚轮、物理键盘按键（HID）、`ReleaseAllKeys` | 丢 `KeyUp` 会卡键，必须严格有序可靠 |
| **Video Track A（P2P 极致低延迟轨）** | QUIC Datagram（RFC 9221）+ `reed-solomon-simd` FEC | **`DirectP2p`** | 不可靠、无序 | 视频 FEC 分片（单片 ≤ `1120B`） | 零队头阻塞，丢包由 SIMD FEC 在 <1ms 内原地恢复；发送端超时帧直接丢弃 |
| **Video Track B（MoQ 中继可取消帧轨）** | 每帧独立 Unidirectional Stream（`StreamKind::VideoFrame`） | **`RelayFallback`** | 单帧内可靠，帧间可取消 | 原始编码视频帧（**关闭 FEC，0 冗余开销**） | 中继底层已走可靠 TCP/TLS 443，开 FEC 纯属浪费带宽；新非关键帧到来时直接 `RESET_STREAM` 取消未发完的过期旧帧，根治队头积压 |
| **Pointer & OWD Probe** | QUIC Datagram（优先） | 全路径 | 不可靠、无序 | 高频鼠标移动坐标、`PingProbe` 单程延迟探针 | 最低延迟，持续喂给 OWD 拥塞控制器 |

### 3.3 拥塞控制协同：OWD 延迟梯度压速（解决 QUIC Cubic Bufferbloat）

`iroh` 底层 QUIC 默认使用面向吞吐的拥塞控制（Cubic / NewReno / BBR），且 QUIC Datagram 同样受全局 cwnd 约束。为达到类 WebRTC GCC / Parsec BUD 的低排队延迟：

1. **单程延迟梯度监测（OWD Gradient）**：两端通过高频 `PingProbe` 与帧时间戳差值，维护滑动基准最小单程延迟 `min_owd_us`，实时计算当前排队增量 `queuing_delay_ms = smoothed_owd - min_owd` 及其变化斜率（gradient）。
2. **先于丢包降码率（Underuse / Normal / Overuse 状态机）**：
   - 当 `queuing_delay_ms` 持续爬升（例如超过 `12ms` 且斜率为正）时，**在发生丢包或触发 QUIC Cubic 窗口砍半之前**，主动将编码器码率按 `0.85x` 温和下压，保持发送速率始终略低于链路瓶颈带宽，让 QUIC cwnd 保持宽松不排队；
   - 仅当出现显著丢包（`loss > 2%`）或极端排队（`queuing_delay > 45ms`）时执行快速乘性回退（`0.75x`）；
   - 链路干净且排队延迟 `< 5ms` 时缓慢试探爬坡（`+5% + 150kbps`）。
3. **发送队列防过期（Stale Frame Drop）**：单帧在发送侧驻留超过 `frame_budget_ms`（如 `25ms`）即丢弃或取消，绝不把陈旧帧挤占新帧带宽。

### 3.4 SIMD 自适应前向纠错（FEC，仅 `DirectP2p` 启用）

- 使用 `reed-solomon-simd 3.1`（x86 AVX2 / Apple Silicon ARM Neon 硬件 SIMD 加速）。
- **无丢包零开销快路径**：接收端收齐全部 `K` 个数据分片时，**直接内存拼接返回，不调用 RS 解码**，零额外 CPU 开销；
- **丢包即时还原**：一旦累计收到任意 `K` 个分片（数据 + 校验混合），立刻触发 SIMD 重建精确原始字节长度（由 `VideoShardMeta.frame_byte_len` 精确截断填充字节），不等尾部冗余包；
- **动态冗余比例**：丢包 `< 0.5%` 时保留 `10%`（最少 1 片）吸收单包抖动；丢包 `0.5%–15%` 按 `loss * 1.5` 线性扩至最高 `40%`；
- **不可恢复兜底**：帧超时或缺失超出校验能力时，发出 `FrameLost` 触发 `ControlMessage::RequestKeyframe(PacketLoss)`，Host 端 1 帧内插入 Intra-Refresh/IDR 恢复。

---

## 4. 二进制协议规范（`aether-protocol` Wire v1 / v2）

与源码 `crates/aether-protocol/src/lib.rs`、`wire.rs`、`control.rs`、`tunnel.rs` 对齐，当前构建支持 **v1 兼容** 与 **v2 可扩展信封** 双栈协商：

- **QUIC ALPN**：
  - `ALPN_AETHER_V2 = b"aether-desk/2"`（当前默认桌面会话：支持版本范围协商、`feature_bits` 能力位掩码、可跳过未知控制信封 `[0xAE, 0x01]` 与 TLV 握手扩展）
  - `ALPN_AETHER_V1 = b"aether-desk/1"`（兼容旧版 v1 桌面会话；新 Viewer 遇旧 Host 时自动回退至 `HelloV2` + `protocol_version = 1`，见 `crates/aether-core/src/session.rs`）
  - `ALPN_AETHER_TUNNEL_V1 = b"aether-tunnel/1"`（无头非 GUI 隧道多路复用：端口转发、exec、PTY、文件传输、标准化跨设备 Agent 通道）
- **协议版本常量**：
  - `PROTOCOL_VERSION_MIN = 1`
  - `PROTOCOL_VERSION_MAX = 2`
  - `PROTOCOL_VERSION = PROTOCOL_VERSION_MAX`（即 `2`，当前首选广告版本）
  - `PROTOCOL_VERSION_V1 = 1`（`ALPN_AETHER_V1` 互通时使用）
- **帧大小上限**：`MAX_CONTROL_FRAME_BYTES = 4 MiB`、`MAX_MEDIA_STREAM_FRAME_BYTES = 16 MiB`（`wire.rs`）。
- **向后兼容约束**：`ControlMessage` 现有枚举变体索引（`0..=19`）严格冻结，不得重排、删除或修改既有字段，新变体仅允许追加在末尾并分配稳定 `wire_kind_id()`（当前已定义 `1..=24`）。

### 4.1 不可靠 Datagram 固定头（16 Bytes，大端序）

```text
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|      Magic ('A' 'E')          |  Kind (u8)    |  Flags (u8)   |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                        Sequence (u32)                         |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     Timestamp_us (u64 high)                   |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     Timestamp_us (u64 low)                    |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                    Kind-Specific Payload ...                  |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

- `Kind`：`0x01 = VideoShard`、`0x02 = AudioFrame`、`0x03 = PointerMove`、`0x04 = PingProbe`。
- `VideoShard` 载荷：`u16_be(meta_len)` + `postcard(VideoShardMeta)` + 原始分片字节；其中 `VideoShardMeta` 显式携带 `frame_byte_len: u32`、`shard_len: u16`、`data_shards: u16`、`parity_shards: u16`、`shard_index: u16`，保证任意奇数长度与填充后字节级精确还原。

### 4.2 单向 QUIC Stream 多路复用头

每条单向 QUIC Stream 开头写入 1 字节 `StreamKind` 路由标签：
- `0x01 = ReliableInput`：长连接流，内部连续承载 `u32_be(len) + postcard(ReliableInputEvent)`；
- `0x02 = VideoFrame`（MoQ 中继轨）：单帧短流，写入 `u32_be(header_len) + postcard(VideoFrameHeader) + u32_be(payload_len) + raw_frame_bytes` 后立即 `finish()`；若过期则调用 `reset()` 取消；
- `0x03 = StillRefinement`：静止无损 RGB 脏区补帧流，承载 `StillRefinementFrame`（支持多脏区矩形 `x/y/w/h` + `RawRgb24` / `QoiRgb` / `ZstdRgb24` 压缩像素块）。

### 4.3 控制流、v2 可跳过信封与握手协商流程

- Control Stream（首条双向 QUIC 流）外层采用 `u32_be(len) + payload`（限制单帧最大 `4 MiB` 防 OOM）：
  - **v1 兼容帧（`ALPN_AETHER_V1`）**：`payload` 直接为 `postcard(ControlMessage)`（首字节 discriminant 为 `0x00..=0x7F`）。
  - **v2 可跳过信封（`ALPN_AETHER_V2`）**：`payload` 以 `CONTROL_ENVELOPE_MAGIC = [0xAE, 0x01]` 开头，完整头部 `CONTROL_ENVELOPE_HEADER_LEN = 5` 字节：`magic(2) + kind_id(u16_be) + flags(u8)`，其后为 `postcard(ControlMessage)`。因首字节 `0xAE >= 0x80`，数学上与所有 v1 discriminant 互斥；`ENVELOPE_FLAG_CRITICAL = 0x01` 标记关键消息（如 `Hello`/`HelloV2`/`HelloV3`/`Welcome`/`WelcomeV2`/`Reject`/`RejectV2`），未知非关键消息会被旧端安全跳过，未知关键消息返回 `UnsupportedCriticalControlMessage(kind_id)`。
- **能力位掩码（`control::features`）**：`HOST_NOTICE (1<<0)`、`DIRECT_UPGRADE (1<<1)`、`CLIPBOARD_IMAGE (1<<2)`、`PRIVACY_SCREEN (1<<3)`、`POWER_ACTION (1<<4)`、`VIEWPORT_RESIZE (1<<5)`、`SYSTEM_SHORTCUT (1<<6)`、`INPUT_MODE (1<<7)`、`SKIPPABLE_ENVELOPE (1<<8)`、`RELAY_MEDIA_GATE (1<<9)`；与 legacy `ALPN_AETHER_V1` 对端互通时收敛至 `LEGACY_V1_SAFE_MASK`。
- **握手步骤**：
  1. QUIC 连接建立，TLS 1.3 完成双方 Ed25519 `EndpointId` 身份认证；
  2. Host 立即校验对端 `EndpointId` 是否命中本地 `allowed_peer_ids` 白名单（空白名单默认全拒）；
  3. Viewer 在 `ALPN_AETHER_V2` 上发送 `ControlMessage::HelloV3`（携带 `min_protocol_version..=max_protocol_version`、`feature_bits`、OS、支持编解码、色度采样、位深 `Bit8/Bit10`、`supports_still_rgb_refinement`、最大分辨率/帧率、可选 `auth_proof`、`initial_preference` 与 TLV `extensions`）；若连向旧版 `ALPN_AETHER_V1` Host，则透明回退为 `HelloV2`（`protocol_version = 1`），Host 亦兼容历史 `Hello` + `UpdatePreference` 两步握手；
  4. Host 按版本区间与硬件能力交集协商最优组合，返回 `ControlMessage::WelcomeV2`（含 `negotiated_protocol_version`、`negotiated_features`、`host_app_version`、显示器列表、协商后的 `codec` + `chroma` + `bit_depth` + `still_rgb_refinement_enabled`）；版本或权限不兼容时返回 `ControlMessage::RejectV2`（或 v1 下的 `ControlMessage::Reject`）。
     - `WelcomeV2.extensions` 可携带类型为 `1` 的单字节桌面权限快照。位 0 到位 3 依次表示允许键鼠控制、音频、剪贴板和隐私屏。未提供、重复或长度异常时，Viewer 按旧版本处理。该提示只用于呈现授权范围和抑制无效操作，Host 始终按当前 ACL 和本机策略执行鉴权。v1 线格式保持不变。
  5. 若使用早期两步 `Hello` 握手，Viewer 继续发送 `ControlMessage::UpdatePreference(SessionPreference)` 启动推流与实时遥测循环（`HelloV2`/`HelloV3` 为 1-RTT 握手，已内嵌初始偏好）。

### 4.4 跨设备 Agent 通道（`aether-tunnel/1` 上的 A2A）

AetherDesk 的 Agent 能力只做**标准化跨设备 Agent 通道**，不做编排。定位与职责边界以 [ADR-0001](adr-0001-agent-channel-boundary.md) 为唯一真源。

- **协议**：A2A JSON-RPC 2.0 + SSE，承载于 `aether-tunnel/1`；CLI、MCP、Skill、SDK 与 GUI/Desktop 共享同一通道语义。
- **能力边界**：
  - 发现与目录：发现设备上的 Harness，维护已授权入网的 Agent 目录与能力声明；
  - 跨设备送达与回执：按权限送达消息，返回执行端确认的送达/处理回执，重复回执不重复执行；
  - 审批票据：票据严格绑定原请求，批准只对原请求生效，拒绝、过期或目标变更均不执行；
  - 跨设备只读查找：对获授权的任务/会话记录提供只读查询，不改变执行端状态。
- **明确不做**：编排、会话生命周期、任务看板、模型选择、并发上限与排队；这些由本机编排层（如 Orca）负责。`crates/aether-core/src/agent_hub/sessions.rs`、`tasks.rs` 的编排面冻结，不接运行时，后续可删。
- **调试**：只在本机（含模拟器、虚拟机）验证，不做跨设备调试；M1 本机验收另有清单。

---

## 5. 全链路零拷贝媒体管线（`aether-media` & `aether-platform`）

### 5.1 五端真实硬件能力与零拷贝矩阵（已核验硬件限制）

| 平台 | 角色 | 屏幕采集 | 硬件编码真实能力 | 硬件解码真实能力 | 渲染呈现 |
| --- | --- | --- | --- | --- | --- |
| **macOS (M2 Pro)** | **一期 Host** / 二期 Viewer | `ScreenCaptureKit` (`CVPixelBuffer`) | `VideoToolbox`：**HEVC 10-bit 4:2:0** / 8-bit 4:2:0 / H.264（**注意：硬件不支持 HEVC 4:4:4**） | `VideoToolbox`（HEVC 10-bit 4:2:0 / 4:2:2 / H.264） | **`wgpu` (Metal)** 零拷贝导入 `CVPixelBuffer` |
| **Windows (RTX 4090)** | **一期 Viewer** / 三期 Host | `DXGI Desktop Duplication` (`ID3D11Texture2D`) | `NVENC`：**HEVC 8/10-bit 4:4:4**、H.264 4:4:4、AV1 4:2:0（Ada 不支持 AV1 4:4:4） | `NVDEC` / `DXVA`：**HEVC 8/10-bit 4:2:0 & 4:4:4**、H.264、AV1 4:2:0（**注意：Ada 不支持 HEVC 4:2:2 硬解**） | **`wgpu` (DX12 / Vulkan)** 零拷贝导入硬解纹理 + `Immediate` 低延迟呈现 |
| **Linux** | 三期双端 | Wayland `PipeWire` DMA-BUF / X11 `MIT-SHM` | `VA-API` / `NVENC` | `VA-API` / `Vulkan Video` | **`wgpu` (Vulkan)** 导入 DMA-BUF |
| **Android** | 四期 Viewer | —（后续可选 `MediaProjection`） | — | `MediaCodec` (`KEY_LOW_LATENCY`) | `SurfaceView` 零拷贝 |
| **iOS / iPadOS** | 四期 Viewer | — | — | `VideoToolbox` | `Metal` (`CAMetalLayer`) |

### 5.2 混合写代码锐利管线（Hybrid Coding-Sharp Pipeline）

基于上表真实硬件交集，能力协商器（`aether-core::negotiation`）按以下优先级决策：

1. **双端均支持原生硬件 `HEVC 4:4:4`**（如未来 Win 4090 Host → Win 4090 Viewer）：
   - 直接启用 `HEVC Main 4:4:4`（8-bit 或 10-bit），运动与静止全程无色度下采样。
2. **一期主力组合（Mac M2 Pro Host → Win 4090 Viewer）**：
   - 实时流协商为 **`HEVC 10-bit 4:2:0`**（M2 Pro 硬件实时编码 2–3ms + 4090 硬件解码 1–2ms，10-bit 明显改善小字抗锯齿与灰阶过渡）；
   - 同时启用 **`StillRgbRefinement` 静止补帧**：`AdaptiveRateController` 检测到连续约 10–15 帧无脏区变动（约 150–250ms 停手读代码）时，Host 抓取脏区（或变化窗口区域）的原始 BGRA/RGB 像素，用超快无损压缩通过 `StreamKind::StillRefinement` 发往 Viewer，`wgpu` 合成器将其精确叠加在硬解画面之上，实现**阅读代码时 100% 真 4:4:4 像素级清晰度**；下一次动态视频帧到达时自动清掉叠加层，无缝切回 60/120fps 实时流。
3. **老旧 / 移动端保底**：优雅回落到 `HEVC 8-bit 4:2:0` 或 `H.264 8-bit 4:2:0`。

### 5.3 硬件编码低延迟铁律与独立光标

- **0 B 帧**：严格关闭重排（`kVTCompressionPropertyKey_AllowFrameReordering = false` / `NVENC frameIntervalP = 1`）。
- **RealTime + Intra-Refresh**：打开实时调度队列，优先使用片内刷新避免周期性大 IDR 尖峰冲击链路。
- **独立硬件光标**：Host 隐藏画面内系统光标（`showsCursor = false`），仅在光标形状哈希变化时经 Control Stream 同步 `CursorShapeUpdate`，Viewer 直接交操作系统绘制零延迟本地硬件光标。

### 5.4 macOS M2 Pro 被控端专项工程与分发约束

1. **权限引导**：启动检测 `CGPreflightScreenCaptureAccess()` 与 `AXIsProcessTrusted()`，缺失时给出清晰授权指引。
2. **保活防休眠**：通过 `IOPMAssertionCreateWithName` 防止锁屏休眠，配套标准 `LaunchAgent`。
3. **虚拟屏与合盖适配（`CGVirtualDisplay`）**：
   - 使用 CoreGraphics 私有类 `CGVirtualDisplay` 动态创建匹配 Windows Viewer 分辨率（如 `2560×1440` / `3840×2160` 16:9）的虚拟显示器，消除黑边与刘海并支持合盖运行；
   - **明确约束**：因调用私有 API，macOS Host **采用直接分发（DMG / Homebrew / GitHub Release）而非上架 Mac App Store**；且虚拟屏仅在用户登录后会话中生效（重启停在 FileVault 解锁界面时无法创建）。

---

## 6. 实时键鼠控制与跨平台映射规范

### 6.1 坐标与键码统一标准

- **鼠标坐标**：归一化为 `NormalizedPoint { display_id, x: 0.0..=1.0, y: 0.0..=1.0 }`，彻底屏蔽 macOS Retina 2x 与 Windows 125%/150% DPI 缩放差异。
- **键盘事件**：统一使用 **USB HID Usage Page 0x07 物理键码**（`hid_usage: u16`），避免两端输入法与布局错乱。

### 6.2 Windows → macOS 办公快捷键映射策略（可热切换）

| 模式 | Windows 物理键 | 映射至 macOS 目标键 | 适用习惯 |
| --- | --- | --- | --- |
| **`OfficeProductivity`（默认）** | `Left Ctrl` → `Left Cmd (⌘)`、`Left Win` → `Left Ctrl (^)`、`Left Alt` → `Left Opt (⌥)` | 日常 `Ctrl+C/V/X/Z/S/F/A/W/T` 零肌肉记忆切换；保留 `Right Ctrl` 或独立组合发终端 `Ctrl+C` |
| **`Native`（原样直通）** | `Win → Cmd` / `Ctrl → Ctrl` / `Alt → Opt` | 物理键位一一对应 |

- **滚轮方向**：`invert_scroll = true` 自动抵消 Windows 与 macOS 自然滚动方向差异。
- **全局热键接管**：Windows Viewer 聚焦/全屏时用 `WH_KEYBOARD_LL` 捕获 `Alt+Tab`、`Win+Space`、`Ctrl+Space` 转发远端。
- **防卡键保护**：窗口失焦、最小化或断连时两端同步执行 `ReliableInputEvent::ReleaseAllKeys`。
- **移动端触控预留**：支持虚拟触控板模式（默认，单指相对移动/轻点左键、双指右键与滚轮）、直触模式与 iPadOS/Android 外接键鼠 HID 透传。

---

## 7. 安全、认证与合规基线

1. **密码学强身份（Zero-Trust Peer ACL）**：
   - 每台设备首次启动生成并持久化独立 **Ed25519 密钥对**（私钥仅存在本机受限目录，绝不入库），公钥即 `EndpointId`；
   - Host 端强制校验 `allowed_peer_ids` 白名单（**空白名单默认拒绝一切连接**），可叠加静态/一次性 `auth_proof` 双因子认证。
2. **全程端到端加密**：
   - P2P 与私有 `iroh-relay` 路径全程走 QUIC **TLS 1.3** 端到端加密，中继仅做无状态密文转发。
3. **透明可控与合规边界**：
   - 被控端在托盘/菜单栏显式展示连接状态、对端名称与一键断开；
   - 严格定位于个人及授权设备的合法远程桌面工具，不含任何隐藏进程或规避企业安全/EDR 审计的机制。

---

## 8. 开源标杆参考与许可证合规矩阵

| 参考项目 | 许可证 | 借鉴维度 | 集成策略 |
| --- | --- | --- | --- |
| **`iroh` (`1.5`)** | MIT / Apache-2.0 | QUIC P2P 打洞 + 中继热切 + 连接迁移 | **直接作为 Cargo 核心依赖引入** |
| **`reed-solomon-simd` (`3.1`)** | MIT / Apache-2.0 | AVX2 / ARM Neon SIMD FEC 编解码 | **直接作为 Cargo 核心依赖引入** |
| **`wgpu`** / **`uniffi` (`0.33`)** | MIT / Apache-2.0 / MPL-2.0 | 桌面统一零拷贝 GPU 渲染 & 移动端 Swift/Kotlin FFI | **直接作为 Cargo 核心依赖引入** |
| **MoQ (`moq-lite` / IETF MoQ)** | MIT / Apache-2.0 | 每帧可取消单向 QUIC Stream 抗弱网/中继积压 | **参考并落地至 `RelayFallback` 轨道** |
| **Apollo / Sunshine + Moonlight** | GPLv3 | 零拷贝抓屏、NVENC/VT 低延迟参数、虚拟显示器思路 | **仅参考公开参数调优与架构思路，不复制 GPL 源码** |
| **RustDesk / Tailscale DERP** | AGPLv3 / BSD-3-Clause | 硬件光标、Windows Service 跨 Session、NAT 穿透工程实践 | **严格遵守许可证边界，AGPL 源码不混入** |

---

## 9. 分阶段研发里程碑与验收标准

| 里程碑 | 核心交付内容 | 可复现验收标准 |
| --- | --- | --- |
| **M0：仓库与多端骨架（已完成）** | 开源多端仓库骨架、7 个共享 crate + 3 桌面入口 + Android/iOS 原生客户端 + 规格书 v2.0（A2） | `cargo check --workspace --all-targets --locked` 全绿，推送至 `5102a/aether-desk` |
| **M1-A：A2 传输与协议内核（已完成）** | `aether-protocol`（含位深/OWD探针/静止RGB帧/MoQ帧头）、`aether-media`（OWD延迟梯度控速）、`aether-transport`（`reed-solomon-simd` 完整编解 + `iroh 1.5` 双轨传输 + Ed25519 身份持久化与 ACL）、`aether-core`（能力协商与会话握手）、可执行 CLI 联调、`deploy/relay/` 自建中继部署套件 | `cargo test --workspace --locked` 全绿（含真实 `iroh` 回环 P2P Datagram+FEC 丢包恢复、Relay MoQ 可取消流、白名单拒连、可靠键鼠流），双进程 `aether-host` ↔ `aether-viewer` 实测联通 |
| **M1-B：Win Viewer ↔ Mac M2 Pro Host 画面与键鼠闭环（已完成）** | macOS `ScreenCaptureKit + VideoToolbox HEVC 10-bit 4:2:0 + CGEvent` 桥接；Windows `NVDEC/DXVA + wgpu 零拷贝窗口 + Raw Input + 独立光标` | Windows 实连 macOS Host，实时显示 1080p/2K 60fps 画面并操作键鼠；P2P 延迟 `< 35ms` |
| **M2：高强度远程办公版（已完成）** | 静止脏区无损 RGB 精细补帧（写代码像素级锐利）；macOS `CGVirtualDisplay` 虚拟屏与 `IOPMAssertion` 保活；`Ctrl↔Cmd` 映射、滚轮翻转、`WH_KEYBOARD_LL` 热键接管、双向剪贴板、防卡键、实时 `wgpu` HUD | 连续写代码 4–8 小时无断联、文字锐利无彩边、切网 3 秒自愈、零卡键 |
| **M3：全桌面双端完整版（已完成）** | Windows Host（`DXGI + NVENC 4:4:4 + SendInput`）、macOS Viewer（`VideoToolbox + wgpu`）、Linux 双端（`PipeWire + VA-API + wgpu`）、音频（Opus）与文件传输、可选 `WebSocket/TLS 443` 传输插件 | Win / Mac / Linux 任意双向互控 |
| **M4：移动端接入（Android 已发版 / iOS 持续验证）** | `aether-mobile-ffi`（UniFFI 导出 Kotlin/Swift SDK）、Android `MediaCodec` + Compose（16 KB 页对齐 APK，支持扫码与双向互控）、iOS `VideoToolbox/Metal` + SwiftUI（CI 无签名真机包构建验证） | 手机 / iPad 随时流畅连入桌面 Host |
