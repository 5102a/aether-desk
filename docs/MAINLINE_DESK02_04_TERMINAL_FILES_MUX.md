# MAINLINE DESK-02 / DESK-03 / DESK-04 — 终端、文件传输与多路复用离线验证

基线：`origin/main` `c96305f`；工作分支 `feat/mainline-desk02-04-terminal-files-mux`。
范围：**协议 / 核心层（`aether-core`）离线验证**。所有测试仅绑定隔离 loopback `127.0.0.1` QUIC 端点，使用合成视频帧、假输入事件与临时目录；不启动 `aether-host` / `aether-viewer`，不调用真实桌面采集或 OS 输入注入。

## 1. 交付内容

| 文件 | 说明 |
| --- | --- |
| `crates/aether-core/src/tunnel.rs` | 补齐按 purpose 拆分的权限门禁、per-peer 权限检查、结构化审计、推送/拉取目标冲突与只读保护、`.part` RAII 清理；新增 `pull_file_checked`（保留原 `pull_file` / `pull_file_legacy`） |
| `crates/aether-core/tests/desk02_04_terminal_files_mux.rs` | DESK-02 / 03 / 04 集成测试（6 个测试函数） |
| `docs/MAINLINE_DESK02_04_TERMINAL_FILES_MUX.md` | 本文件：需求→实现→测试→真实门禁与残余边界 |

未改动 wire tag / 协议字段：复用既有 `Exec`、`PtyShell`、`FilePush`、`FilePull`、`FilePushRaw`、`FilePullRaw`、`BulkChannelNegotiate` 与 legacy tag；未知 tag `0x1E` 仅关闭单流。

## 2. DESK-02 — 远程终端（Exec / PTY）与权限

| 要求 | 实现 | 测试 |
| --- | --- | --- |
| 远程 Exec 流式输出、退出码传播 | `crates/aether-core/src/tunnel.rs:1628` `handle_host_exec`；客户端 `crates/aether-core/src/tunnel.rs:4145` `exec_capture` | `crates/aether-core/tests/desk02_04_terminal_files_mux.rs:619`（`TERM_OK` 8 行 / exit 0；`TERM_FAIL` 3 行 / exit 7） |
| 交互式 PTY 打开、输出与退出码 | `crates/aether-core/src/tunnel.rs:1854` `handle_host_pty`（desktop-io；无 desktop-io 时 `:1834` 返回不支持）；客户端 `crates/aether-core/src/tunnel.rs:4398` `open_pty` | 同测试：`PTY_ALPHA_5` 展开输出 + exit 4（Windows desktop-io 实测） |
| 多终端并发隔离 | `dispatch_host_stream`（`crates/aether-core/src/tunnel.rs:225`）按流 spawn 独立任务；Exec/PTY 各自持有子进程与输出通道 | `crates/aether-core/tests/desk02_04_terminal_files_mux.rs:805`：`tokio::join!` 同时运行 2 个 Exec（`CONC_A` 6 行 / exit 0、`CONC_B` 5 行 / exit 5，交错输出）与 1 个 PTY（`CONC_PTY_5` / exit 3）；断言各自行序、退出码、marker 不串流且审计逐项记录 |
| Host 能力开关与 per-peer 权限分离 | `handle_host_exec` / `handle_host_pty` 同时检查 `caps.allow_remote_terminal` 与 `ctx.peer_permissions_for(peer_full).remote_terminal`；拒绝返回含“权限”错误 | 同测试：`view_only` 拒绝 Exec/PTY 且不执行命令、不生成 marker；恢复 peer 权限后成功；关闭 host caps 后拒绝 |
| 结构化审计（允许/拒绝） | `crates/aether-core/src/tunnel.rs:164` `record_structured_audit`；Exec 记录 `remote_exec`（spawn 失败/拒绝为 `allowed=false`，成功为 `true`），PTY 记录 `pty_open` | 同测试：`remote_exec` / `pty_open` 允许与拒绝条目、`audit.jsonl` 与 channel 消息核对 |

