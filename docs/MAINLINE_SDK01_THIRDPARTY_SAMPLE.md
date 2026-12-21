# SDK-01 第三方最小样例（SDK-only）与回环对端验证

任务：P1-4 / KR1.4 SDK-01。分支：`feat/mainline-sdk01-thirdparty-sample`（基于 `origin/main@c96305f`，本地提交）。
目标：只依赖对外 SDK 面（`crates/aether-mobile-ffi` 导出的 UniFFI 接口）实现一个最小第三方二进制样例，覆盖 5 项能力并以结构化 JSON 输出；再用隔离回环对端测试断言对端侧回执。

## 1. 结论与范围

- 新增示例 crate：`examples/sdk01-thirdparty`（包名 `aether-sdk01-thirdparty`，二进制同名）。
  - 仅依赖 `aether-mobile-ffi`、`serde_json`、`sha2`；**不依赖 `aether-core`**（`aether-core` 只在 `[dev-dependencies]` 中供测试夹具使用）。
  - 5 项能力：① 回环发现（解析邀请 URI + 实时探测）② 配对/连接与通信 ③ 状态查询 ④ 文件往返 + SHA-256 ⑤ Agent A2A 调用（T2 → 物理确认审批 → 票据 → 结果/回执）。
  - stdout 永远只输出一个 JSON 文档；任一步失败输出 `ok=false` + `failed_step` 并以非 0 退出（参数错误 `2`，运行失败 `1`）。
- 新增 SDK 构造器：`AetherMobileCore::new_loopback(data_dir, device_name)`（`crates/aether-mobile-ffi/src/lib.rs:575`），严格回环传输（`TransportConfig::loopback()`：`127.0.0.1`、无中继、无公共 DNS 发现），供本地测试与第三方样例使用，永不接触公共中继。既有 `new` 行为不变。
- 契约快照：`contracts/sdk-contract-snapshot.json` 仅新增 `mobile_ffi.object_methods.AetherMobileCore` 中的 `new_loopback`（`verify_sdk_contracts.py --write` 生成），兼容基线 `0.8.4 -> 0.8.5` 无破坏性移除。
- 隔离回环测试：`examples/sdk01-thirdparty/tests/sdk01_thirdparty_sdk_only.rs`（不启动真实 `aether-host` 进程、无中继、无外部网络），进程内构造回环对端（`AetherEndpoint` + `AgentHubService` + `TunnelHostContext` + mock 上游 A2A HTTP 回声服务），运行样例二进制并双向断言。

## 2. SDK 面盘点（能力 → 公开 API → 实现位置）

| 能力 | 样例使用的 SDK API | 导出位置 | 对端实现（仅测试夹具/宿主侧） |
| --- | --- | --- | --- |
| 版本信息 | `sdk_version()` / `protocol_version()` | `crates/aether-mobile-ffi/src/lib.rs:392,386` | — |
| 回环核心构造 | `AetherMobileCore::new_loopback` | `crates/aether-mobile-ffi/src/lib.rs:575` | — |
| ① 发现：解析邀请 | `parse_pair_uri(uri)` → `MobilePairInvite{endpoint_id,device_name,relay_url,relay_token,direct_addr,auto_connect}` | `crates/aether-mobile-ffi/src/lib.rs:433` | 邀请 URI 由 `PairInvite::to_share_uri()` 生成（`crates/aether-core/src/audit.rs`） |
| ① 发现：实时探测 | `AetherMobileCore::probe_host(host_id, direct_addr, relay_url, relay_token)` → `MobileProbeResult{online,device_name,os,rtt_ms,path_mode,privacy_active,error}` | `crates/aether-mobile-ffi/src/lib.rs:697` | `handle_host_ping`（`crates/aether-core/src/tunnel.rs`） |
| ② 配对/连接 | `AetherMobileCore::connect_tunnel(...)` → `MobileTunnelSession`；`session.info()` → `MobileTunnelInfo{device_name,os,arch,home_dir,path_mode,rtt_ms,allow_*}` | `crates/aether-mobile-ffi/src/lib.rs:885,2992` | `serve_tunnel_connection`（`crates/aether-core/src/tunnel.rs:197`）+ `handle_host_info` |
| ③ 状态查询 | `session.info()`（实时 `path_mode`/`rtt_ms`）+ `session.query_agent_catalog(None)` → `MobileAgentCatalog{ok,hub_enabled,device_name,endpoint_id,os,arch,agents[],error}` | `crates/aether-mobile-ffi/src/lib.rs:2992,3358`；`agent_hub_ffi.rs:560` | `handle_host_agent_catalog`（`crates/aether-core/src/tunnel.rs:322`）→ `AgentHubService::build_exposed_catalog` |
| ④ 文件往返 | `session.push_file(local, remote, overwrite=true, None)` → SDK 摘要串；`session.fs_list(parent)` → `MobileFsListResult`；`session.pull_file(remote, local, None)` → SDK 摘要串 | `crates/aether-mobile-ffi/src/lib.rs:3310,3247,3337` | `handle_host_fs_list`（`tunnel.rs:921`）、`handle_host_file_push_raw`（`tunnel.rs:2506`）、`handle_host_file_pull_raw`（`tunnel.rs:2608`），直连回环时可能走 direct-tcp 批量通道 |
| ⑤ Agent A2A（HITL v2） | `session.call_agent_rpc_v2(agent_id, body, caller_agent, trace_id, request_id, hop=1, None)` → `MobileAgentRpcResponseV2{ok,error_code,challenge,jsonrpc_body,audit_anchor_hash}`；`session.query_approval_status(challenge_id, request_id)` → `MobileApprovalStatusEvent{ticket,...}`；带 `MobileApprovalTicket` 重试 `call_agent_rpc_v2` | `crates/aether-mobile-ffi/src/lib.rs:3417,3455`；`agent_hub_ffi.rs:841,907` | `handle_host_approval_request`（`tunnel.rs:581`）→ `AgentHubService::on_agent_rpc_v2`（`crates/aether-core/src/agent_hub/mod.rs:717`）→ `proxy_http_a2a_with_context`（`adapters.rs:558`）；`handle_host_approval_status`（`tunnel.rs:740`）；宿主本地物理确认 `AgentHubService::on_approval_decision`（`mod.rs:940`） |

