# SDK / CLI 能力清单与契约覆盖报告（M2 · KR1.4 / KR1.5）

> 版本基线：`0.9.0`。单源真值：[contracts/capabilities.json](../contracts/capabilities.json)。
> 校验入口：`python -B scripts/verify_capabilities.py --check`（纯 Python 标准库）。
> 范围：仅 CLI（`aether-viewer` / `aether-hub`）与 SDK（UniFFI / C ABI + C 头文件 / JS SDK）。MCP 工具与桌面/移动 UI 不在本清单内（M3 / 其他任务负责）。

## 统计

- 能力总数：14
- CLI 覆盖：14 / 14
- SDK 覆盖：14 / 14
- 已记录缺口：12

清单条目数（同一能力可对应多个入口）：CLI 条目 65 条、SDK 条目 121 条；全部由校验器逐条解析到源码注册点或导出符号。

## 能力对照

| 能力 ID | 能力 | CLI 入口 | SDK 入口（UniFFI / C ABI / JS） |
| --- | --- | --- | --- |
| `connect` | 连接与主机探测 | `info`、`probe`、`ping` | UniFFI `probe_host` / `connect_viewer` / `connect_tunnel`；C ABI `aether_core_probe_host_json` / `aether_viewer_connect` / `aether_tunnel_connect` |
| `pairing` | 配对邀请、分享与设备目录 | `pair-uri`、`pair-import`、`peer`、`host`、`online`、`nearby` | UniFFI `parse_pair_uri` / `build_pair_uri` / `build_share_uri` / `generate_qr_matrix` / `set_allowed_peers`；C ABI `aether_parse_pair_uri_json` |
| `session` | 会话与服务生命周期 | `version`、`daemon`、`service`、`mux-daemon`、`mux-stop` | UniFFI `local_endpoint_id` / `start_host` / `stop` / `disconnect`；C ABI `aether_core_destroy` / `aether_viewer_disconnect` / `aether_tunnel_disconnect` |
| `screen` | 屏幕与显示目标 | `probe --display`、`info` | UniFFI `select_display` / `request_keyframe` / `update_quality`；C ABI `aether_viewer_select_display` / `aether_viewer_request_keyframe` |
| `input` | 指针、键盘与快捷输入 | `probe --test-pointer` | UniFFI `send_pointer_move` / `send_mouse_button` / `send_mouse_wheel` / `send_key` / `send_shortcut_sequence` / `send_system_shortcut`；C ABI `aether_viewer_send_*` |
| `clipboard` | 剪贴板同步 | `probe --test-clipboard` | UniFFI `send_clipboard_text` |
| `exec` | 远程命令执行 | `exec` | UniFFI `run_exec`；C ABI `aether_tunnel_run_exec` |
| `shell` | 交互式 PTY 终端 | `shell` | UniFFI `open_pty` / `pty_write` / `pty_write_bytes` / `pty_resize` / `pty_close` |
| `forward` | 端口转发与代理 | `forward`、`socks5`、`ssh-proxy` | UniFFI `add_local_forward` / `add_reverse_forward` / `list_forwards` / `remove_forward` |
| `files` | 文件传输、目录操作与后台任务 | `ls`、`mkdir`、`rm`、`mv`、`push`、`pull`、`mux-tasks`、`mux-task`、`mux-cancel` | UniFFI `fs_list` / `fs_mkdir` / `fs_remove` / `fs_rename` / `push_file` / `pull_file`；C ABI `aether_tunnel_fs_list_json` |
| `power` | 远程电源与唤醒 | `power`、`wol` | UniFFI `send_power_action` / `send_wol_magic_packet` |
| `privacy` | 防窥屏与隐私控制 | `privacy` | UniFFI `set_privacy_screen` |
| `audit` | 诊断、审计与配置更新 | `audit`、`config`、`update`、`remote-update` | UniFFI `audit_log_path` / `audit_tail_anchor` / `verify_audit_chain`；C ABI `aether_tunnel_query_audit_json` |
| `agent-hub` | Agent 通道、A2A 与 HITL 审批 | `agent …`（11 个子命令）、`aether-hub …`（8 个子命令） | UniFFI Agent Hub / HITL 导出；JS `AetherAgentHubClient` 15 个方法与 8 个 CLI 子命令 |

## 自动校验规则

`scripts/verify_capabilities.py --check` 对清单逐项执行以下硬校验，任一失败即非零退出：

