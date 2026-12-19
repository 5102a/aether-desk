# AetherDesk OKR-M5-GAPS 缺口盘点与项目内实现报告

记录时间：2026-12-19（Asia/Shanghai）。工作区：`C:\Users\lc5102a\orca\workspaces\aether-desk\okr-perf-harness`，分支 `5102a/okr-perf-harness`，HEAD `1b5734ec87bc820f2216d40f36cb4f1a395292f9`。本报告记录在未提交工作树中对 OKR-M5 六个硬件 profile 的代码缺口盘点、项目内已实现能力、真实本地验证、仍属外部依赖的阻塞项，以及 `DuplicateOutput 0x80070057` 的排查结论。未 commit、未 push、未 merge。

> 结论先行：项目内可实现的测量/执行路径（资源采样、SSIM 可插拔采样、PingProbe 时钟校准与帧 ID/OWD 估算、协议级输入探针与 `--disable-os-input`、reconnect/soak 本地短时 smoke、结构化 blocked 资源清单、采集重启竞态修复）已实现并通过本地测试；6 个硬件 profile 仍因缺少双端真实硬件 runner、第二物理端点、隔离 WAN relay、受控弱网接口、硬件输入注入/光子捕获、解码帧导出/参考源等外部资源而输出结构化 `blocked`，`release_gate_eligible=false`，没有伪造任何硬件实测数据。

## 1. 盘点口径：代码未实现 vs 外部阻塞

| 能力 / Profile | 本轮前代码缺口 | 本轮项目内实现 | 仍属外部阻塞 |
| :--- | :--- | :--- | :--- |
| `lan-p2p-1080p60` | 双端真实硬件执行器、资源采样、逐帧探针未实现 | 资源采样器、时钟/帧探针、blocked 资源清单、schema/门禁边界 | 双端 self-hosted runner、第二物理端点、解码帧导出/参考源 |
| `wan-relay-1080p60` | relay 仅校验参数，无 relay 链路采集；无双端执行器 | relay 凭据环境变量校验、blocked 资源清单；本地双进程路径可复用探针 | 隔离 token 鉴权 relay（`AETHER_PROBE_URL`/`AETHER_PROBE_TOKEN`）、双端 runner/端点、解码帧导出/参考源 |
| `weak-net` | 无 netem/损伤网关控制、无固定 seed 注入实现、无重连/背压真实采样 | `--reconnect` 本地重连阶段与 `reconnect_ms`/`run_elapsed_ms`；资源趋势；blocked 资源清单 | 受控弱网接口（如 Linux `tc netem` 或独立损伤网关）、双端 runner/端点、解码帧导出/参考源 |
| `codec-resources` | 无 CPU/GPU/RSS 连续采样，无 SSIM 采样实现 | host/viewer CPU/WorkingSet 采样、`nvidia-smi` GPU 设备级采样、分位数/趋势；ffmpeg SSIM 可插拔实现与 blocked 路径 | 双端真实硬件 runner、解码帧导出（D3D11 纹理转 CPU 帧）与确定性参考源 |
| `input` | 无协议/硬件输入探针、无帧 ID/时间戳探针；host 无禁用 OS 注入开关 | 协议级 `PointerMoveDatagram` 探针（`--pointer`）、host `--disable-os-input` 与 `DeskAppConfig.disable_os_input`（CLI/config fail-safe OR，贯通 standalone/daemon/GUI 的 `HostSessionPolicy.allow_os_input_injection`，禁用时不创建 OS 注入器）、PingProbe 时钟校准、逐帧 ID/时间戳；明确 `hardware_injection_verified=false` | 硬件输入注入器、端到端帧 ID/显示/光子捕获装置、双端 runner/端点、解码帧导出/参考源 |
| `soak` | 无时长覆盖/重连/资源趋势路径；无长稳 smoke | `--duration`、`--reconnect`、资源采样首尾窗口趋势；本地短时 smoke/self-test（明确非硬件 measured） | 双端真实硬件 runner、第二物理端点、3600s 长稳环境、解码帧导出/参考源、硬件输入/光子捕获 |
| 通用 | `capture_duplicate_output` 未结构化；host 启动竞态可并发 DuplicateOutput | 结构化 `capture_duplicate_output`；`initial_capture_attempted`、`capture_transition_in_progress` 与 RAII `CaptureTransitionGuard` 串行化初始采集、`SelectDisplay`、DirectUpgrade、250ms retry 及 macOS 虚拟显示器切换，忙时保留 pending 并重试；并发/回归测试通过，历史两次修复后 smoke 无 DuplicateOutput | 无（本机可验证）；仍建议在干净隔离 runner 上复验 |

