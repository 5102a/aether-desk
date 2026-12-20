# SDK / CLI / 应用能力对照与 SDK-02/03/04 交付说明

> 版本基线：`0.8.5`（2026-12-21，KR1.5 / SDK-02 + SDK-03 + SDK-04 增量）。
> 口径：只记录当前源码真实入口；未实现或仅在单一入口提供的能力明确标注为“部分/未提供”，不把协议层或单测能力外推为全端已验收。

## 1. 三列能力对照表

图例：**支持** = 当前源码有公开入口；**部分** = 仅覆盖子集、仅测试路径或仅后台/无头路径；**未提供** = 当前源码无该入口。

| 能力域 | SDK（Rust core / UniFFI(Py·Kt·Swift) / JS / C ABI） | CLI（`aether-viewer` / `aether-hub` / MCP） | 应用（Desktop GUI / Mobile） |
| --- | --- | --- | --- |
| 设备发现、状态、配对 | **支持**：`probe_host`、`parse_pair_uri`、`build_pair_uri`、`build_share_uri`、`AetherAgentHubClient.health/getStatus/listAgents/discoverPeers`（`crates/aether-mobile-ffi/src/lib.rs:433,573-620,669`、`sdk/js/aether-agent-sdk/src/client.ts:244-278`）；C ABI 有 `aether_core_probe_host_json`、`aether_parse_pair_uri_json` | **支持**：`info`、`ping`、`online`、`pair-uri`、`pair-import`、`host add/remove/list`、`agent discover`（`apps/aether-viewer/src/cli_mgmt.rs:54-78,749-1199`） | **支持**：Desktop 设备列表/配对邀请/深链导入（`apps/aether-desk/src/ui_panels.rs`、`apps/aether-desk/src/main.rs`）；Mobile 扫码与配对 |
| 授权、对端权限与 HITL | **支持**：UniFFI `set_allowed_peers`、`send_remote_approval_decision`、`submit_approval_decision`、`query_approval_status`；Rust Agent Hub `tasks/authorize` + `TaskAuthorization`（`crates/aether-core/src/agent_hub/a2a.rs:353-378`）；JS `authorizeTask`（`sdk/js/aether-agent-sdk/src/client.ts:499-520`）；C ABI **未提供** | **支持**：`peer add/remove/list`（含 `--view-only/--ttl/--nic`）、`agent authorize`；HITL 审批本身 **CLI 未提供** 独立命令（走应用/FFI） | **支持**：Host 访问权限矩阵与 HITL 审批浮层（`apps/aether-desk/src/ui_panels.rs:2864-3065`、`agent_hub_ui.rs`、移动端审批） |
| 服务守护、后台任务 | **部分**：UniFFI `connect_tunnel`/`MobileTunnelSession.info`；无 daemon/mux 生命周期 API；C ABI 无 | **支持**：`daemon status|start|stop|restart|shutdown [--json]`（失败/未运行退出码 1 并输出原因，`cli_mgmt.rs:105-247`）、`service status|install|uninstall`（`cli_mgmt.rs:577-632`）、`mux-daemon` / `mux-stop --json` / `mux-tasks|transfers --json` / `mux-task` / `mux-cancel`；`push|pull --background --request-key KEY --json`（`tunnel_cli.rs:701-845,1656-1760`） | **支持**：Desktop 内嵌 Host/GUI daemon 与首选项中的托管服务入口；应用窗口关闭后 daemon/mux 后台传输继续（mux 集成测试验证独立于主应用） |
| 中继配置与回退 | **支持**：`AetherConnectTarget` 主/备 `relay_url/relay_token`、`AetherAgentHubClient` 不直接管理中继；C ABI `relay_url/relay_token` 字符串参数（多槽规则由绑定层与 Rust 传输统一处理） | **支持**：通用标志 `--relay-url/--relay-token`、`config set relay_url|relay_token|allow_relay_fallback|allow_relay_media`、`info` 读回链路；**未提供** 独立中继部署/管理命令 | **支持**：设置页中继与备用中继、直连/中继回退策略 |
| 画面、显示目标 | **支持**：`connect_viewer`、`select_display`、`request_keyframe`、`update_quality`、`set_view_only`、`set_privacy_screen`（`crates/aether-mobile-ffi/src/lib.rs:777-1050,1999-2044`）；C ABI `aether_viewer_connect/select_display/request_keyframe`；JS **未提供** | **部分/无头支持**：`info` 读回能力与显示器信息；`probe` 无头连通/帧/音频/重连探针，新增 `--display DISPLAY_ID` 指定输出目标并校验 host 广告列表（`probe.rs:660-667,986-993`、`tunnel_cli.rs:369-374`）；**未提供** 通用交互式画面窗口 CLI | **支持**：Desktop 顶栏屏切换/画质/防窥/只读，Mobile 多屏 tabs；真实硬件显示切换与 GUI 渲染未在本任务实测 |
| 输入（指针/键盘/文本/剪贴板） | **支持**：`send_pointer_move`、`send_mouse_button`、`send_mouse_wheel`、`send_key`、`send_shortcut_sequence`、`send_system_shortcut`、`send_clipboard_text`；C ABI 指针/鼠标/键盘子集；JS **未提供** | **部分**：`probe --test-pointer`、`--test-clipboard TEXT` 仅协议级合成/验证，不注入真实桌面；**未提供** 通用输入注入 CLI | **支持**：Desktop/Mobile/PICO 输入与剪贴板；测试路径明确 `hardware_injection_verified=false` |
| 副屏、多窗口 | **支持**：Android `AetherMultiWindowClient.getOrCreateSlot/connectSlot/rerouteSlotSurface`，Swift `AetherMultiWindowClient` + `AetherStreamSlot.displayLayer`，Python `AetherMultiWindowClient`（无原生 Surface，帧回调）；C ABI **未提供** | **未提供**：CLI 为单目标/单探测会话，无命名多槽管理 | **支持**：Desktop 多窗口与 PICO 多槽（由 SDK 承载）；本任务未做真机多槽验收 |
| 终端、远程命令 | **支持**：UniFFI `run_exec`、`open_pty/pty_write/pty_resize/pty_close`（`crates/aether-mobile-ffi/src/lib.rs:2973-3110,3085`）；Python `AetherTunnelClient.run_exec`；C ABI `aether_tunnel_run_exec`；JS **未提供** | **支持**：`exec [--cwd DIR] [--json] -- COMMAND...`、`shell [--shell PATH] [--cwd DIR]`；`probe`/`info` 可无头执行 | **支持**：Desktop Workspace 终端（PTY/单次命令，`ui_panels.rs:3533-4262`）；Mobile Workspace 终端 |
| 文件与传输 | **支持**：UniFFI `fs_list/fs_mkdir/fs_remove/fs_rename/push_file/pull_file`（`lib.rs:3219-3330`）；C ABI 仅 `aether_tunnel_fs_list_json`；JS `stageFile/stageBytes` 仅 Agent artifact，不提供通用文件传输 | **支持**：`ls/mkdir/rm/mv`、`push/pull` 后台与前台、`mux-tasks/mux-task/mux-cancel/mux-stop --json`；`agent send --file` 暂存 artifact；`aether-hub` 仅 Agent artifact | **支持**：Desktop Workspace 文件管理（上传/下载/列表，`ui_panels.rs:5128-5805`）；Mobile Workspace 文件管理 |
| 端口转发与代理 | **支持**：UniFFI `add_local_forward/add_reverse_forward/list_forwards/remove_forward`（`lib.rs:3115-3218`）；C ABI **未提供**；JS **未提供** | **支持**：`forward -L/-R`、`socks5`、`ssh-proxy`（`cli_mgmt.rs:92-132`、`tunnel_cli.rs` forward 解析） | **支持**：Desktop Workspace 端口转发（`ui_panels.rs:4547-5127`）；Mobile Workspace 端口转发 |
| 电源与 WoL | **支持**：`send_power_action`、`send_wol_magic_packet`（`lib.rs:454,618`）；C ABI **未提供**；JS **未提供** | **支持**：`power <TARGET> lock|sleep|restart|shutdown`、`wol <LABEL_OR_MAC>`；受 Host `allow_power_control` 与 peer 权限门控 | **支持**：Desktop 远程电源（二次确认，`ui_panels.rs:2380-2440`）与 WoL；Mobile 电源操作 |
| 端口转发及设置之外的诊断/审计 | **部分**：UniFFI 无独立审计查询导出（TunnelClient Rust 侧有 `query_audit`）；C ABI 无 | **支持**：`audit [--json] [--limit N]`、`config show/set`、`version`、`update --check`、`remote-update` | **支持**：Desktop 诊断/审计页（`ui_panels.rs:6468+`、`diagnostics.rs`）；更新入口 |
| Agent Hub / A2A | **支持**：JS `AetherAgentHubClient`（status/agents/discover/tasks/send/stream/get/cancel/authorize/stage）；Rust core `AgentHubService`；UniFFI `query_agent_catalog/call_agent_rpc*/send_approval_decision`；C ABI **未提供** | **支持**：`aether-viewer agent status|list|discover|register|unregister|peer-discovery|send|tasks|get|authorize|cancel`（`agent_cli.rs:30-52,821-880`）、`mcp-hub`；`aether-hub` CLI 同步支持 `get/authorize/cancel --json` 与非零失败退出 | **支持**：Desktop Agent Hub 页面与审批（`agent_hub_ui.rs`）；Mobile 本地 Agent Host/远程 RPC |