SDK 面盘点（契约快照 `contracts/sdk-contract-snapshot.json`，版本 `0.8.5`）：

| SDK 面 | 位置 | 本次是否改动 |
| --- | --- | --- |
| UniFFI 移动端核心（Rust） | `crates/aether-mobile-ffi`（`lib.rs` + `agent_hub_ffi.rs`） | 是：新增 `new_loopback`，其余 19 个 `AetherMobileCore` 方法与 24 个 `MobileTunnelSession` 方法签名不变 |
| C ABI | `crates/aether-c-abi`、`sdk/c/include/aether_client.h`（21 个符号） | 否 |
| JS/TS SDK | `sdk/js/aether-agent-sdk` | 否 |
| Python SDK | `sdk/python/aether-client` | 否 |
| Apple SDK | `sdk/apple/AetherClientSDK` | 否 |
| Android SDK | `apps/android/aether-client-sdk`、`sdk/android/maven` | 否 |
| 契约校验脚本 | `scripts/verify_sdk_contracts.py`（仅扫描 `lib.rs`、`agent_hub_ffi.rs`、C ABI 等冻结面） | 否 |

## 3. 样例二进制

构建与运行（离线，隔离 `CARGO_HOME` / `CARGO_TARGET_DIR`，零弹窗）：

```bash
cargo build --offline -p aether-sdk01-thirdparty --bin aether-sdk01-thirdparty
aether-sdk01-thirdparty \
  --invite "aether://connect?id=<peer-endpoint-id>&name=<peer>&direct=127.0.0.1:<port>&auto=1" \
  --work-dir <local-work-dir> \
  --remote-file <peer-side-dir>/sdk01-roundtrip.txt \
  --agent-id sdk01-echo \
  --text "hello sdk01 loopback peer" \
  --approval-timeout-ms 20000
```

参数（`src/main.rs:122`）：`--invite`（必填）、`--work-dir`（必填，身份密钥写入 `<work-dir>/client-data/device.key`）、`--remote-file`（必填）、`--agent-id`（缺省取目录中首个可用 agent）、`--text`、`--approval-timeout-ms`（默认 15000）。

流程（`src/main.rs:186,275`）：

1. **discovery**：`parse_pair_uri` 解析邀请，拒绝含 `relay_url` 的非回环邀请；`AetherMobileCore::new_loopback` 初始化；`probe_host` 必须 `online=true`。
2. **pairing_connect**：`connect_tunnel` 建立 E2EE QUIC 隧道，`session.info()` 读取对端信息。
3. **status**：`session.info()` 实时指标 + `session.query_agent_catalog(None)`，要求 `ok=true`。
4. **file_roundtrip**：写本地载荷 → `push_file(overwrite=true)` → `fs_list(remote parent)` 确认远端可见且大小一致 → `pull_file` → 比较本地/拉回/远端文件 SHA-256 一致，且 SDK push/pull 摘要一致。
5. **agent_a2a**：构造 JSON-RPC `message/send` → 首次 `call_agent_rpc_v2`（无票据）必须返回 `ok=false`、`error_code=-32005` 且带 `challenge` → 轮询 `query_approval_status` 直到 `approved` 并拿到 `ticket` → 带票据重试必须 `ok=true`、`result.status.state=="completed"`、`audit_anchor_hash` 非空；任何一步不满足即失败退出。