1. **清单结构**：每个能力必须有非空 `cli` 与 `sdk` 数组；能力 ID 唯一；缺口必须绑定已存在的能力且 `status=recorded`。
2. **CLI 注册**：`aether-viewer` 顶层命令必须同时出现在 `is_*_subcommand` 与对应 dispatch/parse 分支；`peer`/`host`/`daemon`/`config`/`service` 子动作必须出现在对应 handler；`probe` 标志必须出现在 CLI 源码；`aether-hub` 子命令必须出现在 `cli.ts` 的 `case`。
3. **CLI 帮助同步**：所有规范命令（tunnel / management / agent 子命令）必须出现在 `aether-viewer --help`；清单声明的 `aether-viewer` / `aether-hub` 命令必须在各自 `--help` 行中出现。
4. **SDK 导出**：UniFFI 函数/对象方法必须同时存在于 `crates/aether-mobile-ffi` 导出与已签入的 Kotlin 生成绑定 `aether_mobile_ffi.kt`（`uniffi_…_fn_{func|method_*}_<name>`）；C ABI 符号必须同时存在于 `crates/aether-c-abi` 与 `sdk/c/include/aether_client.h`；JS 方法/CLI 必须存在于 `sdk/js/aether-agent-sdk`。
5. **报告一致性**：`docs/SDK_CLI_COVERAGE_REPORT.md` 的能力/覆盖/缺口统计与清单一致，且包含每个缺口 ID。

测试：`scripts/tests/test_capabilities_contracts.py` 已接入既有 CI 的 `python3 -I -B -m unittest discover -s scripts/tests -p "test_*contracts.py" -v` 自动发现；同时提供 `pnpm verify:capabilities`（`package.json`）。

## 本次补齐的小缺口

1. **CLI `--help` 与实现不一致**：`apps/aether-viewer/src/main.rs` 的 `--help` 原先缺失已实现的 `ls`/`mkdir`/`rm`/`mv`/`ping`/`online`/`socks5`/`ssh-proxy`/`audit` 命令及 `pair-uri`/`pair-import` 用法；已补齐，校验器现在强制所有规范命令均出现在帮助文本。
2. **C ABI 缺少审计查询导出**：新增 `aether_tunnel_query_audit_json(tunnel, limit, err_out)`（`crates/aether-c-abi/src/lib.rs`）与 `sdk/c/include/aether_client.h` 声明，复用 `MobileTunnelSession::query_audit_raw`（不新增 UniFFI 面，避免生成绑定漂移）；同步更新 `contracts/sdk-contract-snapshot.json` 的 `c_abi.symbols`。

## 剩余缺口与处理（仅记录，不在本任务扩大实现）

| 缺口 ID | 能力 | 面 | 说明 |
| --- | --- | --- | --- |
| `gap-c-abi-viewer-input-extras` | input | c_abi | C ABI 仅导出指针/按键/滚轮/键盘子集，未导出快捷序列与系统快捷方式。 |
| `gap-c-abi-clipboard` | clipboard | c_abi | C ABI 头文件未导出剪贴板发送函数。 |
| `gap-c-abi-pty` | shell | c_abi | C ABI 未导出 PTY 打开/写入/调整/关闭。 |
| `gap-c-abi-forward` | forward | c_abi | C ABI 未导出端口转发规则管理。 |
| `gap-c-abi-files-write` | files | c_abi | C ABI 仅导出目录列表，未导出 mkdir/rm/rename/push/pull。 |
| `gap-c-abi-power-privacy` | power | c_abi | C ABI 未导出电源、WoL 与隐私屏控制。 |
| `gap-c-abi-agent-hub` | agent-hub | c_abi | C ABI 未导出 Agent Hub / A2A / HITL / 审计链。 |
| `gap-js-sdk-non-agent` | connect | js | JS SDK 仅覆盖 Agent Hub 客户端与 `aether-hub` CLI。 |
| `gap-cli-interactive-input` | input | cli | CLI 仅有 `probe --test-pointer` / `--test-clipboard` 协议级自检，无通用输入注入/剪贴板读写子命令。 |
| `gap-cli-hitl-approval` | agent-hub | cli | CLI 无独立 HITL 审批决策子命令（走 FFI/应用 UI）。 |
| `gap-cli-multiwindow` | session | cli | CLI 为单目标会话，无命名多槽管理。 |
| `gap-uniffi-mux-transfer` | files | uniffi | 后台 mux 任务仅 CLI 与 Rust core 提供，UniFFI/C ABI/JS 未导出。 |