## 2. SDK-02：CLI 独立服务控制与显示目标

- **独立启动/查看/停止/恢复**：
  - `aether-viewer daemon status|start|stop|restart|shutdown [--json]`：`daemon start` 不依赖 GUI，启动 `aether-host daemon` 并等待 IPC；`status` 无运行实例时输出 `{"running": false}` 且退出码 `1`；`stop/restart/shutdown` 成功输出 `{"ok": true, "result": ...}`、失败或无实例输出 `{"ok": false, "error": ...}` 且退出码 `1`（`apps/aether-viewer/src/cli_mgmt.rs:105-247`）。
  - `service status|install|uninstall [--json]`：跨平台后台服务状态/安装/卸载（`cli_mgmt.rs:577-632`）。
  - 本地 mux 服务：`mux-daemon` 单实例锁（重复启动打印 `already running` 并退出 0）、`mux-stop --json` 返回 `service_id` 与 `affected_tasks`，停止后 `mux-tasks`/`mux-task` 从持久化 journal 读回同一任务与终态（`crates/aether-core/src/mux.rs`、`apps/aether-viewer/src/tunnel_cli.rs:1656-1760`）。
- **显示目标指定**：`aether-viewer probe <TARGET> --display DISPLAY_ID [--json]` 无头运行、不启动主应用；`--display` 隐含 `--test-display-switch`，按 ID 匹配 Host 广告的显示器列表，选中目标后发送 `ControlMessage::SelectDisplay` 并在结束时恢复到主显示器；若 ID 不在广告列表中，报告追加 failure 并使探针失败（`apps/aether-viewer/src/probe.rs:660-667,986-993`）。解析单元测试：`tunnel_cli::tests::probe_display_target_sets_switch_and_rejects_invalid_id`。
- **边界**：本机红线禁止启动系统级 `aether-host`、计划任务与真实 GUI/显示模式切换，因此真实 host daemon/system service 生命周期与真实显示器硬件切换仅做源码与解析验证，未在本机执行。