## 2. 已实现的项目内能力

### 2.1 资源连续采样

- `scripts/perf/resource-sampler.mjs`：启动 host/viewer 进程采样；Windows 经隐藏 PowerShell `scripts/perf/windows-resource-sampler.ps1` 读取 `CPU`/`WorkingSet64`；Unix 走 `ps -o pid=,pcpu=,rss=`；GPU 经 `nvidia-smi --loop-ms` 采样。
- 口径：`cpu_normalization="percent_of_all_logical_cpus"`；内存单位 MiB（Windows WorkingSet / Unix RSS）；GPU `scope="device_level_not_per_process"`。
- 汇总：`summarizeResourceSamples()`、`summarizeGpuSamples()`、`summarizeTrend()` 输出样本数、mean/min/max/p50/p95/p99、首尾窗口均值、delta、elapsed_span_ms。接入 `runner.mjs` 的 `measurements.resources` 与 `metrics.cpu_percent/rss_mb/gpu_percent`、`smoke_observations.resource_*`。
- 无样本时返回 `status="blocked"` 及原因，不填造数据。

### 2.2 SSIM 可插拔采样

- `scripts/perf/ssim.mjs`：自动找 `FFMPEG_PATH` 或 PATH 中的 `ffmpeg`；支持参考帧目录与采集帧目录按文件名配对，也支持显式 `pairs`；解析 ffmpeg `All:` SSIM 并汇总 mean/min/p50/p95/p99。
- `scripts/perf/ssim-check.mjs`：独立 CLI；`passed` exit `0`、`failed` exit `1`、`blocked` exit `2`。
- 无 ffmpeg、目录不存在、无匹配帧对时返回 structured `blocked`，带 `reason` 与 `required_resource`，不伪造 SSIM。当前 probe 的硬件解码器只暴露 D3D11 纹理，未导出 CPU 帧像素，因此默认 smoke 的 SSIM 如实为 `blocked`（`decoded_frame_export_and_reference_source`）。
- 已用本地 ffmpeg 验证：相同帧 SSIM=1（exit 0），黑帧 vs testsrc SSIM=0.235684（exit 1）。

### 2.3 OWD / 帧 ID / 时钟校准

- `apps/aether-viewer/src/probe.rs` 新增 `ClockCalibrationReport`、`FrameProbeReport`、`InputProbeReport`，以及解码帧时间记录 `DecodeTiming { frame_id, host_timestamp_us, decoded_at_us }`。
- 时钟方向修正为 `offset_us = host_clock - viewer_clock`（最小 RTT 中点法）；host 时间戳转 viewer 时钟使用 `host_timestamp_us - offset_us`。新增 `clock_offset_direction="host_clock_minus_viewer_clock"` 与 `owd_definition`，明确估算覆盖 encode + transport + decode，不是纯排队 OWD 或 capture-to-photon。
- 新增/修正测试：`clock_calibration_uses_min_rtt_midpoint_offset`、`clock_calibration_is_explicitly_uncalibrated_without_pings`、`frame_probe_computes_gaps_and_age_with_clock_offset`、`frame_probe_clock_offset_sign_is_not_inverted`、`frame_probe_reports_missing_clock_without_fabricating_age`（5 passed）。
- `runner.mjs` 不把 `frame_probe.owd_estimate_ms_*` 填入 `metrics.owd_queue_ms`，只保留在 `measurements.frame_probe` 并在 `notes` 说明口径；无 ping 时不编造帧龄。