边界与后续方案：
- 仓库没有标准 SSH server 实现；仅有 viewer 侧 `ssh-proxy` 的 stdio ↔ 远端 TCP 桥接（`crates/aether-core/src/socks5.rs:254` `run_ssh_proxy_stdio`，见 `socks5.rs:3` / `:253`）。本轮不纳入标准 SSH 入站服务；后续如需支持，应单独立项评估入站 SSH server 的认证、转发策略、审计与测试边界，在立项前只保留 `ssh-proxy` 桥。
- 远端身份现有证据边界：测试仅间接验证 `info.device_name` 为 `desk-host`（`tests:619`）以及结构化审计按 `peer_id` 归属、per-peer 权限独立；未做独立身份认证或握手身份断言，不声称已实现独立身份认证。

## 3. DESK-03 — 文件传输正确性、冲突/只读保护与中断清理

| 要求 | 实现 | 测试 |
| --- | --- | --- |
| Raw BLAKE3 推送/拉取（含 CJK + 空格路径、父目录创建） | `crates/aether-core/src/tunnel.rs:2645` `handle_host_file_push_raw`；`:2771` `handle_host_file_pull_raw` | `crates/aether-core/tests/desk02_04_terminal_files_mux.rs:905`（`远端 目录 空格/接收 文件 名称.bin`，BLAKE3 + SHA-256 双校验） |
| Legacy SHA-256 推送/拉取 | `crates/aether-core/src/tunnel.rs:2145` `handle_host_file_push`；`:2281` `handle_host_file_pull`；客户端 `push_file_legacy`（`:4605`）/ `pull_file_legacy`（`:4890`） | 同测试（`本地 源 文件 数据.bin`、`传统 文件 名称.bin`） |
| 覆盖策略：`overwrite=false` 保留旧内容、`true` 替换文件 | `check_push_destination`（`:2127`）接入 raw/legacy/bulk push；`check_pull_destination`（`:4975`）接入 `pull_file_checked`（`:4688`）、`pull_file`（`:4707`）、`pull_file_legacy`（`:4890`） | 同测试：raw/legacy 冲突拒绝且旧字节不变；`overwrite=true` 成功替换；`pull_file_checked(overwrite=true)` 对本地已有可写文件成功替换且摘要匹配（m2）；直接调用 `pull_file` / `pull_file_legacy` 对本地目录/只读文件均拒绝且内容不变 |
| 目录、只读文件、非法父路径保护 | `check_push_destination` / `check_pull_destination` 始终拒绝目录与只读文件；`check_pull_destination` 在 `!overwrite` 时拒绝已有本地文件；父路径是文件时 `create_dir_all` 失败 | 同测试：远端目录被 raw/legacy/high-level push 拒绝且目录内文件保持；远端只读拒绝；父路径为文件失败；本地目录/只读/已有文件拒绝（含 `pull_file_checked` 与直接 `pull_file`/`pull_file_legacy`）；拉取远端目录返回“路径不是普通文件” |
| 中断/失败清理 `.aether.*.part`，保留已有目标并可重传 | push 先写 `.part` 再 rename；`PartFileGuard`（`crates/aether-core/src/tunnel.rs:5132`）在 legacy/raw/bulk push 与客户端 legacy pull 的提前返回、I/O 错误、断连和 ack/offer 写失败路径上自动删除 `.part`，成功 rename 后 `disarm()` | 同测试：early EOF、BLAKE3 摘要不一致、legacy `Abort`、raw `0x09` 与 legacy `0x07` 连接 drop 后无 `.part` 且原目标保持，随后重传成功；ack/offer 写失败路径由同一 guard 静态覆盖，未单独故障注入 |
| 文件与端口转发权限按 purpose 分离，并记录审计 | `handle_host_bulk_negotiate`（`crates/aether-core/src/tunnel.rs:2930`）在 `ensure_bulk_hub()`（`:2979`）之前按 purpose 判定：FilePush/FilePull 检查 `caps.allow_file_transfer && peer_perms.file_transfer`；TcpForward 检查 `caps.allow_port_forward && peer_perms.port_forward`。拒绝记录 `file_push` / `file_pull` / `file_push_raw` / `file_pull_raw` / `bulk_file_push` / `bulk_file_pull` / `bulk_port_forward`；直接 `TcpForward`（`handle_host_tcp_forward`，`:1409`）检查 `peer_perms.port_forward` 并记录 `tcp_forward` | `crates/aether-core/tests/desk02_04_terminal_files_mux.rs:1461`：`view_only` 拒绝 raw/legacy/high push 与 pull、拒绝 direct bulk negotiate、目标不产生；仅授权 `file_transfer` 时 raw 成功而 Exec 被拒；撤权后覆盖被拒且旧内容不变。`:1642`：`allow_file_transfer=false, allow_port_forward=true` 时 TcpForward bulk negotiate 不被文件门禁误拒；peer `port_forward=false` 拒绝 bulk 与直接 TcpForward 并记录审计；host `allow_port_forward=false` 拒绝；`allow_file_transfer=false` 时 FilePush/FilePull 仍被拒且无目标/无 `.part`。bulk 拒绝发生在 `ensure_bulk_hub()` 之前由代码顺序保证；测试断言 offer 拒绝、审计与无副作用，未直接观测 hub 初始化计数 |