输出 JSON 结构（stdout 单文档）：

```json
{
  "ok": true,
  "sample": "aether-sdk01-thirdparty",
  "sdk_version": "AetherDesk 0.8.5",
  "protocol_version": 2,
  "client_endpoint_id": "<64-hex-endpoint-id>",
  "device_name": "SDK01 Third-Party Sample",
  "steps": {
    "discovery": { "ok": true, "source": "pair_invite_uri", "transport_mode": "loopback",
                   "endpoint_id": "<peer-id>", "direct_addr": "127.0.0.1:<port>",
                   "probe": { "online": true, "device_name": "...", "path_mode": "p2p", "rtt_ms": 0.0 } },
    "pairing_connect": { "ok": true, "connected": true, "device_name": "...", "path_mode": "p2p",
                         "allow_file_transfer": true, "allow_remote_terminal": true },
    "status": { "ok": true, "path_mode": "p2p", "hub_enabled": true,
                "agents": [ { "id": "sdk01-echo", "adapter": "a2a-http", "available": true } ] },
    "file_roundtrip": { "ok": true, "bytes": 84, "local_sha256": "...", "pulled_sha256": "...",
                        "sha256_match": true, "sdk_digest_push": "...", "sdk_digest_pull": "...",
                        "sdk_digest_match": true, "remote_listed": true },
    "agent_a2a": { "ok": true, "agent_id": "sdk01-echo", "request_id": "sdk01-req-1",
                   "trace_id": "sdk01-trace-1", "challenge_required": true, "risk_tier": "T2",
                   "requires_physical_confirm": true, "approval_state": "approved",
                   "ticket_id": "...", "ticket_mode": "approve_once",
                   "ticket_channel": "physical_confirm", "response_ok": true,
                   "task_state": "completed", "result_text": "sdk01-echo:...",
                   "audit_anchor_hash": "<64-hex>" }
  }
}
```

失败形态：`{"ok": false, "sample": "aether-sdk01-thirdparty", "failed_step": "<step>", "error": "...", "steps": {...}}`，退出码 `1`（参数解析失败 `failed_step="args"`，退出码 `2`）。

## 4. 回环对端隔离测试

测试：`examples/sdk01-thirdparty/tests/sdk01_thirdparty_sdk_only.rs:194`。

夹具（全部在测试进程内，不启动 `aether-host`、不访问中继/公网）：

- 随机生成客户端身份密钥写入 `<client-work>/client-data/device.key`，样例加载同一身份；对端 `TransportConfig::loopback()` 仅放行该客户端 ID（`allowed_peer_ids`）。
- 对端 `AgentHubService`：`agents=[sdk01-echo]`（`LocalAgentAdapter::A2aHttp`，`expose_to_peers=true`，`auto_approve=false`，指向本机 mock 回声 HTTP 服务，Bearer token），注入 `AuditLogger`（JSONL 哈希链）。
- `TunnelHostContext`：`TunnelCapabilities::default()` + 显式 `PeerPermissions{file_transfer:true, agent_hub:true}` + 审计通道，`serve_tunnel_connection` 接受回环连接。
- 审批模拟器线程：轮询 `host_hub.approval_gate().pending_fifo()`，发现挑战后调用 `host_hub.on_approval_decision(ApprovalDecisionPayload{ mode: ApproveOnce, channel: PhysicalConfirm, ... })`，记录返回的 `ApprovalStatusEvent`。

断言分两侧：