### 2.4 输入探针与安全边界

- `apps/aether-host/src/main.rs` 增加 `--disable-os-input`；`crates/aether-core/src/app_config.rs` 持久化 `DeskAppConfig.disable_os_input`（旧配置缺省为 `false`）。CLI 与配置采用 fail-safe OR（任一为 `true` 即禁用），并贯通 standalone、daemon 与 GUI runtime 的 `HostSessionPolicy.allow_os_input_injection`。
- `crates/aether-core/src/desktop_session.rs` 仅在 `allow_os_input_injection=true` 时创建平台输入注入器；关闭时 `aether-host-input-disabled` 线程只排空输入通道，不构造 `InputInjector`，不执行系统快捷键，也不向本机桌面注入 OS 输入。
- 关闭 OS 注入时，host 仍接收/应答协议输入和 PingProbe；`--disable-os-input` 的禁用语义在任何 host 启动路径均不会回退为默认允许。
- smoke 固定以 `--disable-os-input` 启动 host；`--pointer` 仅发送协议级 `PointerMoveDatagram`，输出 `protocol_synthetic=true`、`hardware_injection_verified=false`、`latency_ms=null`，不冒充硬件输入延迟。

### 2.5 soak / 重连 / 本地双端 smoke

- `run-benchmark.mjs` / `runner.mjs` 新增 `--duration`、`--reconnect`、`--pointer`、`--resource-interval-ms`、`--ssim-reference-dir`、`--ssim-captured-dir`、`--ssim-threshold`。
- `--reconnect` 时 host 不传 `--once`，probe 增加 `run_elapsed_ms`；runner 写入 `reconnect_ms`、`reconnect_run_elapsed_ms` 与 `metrics.reconnect_recovery_ms`。
- 本地 `smoke` 始终 `status="smoke"`、`smoke_only=true`、`evidence.loopback_only=true`、`hardware_runner=false`、`release_gate_eligible=false`；可做短时 smoke/soak 自测，但不冒充硬件 `measured`。

### 2.6 Schema / 结构化阻塞 / 门禁

- `scripts/perf/schema.json`：`smoke_observations.required` 增加 `capture_duplicate_output`；新增 `measurements.blocked_resources`、`hardware_profile`、`resources`、`clock_calibration`、`frame_probe`、`input_probe`、`ssim`。
- 6 个硬件 profile 的 `measurements.blocked_resources` 均包含结构化 `{resource, responsible_party, unblock_condition}`；`check-gate` 仍严格拒绝 `blocked`/`smoke`，未放宽任何门禁条件。
- `scripts/tests/perf-harness.test.mjs` 增加 `capture_duplicate_output` 必填与结构化阻塞资源回归测试；当前 `19 tests / 19 pass / 0 fail`。

## 3. 真实验证命令与退出码

以下命令均在当前工作树真实执行；除特别注明外，工作目录为仓库根。