## 4. DESK-04 — 多会话并发隔离

| 要求 | 实现 | 测试 |
| --- | --- | --- |
| 两个 Viewer 并发桌面会话握手与身份隔离 | `host_perform_handshake` / `viewer_perform_handshake`（`crates/aether-core/src/session.rs`）；`TunnelHostContext` per-peer 权限映射（`tunnel.rs:156`） | `crates/aether-core/tests/desk02_04_terminal_files_mux.rs:2047`：`viewer-alpha` / `viewer-beta` 并发握手、独立 `host_id` / features / 名称 |
| 合成视频帧不串会话 | `DualTrackVideoSender`（`RelayCancellableStream`，`aether-transport/src/iroh_backend.rs:2081`） | 同测试：两会话并发 keyframe + 非 keyframe（101/102 与 201/202），各自只收到自己的帧；B 的 301/302 不泄漏给 A |
| 控制消息 ack 携带本会话标签与完整 peer id | 测试侧合成 host（`run_synthetic_desktop_host`，测试文件 `:1828`）响应 `Heartbeat` 为 `HostNotice` | 同测试：`ack:viewer-alpha:<peer_id>:1111`、`ack:viewer-beta:<peer_id>:2222`，并核对 host 侧事件按标签归属 |
| 假可靠输入 / 指针 datagram / ping probe 不串会话 | 测试侧 `open_reliable_input_stream`、`send_pointer_move`、`send_ping_probe` 与 host 接收循环 | 同测试：A/B 各自 Key `0x04` / `0x05`、pointer 坐标、ping probe id 777/888 与 reply 一一对应 |
| 同一 Host 上桌面会话与 Tunnel 并发、权限独立 | `dispatch_host_stream`（`tunnel.rs:225`）；同一 host endpoint 同时接受 desktop 与 tunnel | 同测试：A tunnel 文件被拒但 Exec 成功（仅 `file_transfer=false`）；B raw/legacy 文件双向成功；未知 tag `0x1E` 只关闭单流后 B 仍可 Exec |
| 跨层并发与断连隔离 | 同测试 `tokio::join!` 并发帧 + 控制 + tunnel raw push | 同测试：B 并发突发成功；A 断开后 B 的帧/控制/tunnel 仍正常，A 收不到 B 的后续帧，审计逐 peer 核对 |

## 5. 真实门禁与退出码

以下命令均使用固定离线环境（仓库外 `CARGO_HOME` / `CARGO_TARGET_DIR` 缓存目录、`CARGO_BUILD_JOBS=2`，全部 `--offline`）：

| 命令 | 退出码 |
| --- | --- |
| `cargo fmt --all -- --check` | 0 |
| `cargo check --offline -p aether-core --tests` | 0 |
| `cargo clippy --offline -p aether-core --tests -- -D warnings` | 0 |
| `cargo test --offline -p aether-core --test desk02_04_terminal_files_mux -- --test-threads=1` | 0（6 passed） |
| `cargo test --offline -p aether-core --lib tunnel::tests -- --test-threads=1` | 0（7 passed） |
| `python -I -B scripts/verify_sdk_contracts.py --check` | 0 |
| `python -I -B scripts/verify_sdk_compat.py --check` | 0 |
| `python -I -B scripts/verify_downstream_contracts.py --check` | 0 |
| `python -I -B scripts/verify_design_system_contracts.py --check` | 0 |