- **客户端侧（样例 JSON）**：`ok=true`、5 个步骤均 `ok=true`；`discovery` 来源为邀请 URI 且 `probe.online=true`；`pairing_connect`/`status` 设备名、`endpoint_id`、`path_mode="p2p"`、`hub_enabled=true`、目录恰含 `sdk01-echo`（`adapter="a2a-http"`、`available=true`）；文件大小与 `local_sha256 == pulled_sha256 == sha256(对端落盘文件)`；A2A 首次 `-32005` 挑战、`risk_tier="T2"`、`requires_physical_confirm=true`、`approval_state="approved"`、票据模式 `approve_once` / 通道 `physical_confirm`、结果 `completed` 且 `result_text == "sdk01-echo:<text>"`、`audit_anchor_hash` 非空。
- **对端侧回执**：
  - 审批事件 `state=Approved`，签发票据 ID 与客户端上报 `ticket_id` 一致；
  - mock 上游 A2A HTTP 服务仅收到 1 次请求（审批后才转发），携带 `Authorization: Bearer <token>`、`X-Aether-Caller-Peer=<client_id>`、`X-Aether-Caller-Agent=sdk01-thirdparty-sample`、`X-Aether-Caller-Kind=remote_peer`、`X-Aether-Risk-Tier=T2`、`X-Aether-Request-Id=sdk01-req-1`、`X-Aether-Trace-Id=sdk01-trace-1`、`X-Aether-Audit-Anchor=<客户端上报锚点>`、64 位 `X-Aether-Canonical-Args-Sha256`；
  - 隧道审计通道行包含：`已接入无画面隧道客户端`、`AgentCatalog(... exposed_agents=1)`、`ApprovalRequest(... agent=sdk01-echo)`、`ApprovalStatus(... challenge=)`、`已接收文件(` 与 `已发送文件(`（`raw` 或 `direct-tcp` 变体均接受，取决于回环是否走批量 TCP 通道）；
  - 结构化审计链 `verify_chain().valid == true`，条目含 `agent_hub_proxy_http(allowed)`、`approval_challenge`、`approval_decision(allowed)`、`ticket_consume(allowed)`；
  - 对端落盘文件字节与源载荷逐字节一致。

## 5. 验证命令与结果

离线环境：`CARGO_HOME=<offline-cargo-home>`、`CARGO_TARGET_DIR=<isolated-target-dir>`、`CARGO_BUILD_JOBS=2`、`--offline`；Python 使用 `PYTHONDONTWRITEBYTECODE=1 python -I -B`。

| 检查 | 命令 | 结果 |
| --- | --- | --- |
| 编译检查 | `cargo check --offline -p aether-mobile-ffi -p aether-sdk01-thirdparty --tests --bins` | 通过 |
| 回环测试 | `cargo test --offline -p aether-sdk01-thirdparty -- --test-threads=1` | 1 passed, 0 failed |
| 契约快照 | `python -I -B scripts/verify_sdk_contracts.py --check` | PASS（ffi_funcs=12，tunnel_tags=29） |
| 兼容门禁 | `python -I -B scripts/verify_sdk_compat.py --check` | PASS（0.8.4 -> 0.8.5 无破坏性变更） |
| 下游契约 | `python -I -B scripts/verify_downstream_contracts.py --check` | PASS（spatial-workbench） |
| 静态边界 | `python -I -B scripts/verify.py --static-only` | PASS |
| 提交元数据 | `python -I -B scripts/meta_gate.py --base origin/main --head HEAD --branch feat/mainline-sdk01-thirdparty-sample` | PASS |
| 格式 / Lint | `cargo fmt --all -- --check`；`cargo clippy --offline -p aether-mobile-ffi -p aether-sdk01-thirdparty --tests --bins -- -D warnings` | PASS |

红检查（变异钉点）：临时把测试中 `expected_sha256` 断言改为错误期望（或破坏对端落盘文件哈希断言）后重跑回环测试，观察到 `test sdk01_thirdparty_sample_roundtrip_with_loopback_peer ... FAILED` 与非 0 退出；恢复后重跑通过。命令与退出码见交付回执。

## 6. 诚实边界与残余

- **“发现”口径**：仓库当前没有局域网 mDNS/广播发现服务；本样例的发现 = 解析对端提供的 `aether://connect?...` 邀请 URI + 通过 E2EE 隧道 `probe_host` 实测在线。邀请 URI 由第三方渠道（二维码/共享链接）传递，不涉及网络广播。
- **回环范围**：`new_loopback` 仅用于本地测试/样例，`TransportConfig::loopback()` 关闭中继回退与公共 DNS，不是生产中继路径；生产仍用 `AetherMobileCore::new`。
- **对端不是真实设备**：测试使用进程内回环对端 + mock 上游 A2A HTTP 回声服务模拟真实宿主与其本地 agent；物理确认审批由测试线程直接调用宿主本地 API 模拟，不覆盖真实 UI 点击、Android/iOS 真机或 `aether-host` 二进制。
- **文件传输路径**：SDK 返回的摘要串取决于协商算法（raw 路径为 Blake3，直连可能走 direct-tcp 批量通道）；样例只断言 push/pull 摘要一致并以 SHA-256 校验字节一致性，不把摘要算法写入对外契约。
- **未验证**：未运行完整工作区构建/全量测试（仅定向包）；未在真实中继/公网或真机环境验证。