| 命令 | 退出码 | 实际结果 |
| :--- | ---: | :--- |
| `node --test scripts/tests/perf-harness.test.mjs` | 0 | `19 tests / 19 pass / 0 fail` |
| `cargo test --locked --offline -p aether-viewer probe::tests` | 0 | `5 passed`（时钟校准、帧探针、符号方向、无时钟不编造） |
| `cargo test --locked --offline -p aether-core desktop_session::tests::capture_restart_waits_for_initial_capture_attempt_to_finish` | 0 | `1 passed` |
| `cargo check --locked --offline -p aether-host -p aether-viewer -p aether-core` | 0 | 通过（`cargo fmt` 前执行；fmt 后已重测并通过 release build） |
| `cargo fmt` / `cargo fmt --check` | 0 / 0 | 格式化本次 Rust 改动并检查通过 |
| `git diff --check` | 0 | 无空白错误 |
| `$env:AETHER_GIT_SHA='1b5734e'; cargo build --release --locked --offline -p aether-host -p aether-viewer` | 0 | 重建成功（约 2m06s） |
| `node --check scripts/perf/{runner,run-benchmark,ssim,ssim-check,resource-sampler}.mjs` | 0 | 语法检查全部通过 |
| `python -B scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations` |
| `node packages/tokens/scripts/verify-tokens.mjs` | 0 | PASS |
| 6 个硬件 profile `run-benchmark.mjs --profile <name> --output artifacts/perf/m5-gaps-blocked/<name>.json --json` | 2（逐个） | 6/6 结构化 `blocked`，`schema_valid=true` |
| 6 个 blocked 结果 `check-gate.mjs artifacts/perf/m5-gaps-blocked/<name>.json --json` | 1（逐个） | 6/6 `schema_valid=true`、`release_gate_eligible=false` |
| `node scripts/perf/ssim-check.mjs` 相同帧 | 0 | `status=passed`、SSIM `1` |
| `node scripts/perf/ssim-check.mjs` 黑帧 vs testsrc | 1 | `status=failed`、SSIM `0.235684` |
| 最终 smoke（见下） | 0 | `status="smoke"`、186 帧、无 DuplicateOutput；`check-gate` exit 1、`release_gate_eligible=false` |
| 重复 smoke（见下） | 0 | `status="smoke"`、272 帧、无 DuplicateOutput；`check-gate` exit 1、`release_gate_eligible=false` |

### 3.1 OKR-M5-GAPS-FIX 两项缺陷复验（当前工作树）

以下命令在降低内存并发的 `CARGO_BUILD_JOBS=1` 下顺序执行；未运行新的真实硬件 smoke。

| 命令 | 退出码 | 实际结果 |
| :--- | ---: | :--- |
| `cargo test --locked --offline -p aether-core desktop_session::tests` | 0 | `13 passed; 0 failed`（含 `SelectDisplay` 串行化、并发 transition guard、初始采集等待回归测试） |
| `cargo test --locked --offline -p aether-core app_config::tests::disable_os_input_defaults_false_and_roundtrips_true` | 0 | `1 passed; 0 failed`（旧配置默认 `false`，`true` 可往返） |
| `cargo test --locked --offline -p aether-host` | 0 | `1 passed; 0 failed`（CLI/config 禁用注入策略） |
| `cargo test --locked --offline -p aether-desk-runtime` | 0 | `5 passed; 0 failed; 1 ignored`（GUI host 配置传递） |
| `cargo check --locked --offline -p aether-host -p aether-viewer -p aether-core -p aether-desk-runtime` | 0 | 编译检查通过 |
| `cargo fmt --all -- --check` | 0 | 格式检查通过 |
| `node --test scripts/tests/perf-harness.test.mjs` | 0 | `19 tests / 19 pass / 0 fail` |
| `python -B scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations` |
| `node packages/tokens/scripts/verify-tokens.mjs` | 0 | `PASS [verify-tokens] ... synchronized` |
| `git diff --check` | 0 | 无空白错误 |

6 个 blocked profile 的真实结果（产物位于 `.gitignore` 忽略的 `artifacts/perf/m5-gaps-blocked/`）：