红检查（临时编辑后已还原，最终树不含红线）：

1. （上一轮记录）将 `handle_host_exec` 的 per-peer `remote_terminal` 判断临时短路为 `false && ...`：`desk02_exec_pty_and_peer_terminal_permissions_are_enforced` 失败，`cargo test` 退出码 `101`。
2. （上一轮记录）将 `check_pull_destination` 的 `!overwrite` 分支临时短路：`desk03_file_transfer_unicode_conflicts_readonly_and_interrupt_recovery` 失败，`cargo test` 退出码 `101`。
3. （本轮 M1）临时让 `BulkChannelPurpose::TcpForward` 再次要求 `caps.allow_file_transfer`：`desk03_bulk_tcp_forward_permissions_are_independent_of_file_transfer` 失败，`cargo test` 退出码 `101`（`error=Some("被控端未开启「允许双向文件传输」权限")`）。
4. （本轮 M2）临时将 `handle_host_exec` 的退出码改为固定 `0`：`desk02_concurrent_exec_and_pty_streams_are_isolated` 失败，`cargo test` 退出码 `101`（`CONC_B exit code left: 0 right: 5`）。
5. （本轮 m1）临时将 `PartFileGuard::drop` 的删除动作改为 no-op：`desk03_file_transfer_unicode_conflicts_readonly_and_interrupt_recovery` 失败，`cargo test` 退出码 `101`（遗留 `.aether.*.part`）。

还原后重新运行 `desk02_04_terminal_files_mux` 为 6 passed / 退出码 0。

## 6. 残余与未验证项

- **无标准 SSH server**：本仓库只有 `ssh-proxy` ProxyCommand stdio 桥（`socks5.rs:254`），未实现/未验收完整 SSH server；本切片不声称支持标准 SSH 入站服务。后续方案：如产品需要标准 SSH 入站，应单独立项评估认证、端口转发策略、审计与测试，不纳入本轮；当前仅保留 `ssh-proxy` 桥。
- **Bulk TCP direct path 未实测**：已对 `BulkChannelNegotiate` 按 purpose 做权限前置检查，并在 `desk03_bulk...` 中验证 `allow_file_transfer=false, allow_port_forward=true` 时 TcpForward bulk negotiate 可用、peer `port_forward=false` 拒绝 bulk/direct TcpForward、`allow_file_transfer=false` 时 FilePush/FilePull 仍被拒；未直接观测 hub 初始化计数（由代码顺序在 `ensure_bulk_hub()` 前拒绝）。loopback 环境仍未触发已授权 bulk TCP 数据面、反向 bulk、断点续传或外部中继路径。
- **远端身份边界**：仅以 `info.device_name`、审计 `peer_id` 与 per-peer 权限间接验证，无独立身份认证/握手断言。
- **ack/offer 写失败路径**：由 `PartFileGuard` 覆盖，但未单独做故障注入；已实测 legacy Abort、raw `0x09` 与 legacy `0x07` 断连清理。
- **无断点续传协议**：中断后清理 `.part` 并由调用方重新发起完整传输；`push/pull` 不实现 offset/续传。
- **无真实 GUI / 采集 / 输入注入**：DESK-04 使用合成 `VideoFrame`、`ReliableInputEvent`、指针 datagram 与 ping probe；未启动真实 host/viewer 二进制，未验证屏幕采集、编解码、真实 OS 输入注入、窗口/托盘或设备配对 UI。
- **无外部网络 / 真实 SSH 对外监听**：仅隔离 `127.0.0.1` 动态端口，无公网/中继/多设备路由验证。
- **平台**：本次真实执行环境为 Windows x64；Linux / macOS 未在本机实测（测试代码对 PTY 命令与只读权限做了 cfg 分支，但未执行）。