## 3. SDK-03：后台传输与跨入口一致性

- **核心**：`crates/aether-core/src/mux.rs` 新增 `PushDetached` / `PullDetached` / `Tasks` / `Task` / `CancelTask` 请求与 `TaskAccepted` / `Tasks` / `Task` / `TaskCanceled` / `Stopped` 事件；`MuxTaskRegistry` 以 `request_key` 幂等（相同 key 返回同一 `task_id`，不增加 `attempts`），持久化 `.tasks.json` 并恢复；`MuxDaemonLock` 保证单实例；`serve_mux_daemon` 自动获取锁；存在活动任务时不按 idle 退出；`Shutdown` 返回受影响任务列表。
- **CLI**：`push|pull --background [--request-key KEY] [--json]` 由独立 `aether-viewer` 进程提交给 mux daemon 后立即退出；另一 CLI 进程用 `mux-tasks`/`mux-task` 查询同一 `service_id`/`task_id`；重复提交同 key 不产生重复传输；`mux-stop --json` 报告 `affected_tasks`；停止后可从 journal 读回同一任务与 completed 状态。
- **自动化证据**：`apps/aether-viewer/tests/sdk_cli_coverage.rs`（真实 `aether-viewer` 二进制 + 隔离 loopback QUIC host）覆盖“启动进程立即返回、独立进程查询到 completed、目标文件字节/blake3、daemon 进程数=1、重复提交幂等、重复 daemon 启动被拒、停止后 journal 读回、`affected_tasks` 不含已完成任务”。另有 `crates/aether-core/src/mux.rs` 的 `mux_background_transfer_is_idempotent_queryable_and_reports_stop_impact`、`mux_registry_dedupes_cancels_interrupts_and_recovers_journal`、`mux_daemon_serves_ping_info_exec_and_clean_shutdown`。