| Profile | run exit | gate exit | `schema_valid` | `release_gate_eligible` | `blocked_resources` |
| :--- | ---: | ---: | :--- | :--- | :--- |
| `lan-p2p-1080p60` | 2 | 1 | true | false | `dual_endpoint_real_hardware_runner`, `decoded_frame_export_and_reference_source` |
| `wan-relay-1080p60` | 2 | 1 | true | false | `dual_endpoint_real_hardware_runner`, `isolated_token_authenticated_relay`, `decoded_frame_export_and_reference_source` |
| `weak-net` | 2 | 1 | true | false | `dual_endpoint_real_hardware_runner`, `controlled_network_impairment_interface`, `decoded_frame_export_and_reference_source` |
| `codec-resources` | 2 | 1 | true | false | `dual_endpoint_real_hardware_runner`, `decoded_frame_export_and_reference_source` |
| `input` | 2 | 1 | true | false | `dual_endpoint_real_hardware_runner`, `hardware_input_injector_and_frame_id_photon_capture`, `decoded_frame_export_and_reference_source` |
| `soak` | 2 | 1 | true | false | `dual_endpoint_real_hardware_runner`, `hardware_input_injector_and_frame_id_photon_capture`, `decoded_frame_export_and_reference_source` |

## 4. 最终真实 smoke 证据

### 4.1 最终 smoke（4s + reconnect + pointer）

命令：

```powershell
node scripts/perf/run-benchmark.mjs `
  --profile smoke `
  --viewer target/release/aether-viewer.exe `
  --host target/release/aether-host.exe `
  --duration 4 `
  --reconnect `
  --pointer `
  --output artifacts/perf/smoke-m5-gaps-final/result.json `
  --json
```

真实退出码 `0`；关键字段：

- `status="smoke"`、`smoke_only=true`、`release_gate_eligible=false`
- `decoded_frames=186`、`received_frames=186`、`decode_none=0`、`decode_errs=0`、`lost_frames=0`、`fec_recoveries=0`
- `probe_decoded_fps=46.48674`、`probe_rtt_ms=0.434`、`probe_path_mode=DirectP2p`
- `capture_backend="Windows DXGI -> D3D11 -> NVENC/MF"`、`capture_started=true`、`capture_stopped_after_start=false`、`capture_failed=false`、`capture_duplicate_output=false`
- `host.log` 中 `DuplicateOutput` 匹配数 `0`；采集流水线正常启动并完成两次连接阶段（约 12:00:00 与 12:00:06 UTC）
- `reconnect_ms=2`、`reconnect_run_elapsed_ms=6220`
- `clock_ping_samples=16`、`clock_offset_us=21`、`clock_calibrated=true`、`clock.best_rtt_ms=0.267`
- `frame_probe_samples=186`、`frame_age_ms_p50=8.094`、`frame_age_ms_p95=12.92125`、`frame_age_over_budget_ratio=0`
- `resource_sample_count=38`、`resource_status="ok"`、`gpu_sample_count=22`；`cpu_percent` 样本 36、`rss_mb` 样本 38、`gpu_percent` 样本 22
- `ssim_status="blocked"`、`ssim_sample_count=0`、`ssim_mean=null`（原因：未提供匹配参考/采集帧对，且 probe 未实现解码帧导出）
- `protocol_pointer_events=1`、`hardware_injection_verified=false`

`check-gate` 真实退出码 `1`，`schema_valid=true`、`release_gate_eligible=false`（smoke 被严格拒绝）。

### 4.2 重复 smoke（5s + reconnect + pointer + 250ms 采样）

命令：

```powershell
node scripts/perf/run-benchmark.mjs --profile smoke `
  --viewer target/release/aether-viewer.exe `
  --host target/release/aether-host.exe `
  --duration 5 --reconnect --pointer --resource-interval-ms 250 `
  --output artifacts/perf/smoke-m5-gaps-repeat/result.json --json
```

真实退出码 `0`：`decoded_frames=272`、`probe_decoded_fps=54.315353`、`capture_duplicate_output=false`、`host.log` 中 `DuplicateOutput 0x80070057` 匹配数 `0`、`reconnect_ms=3`、`clock_ping_samples=20`、`clock_offset_us=52`、`clock_calibrated=true`、`frame_probe_samples=272`、`frame_age_ms_p50=7.382`、`frame_age_ms_p95=14.338`、`resource_sample_count=72`、`gpu_sample_count=42`、`ssim_status="blocked"`。`check-gate` 退出码 `1`、`schema_valid=true`、`release_gate_eligible=false`。

## 5. DuplicateOutput 0x80070057 排查结论

### 5.1 根因

历史日志（`artifacts/perf/smoke-2026-12-19T10-06-29-233Z` 等）显示 host 启动后约 160–180ms 出现 `IDXGIOutput1::DuplicateOutput failed ... 0x80070057`，同时有 `capture_started` 与后续失败行，并非单纯的 RDP/锁定/无头环境导致。源码核查发现：

- `spawn_host_control_loop` 在同步 DXGI/NVENC 初始化完成前就已启动，以尽快响应 DirectUpgradeOffer。
- 旧逻辑在 DirectUpgrade 通知或 250ms retry 时仅检查 `stream_task_slot.is_none()`；初始采集尚未写入 slot 时 slot 也是 `None`，控制循环会误判采集未启动并并发启动第二条 capture pipeline。
- 两条 pipeline 对同一 DXGI output 并发调用 `IDXGIOutput1::DuplicateOutput`，第二条返回 `0x80070057`。

### 5.2 最小修复与回归

- `crates/aether-core/src/desktop_session.rs` 增加 `initial_capture_attempted: Arc<AtomicBool>` 与通知器；初始采集尝试在完成/决定延后并发布 slot 后以 Release 语义置 `true`。
- 新增 `capture_transition_in_progress: Arc<AtomicBool>` 与 RAII `CaptureTransitionGuard`：`try_begin_capture_transition` 以 `compare_exchange` 原子抢占唯一 transition；`CaptureTransitionGuard` 在正常返回、提前返回或取消时释放。`capture_restart_allowed(rt)` 要求初始采集已完成、没有 transition 进行中且 `stream_task_slot` 为空。
- `prepare_capture_restart(rt)` 等待初始采集发布后原子抢占 transition，停止并 drain 旧 capture pipeline，再把 guard 交给调用方；`start_capture_with_transition_guard` 在 guard 持有期间启动并发布新 pipeline 的 task/done/control 槽位，失败时清空槽位，guard 释放后其他路径才可进入。
- `SelectDisplay` 先记录 `pending_display_switch`，媒体门禁未开或 transition 正忙时保留 pending；可用时通过 `prepare_capture_restart` 原子串行化重建。DirectUpgrade 与 250ms retry 优先消费 pending display/virtual-display，否则通过 `acquire_capture_restart` 原子抢占，不再只依赖布尔预检。macOS `ViewerViewportResize` 的虚拟显示器请求同样保存 pending 并在媒体可用且 transition 空闲时重试。
- 回归测试：`capture_restart_waits_for_initial_capture_attempt_to_finish`、`capture_restart_waiter_unblocks_only_after_initial_attempt_publishes`、`select_display_style_restart_serializes_live_capture_ownership` 与 `capture_transition_guard_blocks_concurrent_restart_paths_until_dropped`（使用线程 Barrier 验证并发路径恰有一个获得 transition，guard 释放后恢复）。`cargo test --locked --offline -p aether-core desktop_session::tests` exit `0`（13 passed）。
- 历史两次真实 release smoke 的 `host.log` 均无 `DuplicateOutput`，`capture_duplicate_output=false`，采集流水线在首轮与重连轮均正常启动并发送首帧；本轮新增严格串行化后未重新执行真实 smoke，仍建议在干净隔离 runner 上复验。

### 5.3 环境边界

该问题在本机（Windows 11 + RTX 4090，当前会话可见桌面）此前已由代码修复消除，本轮进一步补齐 `SelectDisplay`/虚拟显示器路径的并发互斥；若未来在锁定/RDP/无头环境运行，仍应通过 `capture_duplicate_output`、`capture_started`、`capture_failed`、`capture_stopped_after_start` 与 `host.log` 记录真实结果，不把环境限制误判为产品成功。`--disable-os-input` 仅避免探针注入本机桌面输入，不改变采集后端行为。