## 4. SDK-04：三端授权查看、越权拒绝与防重复启动

- **授权模型**：`A2aTask.authorizations: Vec<TaskAuthorization>`（`peer_id / can_cancel / granted_by / granted_at_unix / revoked`，`crates/aether-core/src/agent_hub/a2a.rs:353-378`）。`tasks/authorize` 仅 owner/本地可授予其他远端 peer 查看（及可选取消）权限，写入任务并记录 `agent_hub_task_authorize` 审计；`tasks/get`/`tasks/resubscribe` 允许 owner 或被授权 viewer；`tasks/cancel` 允许 owner 或 `canCancel` viewer；越权返回 `-32006` 并记录 `agent_hub_task_denied` 审计（`crates/aether-core/src/agent_hub/mod.rs:1505-1595` 等）。
- **幂等**：对已有 `taskId` 的 `message/send` 重复提交返回现有任务（不重新启动 Agent CLI），并记录 `agent_hub_task_deduplicated` 审计；新 `taskId` 由首个调用端认领；待审批挑战不再把已完成/已有终态任务覆盖回 `input-required`。
- **CLI / JS SDK**：`aether-viewer agent get/authorize/cancel`（错误输出 JSON 并退出 1）、`send --task-id`；JS SDK `TaskAuthorization`、`authorizeTask`、`aether-hub get/authorize/cancel`、`send --task-id` 与失败退出码 1。
- **证据测试**：`agent_hub::tests::sdk04_three_peer_task_authorization_cancel_denial_and_idempotent_launch` 覆盖 owner（Peer A）派工、`tasks/authorize` 授权 Peer B、B 在任务 `working` 状态与完成后读回同一 `taskId` 和同一 artifact、Peer C 读/取消均被 `-32006` 拒绝且审计 `agent_hub_task_denied`、重复 `message/send` 返回同一完成态任务且启动计数文件行数 `== 1`、审计含 `agent_hub_task_deduplicated`；CLI 目标解析另由 `agent_cli::tests::task_rpc_target_parses_authorize_and_target_flags` 覆盖。

## 5. 未覆盖与残余风险

- **未新增** C ABI / UniFFI 导出符号（避免改动冻结的 SDK 契约快照与下游 pin）；因此 SDK-02 的完整三列覆盖在 C ABI 上仍为子集，JS SDK 仍只覆盖 Agent Hub 与 `aether-hub` CLI，不提供画面/输入/终端/文件/电源/端口转发。
- MCP stdio 工具仍为 `hub_list_agents / hub_send_task / hub_get_task / hub_cancel_task / hub_stage_file`，未新增 `authorize` 工具；授权操作通过 CLI/SDK HTTP 入口或 UI 提供。
- `--display DISPLAY_ID` 只做无头探针协议级目标选择与广告列表校验；真实显示器切换、真实 GUI 渲染、真机/多设备/真实中继/系统服务安装未在本机验证（红线约束）。
- JS 包无本地 `node_modules`/`tsc`，本任务只运行 Node 24 语法级 `node --check`，未执行 `npm run typecheck/test`；其运行时契约由 Rust 侧 SDK-04 测试与 CLI 解析测试间接覆盖，仍需在带依赖环境复验。