## 6. 仍属外部依赖的缺失资源、责任方与解除条件

| 资源 | 责任方（建议） | 当前缺失证据 | 解除条件 |
| :--- | :--- | :--- | :--- |
| 双端 self-hosted runner | `infrastructure / release engineering` | 无 `[self-hosted, aether-perf-hardware]` runner；本机 `host_isolation="not-established"`、worktree dirty | 注册带 `aether-perf-hardware` 标签的隔离 runner，在干净 commit 上构建并运行 `--hardware-runner` |
| 第二物理端点 | `infrastructure / device lab` | 仅本机单端点，无 Host/Viewer 双设备与隔离网络 | 提供第二台真实终端（Windows/macOS/Linux，后续 Android/PICO）并完成双端配对 |
| 隔离 WAN Relay | `release engineering / infrastructure` | `AETHER_PROBE_URL`、`AETHER_PROBE_TOKEN` 未配置（不记录任何 secret 值） | 部署隔离的 token 鉴权 relay，在 CI Secrets/Environment 配置两个变量并执行 `wan-relay-1080p60` |
| 受控弱网接口 | `lab infrastructure` | 无 netem/独立损伤网关控制与固定 seed 实际注入 | 提供专用 `--network-interface`（如 Linux `tc netem`），固定 seed，支持 80ms RTT/15ms jitter/3% loss/0.5% burst 与重连/背压注入 |
| 硬件输入注入与帧 ID/光子捕获 | `device lab / QA` | 无硬件输入注入器、显示/光子时间戳捕获；当前仅协议级探针 `hardware_injection_verified=false` | 接入硬件输入注入器与帧 ID/光子相关性采集，提供 300+ 样本的 `input` profile |
| 解码帧导出与参考帧源 | `media/codec engineering` | 硬件解码仅暴露 D3D11 纹理，probe 无 CPU 可读帧导出；无确定性参考帧源 | 实现解码帧导出到 CPU 可读图像并准备参考帧目录，使用 `--ssim-reference-dir/--ssim-captured-dir` 实测 SSIM |
| PICO / Android 真机 | `device lab / QA` | 未接入真机串流基准与构建 | 提供真机设备与 SDK/测试环境，后续扩展硬件 runner 与 profile |
| 跨设备硬件时钟校准 | `device lab / QA` | 当前只有 PingProbe 最小 RTT 中点估算（假设对称路径与稳定壁钟），非硬件跨设备时钟校准 | 提供双端硬件时钟同步/校准装置或可审计的硬件时间戳方案，并在 `evidence.measured_clock.calibration` 记录误差上界 |

## 7. 未验证边界与后续

- 本轮所有 `smoke` 结果均为本机 loopback 诊断：`evidence.hardware_runner=false`、`evidence.loopback_only=true`、`environment.host_isolation="not-established"`、`provenance.dirty=true`、`release_gate_eligible=false`。不能据此声称任何硬件 KR 达标或发布门禁通过。
- 6 个硬件 profile 均未在双端真实硬件上执行，仍为 `blocked`（exit `2`）；`check-gate` 均 exit `1`、`release_gate_eligible=false`。
- 未实现/未验证：真实双端硬件执行器、relay 性能采集、netem/损伤控制与固定 seed 真实注入、硬件输入注入/光子捕获、D3D11 解码帧 CPU 导出、硬件跨设备时钟校准、PICO/Android 真机、3600s 双端 soak；本轮未执行真实 OS 输入注入硬件验证，也未重新执行真实 `DuplicateOutput` 真机 smoke。macOS 虚拟显示器分支未在本机 Windows 编译/运行验证。
- 当前工作树为独占写入的未提交改动（含 M1 既有未提交交付与本轮 OKR-M5-GAPS 修改），未 commit/push/merge；`artifacts/perf/` 与 `target/` 被 `.gitignore` 忽略。
- 模型回执：configured `deepseek-v4.1-flash` / effort `high`；runtime 未单独核实，不编造。
