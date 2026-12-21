# AetherDesk 串流性能基准 Harness（v1 + OKR-M5-GAPS）

本文件定义 **AetherDesk OKR-M1/M5** 串流性能基准 Harness、结果 JSON 契约（`schema.json`）、发布门禁红线与 Nightly CI 脚手架。该 Harness 是 KR 3.2（可量化串流基准压测与跨端自动回归门禁）及 KR 2.1–2.4（端到端延迟/OWD 排队/帧龄、弱网丢帧/背压/重连、编解码与资源、输入跟手度）的统一入口。

配套文档：历史基线与 item 55/61 复核证据见 [`docs/PERF_BASELINE_M5.md`](PERF_BASELINE_M5.md)；本轮 6 个硬件 profile 的代码缺口盘点、已实现能力、外部阻塞与 DuplicateOutput 排查见 [`docs/PERF_GAPS_M5.md`](PERF_GAPS_M5.md)。

> [!IMPORTANT]
> 本仓库目前尚未配置 `self-hosted` + `aether-perf-hardware` 真机双端 Runner。Harness **严禁伪造任何性能数据**，所有缺少真机/双端/隔离中继/弱网控制器/输入注入器的 profile 必须输出结构化 `blocked` 或 `unavailable` 并以非零退出码（`2`）结束。`smoke` 只用于本机回环真实二进制诊断，永远是 `smoke_only=true`、`release_gate_eligible=false`。

## 1. 目录与入口

| 路径 | 职责 |
| :--- | :--- |
| `scripts/perf/run-benchmark.mjs` | 统一 CLI 入口，支持全部 7 个 profile、`--validate-only`、`--json`、`--output` |
| `scripts/perf/run-unattended.mjs` | 真机无人值守编排 CLI：前置检查 → 逐硬件 profile 执行（30 次重复、8h soak 分段/续跑）→ 证据包与 manifest 校验 |
| `scripts/perf/unattended.mjs` | 无人值守编排库：参数解析、计划指纹、Pixel/relay/磁盘/主机采样器前置检查、checkpoint 续跑、门禁重算、证据摘要与 manifest |
| `scripts/perf/simulated-weak-net.mjs` | 模拟弱网 plan-only 生成器（显式标注「模拟弱网」；不执行网络命令，不计入真实硬件/8h soak） |
| `docs/DEVICE_ONBOARDING.md` | 真机接入检查清单：Pixel/PICO/iOS 只读就绪命令、`INSTALL_FAILED_UPDATE_INCOMPATIBLE` 处置选项、205 组合归类 |
| `scripts/perf/runner.mjs` | 执行器入口：本地回环 `smoke` 复用 `aether-host` + `aether-viewer probe --json`；硬件 profile 交给 `scripts/perf/hardware-executor.mjs` 的真实双端执行路径，缺少前提时输出 `blocked` 及结构化 `measurements.blocked_resources` |
| `scripts/perf/hardware-executor.mjs` | 真实硬件执行器（`aetherdesk.perf-hardware-trace/v1`）：前置判定 → 真实 `aether-viewer probe <target>`（绝不 `--loopback`）warmup/measure 两阶段 → `probe.json`/`probe.log`/`trace.json` 与资源采样 → 门禁如实重算 |
| `scripts/perf/lib.mjs` | 参数解析、分位数/趋势统计、Git/硬件指纹采集、Schema 子集校验、`evaluateReleaseGate` 红线逻辑 |
| `scripts/perf/check-gate.mjs` | 独立门禁校验 CLI：校验结果 JSON 契约与 `release_gate_eligible`，仅真实硬件 `measured` 返回 `0` |
| `scripts/perf/resource-sampler.mjs` | host/viewer 进程 CPU、WorkingSet/RSS 连续采样与 GPU（`nvidia-smi`）设备级采样；输出样本数、均值、p50/p95/p99、首尾窗口趋势 |
| `scripts/perf/windows-resource-sampler.ps1` | Windows 隐藏 PowerShell 采样器：按 PID 连续读取 `CPU`/`WorkingSet64`，不弹控制台窗口 |
| `scripts/perf/ssim.mjs` | 可插拔 SSIM 采样：按文件名配对参考帧/采集帧，调用 ffmpeg `ssim` 并解析 `All:` 指标；缺工具/缺帧时返回 structured `blocked` |
| `scripts/perf/ssim-check.mjs` | SSIM 独立验证 CLI：`passed=0`、`failed=1`、`blocked=2` |
| `scripts/perf/profiles.json` | 7 个标准 profile 的分辨率、帧率、时长、预热、最小样本数与网络默认参数 |
| `scripts/perf/schema.json` | 结果契约 JSON Schema（Draft 2020-12，`schema_version: 1`） |
| `scripts/tests/perf-harness.test.mjs` | `node:test` 确定性单测与 CLI/门禁/敏感信息脱敏/资源趋势/SSIM/结构化阻塞回归测试 |
| `.github/workflows/perf-nightly.yml` | 独立 Nightly + 手动触发 CI 脚手架（仅 `perf-harness-checks` 合约与确定性测试；不修改 `ci.yml` 必需检查） |
| `.github/workflows/perf-hardware.yml` | 手动触发的真机硬件基准（`workflow_dispatch` only，需 `[self-hosted, aether-perf-hardware]` runner） |

在 `package.json` 已提供快捷命令：

```sh
pnpm perf:validate   # 校验 schema、profiles 与门禁自检
pnpm perf:smoke      # 运行本机回环真实可执行 smoke（不可用于发布门禁）
pnpm perf:test       # 运行确定性 Harness 测试
```

## 2. 探测入口与核心改动映射

Harness 复用仓库现有入口，并在 OKR-M5-GAPS 中对核心探测做了最小、向后兼容的扩展（工作树未提交）：

- **回环与桌面端到端探测**：复用 `apps/aether-viewer/src/probe.rs`（`aether-viewer probe <TARGET> --loopback ... --json`）与 `aether-host --loopback`。`probe.rs` 新增 `clock_calibration`、`frame_probe`、`input_probe` 字段，并新增帧 ID/时间戳解码记录与 PingProbe 时钟校准。
- **隔离中继探测（WAN Relay）**：复用 `crates/aether-transport/examples/relay_probe.rs`，通过环境变量 `AETHER_PROBE_URL` 与 `AETHER_PROBE_TOKEN`（或 `--relay-token-env <VAR>`）传入凭据，禁止通过命令行参数传递 token。
- **Host 协议级输入探针**：`apps/aether-host/src/main.rs` 增加 `--disable-os-input`；`crates/aether-core/src/app_config.rs` 持久化 `DeskAppConfig.disable_os_input`（旧配置默认 `false`），CLI 与配置按 fail-safe OR 合并，并贯通 standalone、daemon 与 GUI runtime 的 `HostSessionPolicy.allow_os_input_injection`。`crates/aether-desk-runtime/src/backend.rs` 根据 `AppConfig.disable_os_input` 传递策略；关闭时不创建平台输入注入器，但继续接收/应答协议输入与 PingProbe。
- **采集重启竞态修复**：`crates/aether-core/src/desktop_session.rs` 的 `DisplaySwitchRuntime` 增加 `initial_capture_attempted`、`capture_transition_in_progress` 与 RAII `CaptureTransitionGuard`；`capture_restart_allowed()` 同时检查初始采集已完成、无 transition 进行中且 `stream_task_slot` 为空。`SelectDisplay`、DirectUpgrade、250ms retry 与 macOS 虚拟显示器路径统一通过 `prepare_capture_restart` / `acquire_capture_restart` 原子抢占 transition，忙时保留 pending 并在后续通知或 retry 重试，修复并发 `IDXGIOutput1::DuplicateOutput 0x80070057`。
- **双机开发验收脚本**：`scripts/dual-dev-test.ps1` 保持不变，供后续真机双端 runner 编排参考。

## 3. 测量方法与口径

- **单调时钟窗口**：每次运行记录 `timestamp.utc`（ISO-8601）以及 `monotonic_start_ns` / `monotonic_end_ns`（Node `performance.now()` 换算纳秒）。真机 runner 应同时上报硬件单调时钟源 `evidence.measured_clock`。
- **资源采样**：默认每 `500ms`（`--resource-interval-ms`，范围 50–60000ms）采样 host/viewer 进程。CPU 口径为 `percent_of_all_logical_cpus`（全部逻辑 CPU 百分比），内存为 Windows `WorkingSet64`（MiB）或 Unix `RSS`（MiB）。GPU 通过 `nvidia-smi` 采样，`scope: "device_level_not_per_process"`，不是单进程 GPU 占比。`measurements.resources` 包含逐样本数组、`summary`（sample_count/mean/min/max/p50/p95/p99）和 `trend`（首尾窗口均值、delta、elapsed_span_ms）。`metrics.cpu_percent/rss_mb/gpu_percent` 汇总为分位数指标；`smoke_observations.resource_sample_count/resource_status/gpu_sample_count` 给出摘要。无样本时 `resources.status="blocked"`，不填造数值。
- **SSIM 采样**：`scripts/perf/ssim.mjs` 自动寻找 `FFMPEG_PATH` 或 PATH 中的 `ffmpeg`。当传入 `--ssim-reference-dir` 与 `--ssim-captured-dir` 时按相同文件名配对图片（`.png/.jpg/.jpeg/.bmp/.webp/.tif/.tiff`），逐对调用 ffmpeg `[0:v][1:v]ssim`，取 `All:` 值计算均值/最小值/分位数；`passed` 要求 `sample_count>0`、无错误、`mean >= threshold` 且 `min >= threshold`。无 ffmpeg、无目录、无匹配帧对时返回 `{status:"blocked", reason, required_resource, sample_count:0}`；当前硬件解码器只暴露 D3D11 纹理、probe 未导出 CPU 可读解码帧，因此默认 smoke 的 SSIM 为 `blocked`（`required_resource="decoded_frame_export_and_reference_source"` 或 `ffmpeg`），不会伪造 SSIM 通过。
- **OWD / 帧 ID / 时钟校准**：`aether-viewer probe` 每 250ms 发 PingProbe，以最小 RTT 往返的中点估算 `offset_us = host_clock - viewer_clock`；把 host 编码时间戳转换到 viewer 时钟时使用 `host_timestamp_us - offset_us`。逐帧记录 `frame_id`、host 编码时间戳与 viewer 解码完成时间，输出 `clock_calibration` 与 `frame_probe`（sample_count、首末 frame ID、帧间隔 p50/p95、`owd_estimate_ms_p50/p95`、`frame_age_ms_p50/p95`、`frame_age_over_budget_ratio`）。该估算覆盖 encode + transport + decode，**不是纯排队 OWD，也不是 capture-to-photon/显示扫描完成时间**；`runner.mjs` 因此不把 `owd_estimate_ms_*` 写入 `metrics.owd_queue_ms`，只在 `measurements.frame_probe` 与 `notes` 中保留明确口径。无 ping 时 `clock_calibration.calibrated=false`，不编造帧龄。
- **回环 RTT ≠ 端到端延迟**：`smoke` 的 `metrics.latency_ms` 与 `metrics.fps` 来自 `aether-viewer probe --json` 的单次聚合读数（`sample_count: 1`），不能当作 145 帧的延迟分位数样本，也不能代表采集到光子的端到端延迟或 OWD 排队延迟。
- **协议级输入探针**：`--pointer` 触发 viewer 协议级 `PointerMoveDatagram` 合成事件；host 以 `--disable-os-input` 运行，不创建 OS 输入注入器。输出 `input_probe: {pointer_events_sent, cursor_updates, protocol_synthetic:true, hardware_injection_verified:false, latency_ms:null}`，`hardware_injection_verified` 明确为 `false`；不把 `cursor_updates` 当作硬件输入延迟。
- **分位数与样本数**：所有关键数值指标均以 `{ value, unit, sample_count, mean, min, max, p50, p95, p99 }` 记录。发布门禁强制检查样本数是否达到 profile 的 `minimum_measured_samples`。
- **画质不变量**：`metrics.quality_invariant` 记录 SSIM、阈值（默认 `0.97`）、是否通过及样本数。

## 4. Profile 定义

| Profile | 运行模式 | 默认时长/预热 | 最小样本数 | 目标视频 | 额外前置条件 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `smoke` | `single-machine-smoke` | 3s / 1s | 1 | 3840x2160@60 | 本机已安装或通过 `--viewer`/`--host` 指定二进制；**永远不可进发布门禁** |
| `lan-p2p-1080p60` | `dual-endpoint-lan` | 60s / 5s | 3000 | 1920x1080@60 | 双真实终端、隔离环境、`--hardware-runner` |
| `wan-relay-1080p60` | `dual-endpoint-wan-relay` | 60s / 5s | 3000 | 1920x1080@60 | 双真实终端、隔离中继 `--relay-url` + token 环境变量 |
| `weak-net` | `dual-endpoint-controlled-impairment` | 120s / 10s | 6000 | 1920x1080@60 | 受控弱网接口 `--network-interface`、seed、默认 RTT 80ms / 抖动 15ms / 丢包 3% / 突发 0.5% |
| `codec-resources` | `dual-endpoint-codec-matrix` | 60s / 5s | 3000 | 1920x1080@60 (`matrix`) | 双真实终端与 CPU/GPU/RSS 采样、画质不变量 |
| `input` | `dual-endpoint-input-latency` | 60s / 5s | 300 | 1920x1080@60 | 硬件输入注入器与帧 ID 捕获 |
| `soak` | `dual-endpoint-soak` | 3600s / 30s | 180000 | 1920x1080@60 | 长稳双真实终端、重连/热漂移/内存增长观测 |

## 5. 结果 Schema 与状态语义

结果 JSON 遵循 `scripts/perf/schema.json`（`schema_version: 1`），每次输出绑定于：

- `provenance`：`commit`（40 位 SHA）、`branch`、`dirty`、`tool`
- `environment`：`os`、`os_version`、`cpu`、`logical_cpus`、`memory_total_mb`、`arch`、`gpu`、`gpu_driver`、`gpu_memory_mb`、`host_isolation`
- `codec`：`encoder`、`decoder`、`negotiated_codec`、`chroma`、`bit_depth`、`target`
- `network`：`name`、`loopback_only`、`injected`、`seed`、`rtt_ms`、`jitter_ms`、`loss_pct`、`burst_pct`
- `evidence`：`hardware_runner`、`loopback_only`、`synthetic`、`mock`、`binary`、`binary_version`、`binary_git_sha`、`measured_clock`
- `metrics`：`latency_ms`、`owd_queue_ms`、`frame_age_ms`、`fps`、`cpu_percent`、`gpu_percent`、`rss_mb`、`input_latency_ms`、`frame_age_over_budget_ratio`、`dropped_frame_ratio`、`reconnect_recovery_ms`、`quality_invariant`
- `measurements`：`blocked_resources`（每项含 `resource`/`responsible_party`/`unblock_condition`）、`hardware_profile`、`resources`、`clock_calibration`、`frame_probe`、`input_probe`、`ssim`
- `smoke_observations`（仅 `smoke`/`unavailable` 的 `smoke` 执行会填充）：`host_started`、`viewer_connected`、`capture_backend`、`capture_started`、`capture_stopped_after_start`、`capture_failed`、`capture_duplicate_output`、`decoded_frames`、`received_frames`、`decode_none`、`decode_errs`、`dgram_frames`、`uni_frames`、`lost_frames`、`fec_recoveries`、`probe_pass`、`probe_failures`、`probe_rtt_ms`、`probe_path_mode`、`probe_video_width`、`probe_video_height`、`probe_decoded_fps`、`probe_codec`、`probe_chroma`、`probe_bit_depth`、`wall_elapsed_ms`、`image_hash`、`reconnect_ms`、`reconnect_run_elapsed_ms`、`input_samples`、`clock_ping_samples`、`clock_offset_us`、`clock_calibrated`、`frame_probe_samples`、`frame_age_ms_p50`、`frame_age_ms_p95`、`resource_sample_count`、`resource_status`、`gpu_sample_count`、`ssim_status`、`ssim_sample_count`、`ssim_mean`、`protocol_pointer_events`、`hardware_injection_verified`

状态枚举严格区分：

- `measured`：真实硬件、非回环、非 mock、非 synthetic、隔离环境、完整校准与样本数达标。
- `smoke`：本机回环真实二进制冒烟通过（仅作连通与观测，绝不可用于发布门禁）。
- `blocked`：缺少双端/硬件 runner/中继/弱网接口/输入注入器等前提（含 `blocked_when_unavailable=true` 的硬件 profile 缺少 viewer 二进制），或真实 probe 失败（CLI 退出 `2` 或 `1`）。
- `unavailable`：`blocked_when_unavailable=false` 的 `smoke` profile 在当前机器缺少可执行二进制（CLI 退出 `2`）。

## 6. 发布门禁红线（不可放水）

`evaluateReleaseGate()` 与 `scripts/perf/check-gate.mjs` 在以下任一条件不满足时强制拒绝（`release_gate_eligible: false`，退出码 `1`）：

1. `status === "measured"`，`profile.name` 为非 `smoke` 的已定义 profile（属于 `profiles.json`），且 `smoke_only === false`。
2. `evidence.mock === false`、`evidence.loopback_only === false`、`evidence.synthetic === false`、`evidence.hardware_runner === true`、`network.loopback_only === false`。
3. `environment.host_isolation === "isolated"` 且 `provenance.dirty === false`。
4. `notes` 为空数组，且存在原始采样对象 `measurements`。
5. `checks.probe_pass === true`、`checks.probe_exit_code === 0`、`checks.probe_failures` 为空。
6. `provenance.commit` 为 40 位 SHA，且 `evidence.binary_git_sha` 与其前缀一致。
7. `timestamp.monotonic_start_ns` 与 `timestamp.monotonic_end_ns` 均为整数且 `end >= start`。
8. 全部核心指标样本数 `>= policy.minimum_measured_samples` 且 `value/p50/p95/p99` 非空；启用 `reconnect` 时须有重连恢复分位数；启用 `pointer` 时须有完整输入延迟分位数。
9. `quality_invariant.passed === true` 且 `ssim >= threshold`。

门禁逻辑未因 OKR-M5-GAPS 放宽任何一条；新增采样只增加证据，不改变 `smoke`/`blocked` 的拒绝路径。

## 7. Artifacts 与 `.gitignore`

未传 `--output` 时，本地运行结果与日志写入 `artifacts/perf/<profile>-<timestamp>/`；传入 `--output <file>` 时，所有同次运行的 JSON 与日志（`host.log`、`probe.log`、`probe.json`）写入该文件所在目录，不再创建或改动仓库的 `artifacts/perf/`。为避免提交本地日志和主机路径，`.gitignore` 已忽略 `/artifacts/perf/`；`result.json` 内的仓库内产物路径会归一化为相对路径，仓库外输出保持绝对路径。

### 7.1 smoke 采集状态口径与日志刷写

- `capture_started` 只按 host 日志中是否出现真实采集启动行（`screen capture pipeline started` / `started live hardware capture stream`）判定，不再因为后续失败而回写为 `false`。
- `capture_stopped_after_start` 表示“启动后失败/中断”：即同时出现启动行与 `capture pipeline failed to start` / `could not start live capture pipeline` 失败行。该字段为 `true` 只说明已启动后失败，**不代表正常采集或无错误**。
- `capture_failed` 表示“未启动即失败”：即出现失败行但日志中没有采集启动行。
- `capture_duplicate_output` 为 `true` 当且仅当 `host.log` 出现 `DuplicateOutput 0x80070057`；正常修复后的 smoke 应为 `false`。
- 无论成功返回还是早退路径（地址文件未就绪、缺失 `endpoint_id/direct_addr`、探测失败），runner 都先终止/等待 `aether-host` 退出并排空 stdout/stderr，再写入 `host.log` 并以最终日志重新提取上述捕获状态。若进程未能在超时内关闭，则结果降级为 `blocked` 并记录 `aether-host did not close before host.log flush timeout`，不会把未刷新日志当作成功采集。
- harness 自测使用系统临时目录作为输出并在调用前后断言仓库 `artifacts/perf/` 条目不变；`node --test` 不会在仓库目录创建 smoke 目录。

## 8. 本地可执行路径、soak 与诊断开关

`smoke` 是本地双进程可复现验证路径：

- 启动 `aether-host --loopback` 与 `aether-viewer probe --loopback` 两个真实进程；默认 `--once`，使用 `--reconnect` 时 host 保持监听以支持 viewer 断开重连阶段。
- `--duration <seconds>` 可覆盖时长（本地短时 smoke/soak self-test；`smoke` 仍为 `smoke_only=true`、`release_gate_eligible=false`，不是硬件 `measured`）。
- `--reconnect` 让 viewer 在首轮结束后重连并报告 `reconnect.reconnect_ms`、`frames_after_reconnect`、`run_elapsed_ms`；runner 写入 `smoke_observations.reconnect_ms`、`reconnect_run_elapsed_ms` 与 `metrics.reconnect_recovery_ms`（单样本）。
- `--pointer` 触发协议级 pointer 探针；host 固定加 `--disable-os-input`，不会向本机桌面注入 OS 输入。
- `--resource-interval-ms`、`--ssim-reference-dir`、`--ssim-captured-dir`、`--ssim-threshold` 控制资源采样与 SSIM 诊断。
- soak 长稳在硬件 profile 中仍为 `blocked`（需双端真实硬件）；本地可用 `smoke --duration <N> --reconnect` 对采样/重连/趋势路径做短时 smoke/self-test，但不能替代 3600s 双端 soak 或发布门禁。

### 8.1 真实硬件执行路径（`scripts/perf/hardware-executor.mjs`）

硬件 profile 不再无条件 `blocked`：`run-benchmark.mjs --hardware-runner` 在全部真实前置就绪时**真正执行**并写出 `result.json`、原始 probe、trace 与日志；任一前置缺失仍输出结构化 `blocked`/`unavailable` 并以 exit `2` 结束，绝不使用 smoke/loopback/模拟结果顶替，也绝不 fake-pass。

- **前置判定（`evaluateHardwarePrerequisites`，结构化 blocker code）**：`hardware_runner_flag_missing`、`loopback_only_requested`、`synthetic_requested`、`target_endpoint_missing`（必须 `--target <endpoint-id>` 或 `AETHER_PERF_TARGET` 指向真实远端 endpoint）、`host_isolation_not_declared`（必须 `--host-isolation isolated`，harness 从不隐式断言隔离）、`relay_url_missing`、`relay_token_missing`、`impairment_interface_missing`、`impairment_controller_unavailable`（真实 `tc netem` 仅 Linux）、`input_injector_missing`/`input_injector_unavailable`（`AETHER_PERF_INPUT_INJECTOR`，契约 `aetherdesk.perf-input-injector/v1`）、`viewer_binary_missing`。
- **真实执行**：`warmup` 与 `measure` 两阶段均调用真实 `aether-viewer probe <target> --duration N --timeout N [--direct-addr …] [--key-file …] [--test-audio|--test-reconnect|--test-pointer|--test-display-switch] --json`，**永不传 `--loopback`**；产物为 `probe.log`、`probe.json`、`warmup-probe.json`、`trace.json`（`schema: aetherdesk.perf-hardware-trace/v1`，记录每阶段命令、退出码、超时、impairment 与 notes）。资源采样覆盖 viewer 进程，可选 `--adb`/`--second-endpoint-serial` 采样第二端进程（`adb shell pidof` + `top -b -n 1 -p`，口径 `android_top_percent_of_single_core`）。
- **中继 token 不进 argv**：viewer 只从 `APPDATA`/`HOME`/`XDG_CONFIG_HOME` 解析配置目录，因此执行器写入一次性隔离配置目录（含最小 `app-config.json`），finally 删除；命令行只传 `--relay-url`/`--relay-token-env` 的变量名，token 值不落日志、trace 与 result。
- **弱网**：`tc qdisc replace dev <iface> root netem delay <rtt/2>ms [<jitter>ms distribution normal] [loss <loss>%]` + `tc qdisc show dev <iface>` 校验，失败即 `blocked`（exit `2`），finally 还原；`burst_pct` 仅记录不模拟。
- **状态与退出码**：前置缺失 → `blocked`（硬件 profile 的 `blocked_when_unavailable=true`，viewer 二进制缺失也归为 `blocked` 并记录 `viewer_binary_missing`）+ exit `2`；`smoke`（`blocked_when_unavailable=false`）缺 viewer/host 二进制仍为 `unavailable`；netem apply/verify 失败 → `blocked` + exit `2`；warmup 失败或 measure probe 失败/超时/无 JSON → `blocked` + exit `1`；probe `pass` 且 `decoded_frames>0` 且 exit `0` 且未超时 → `status="measured"` + exit `0`。
- **ready ≠ 门禁合格**：真实执行只保证结果来自真实远端 probe；`evaluateReleaseGate()` 仍如实重算，样本数、SSIM、硬件输入延迟、OWD 等缺口会返回 `eligible=false` 并写明原因。协议级 pointer 探针（`protocol_synthetic`）不会被当作硬件输入延迟；`frame_age_ms` 的口径（host 编码时间戳→viewer 解码时间戳，ping offset 校准，非纯排队 OWD、非 capture-to-photon）写入 `notes`。
- **Pixel 角色边界**：Android 端没有 headless probe/benchmark CLI；执行器让本机 viewer 连接真实远端 host endpoint，Pixel 仅通过 ADB 就绪判定（在线/型号/包已安装）与可选进程采样参与，本仓库不声称已在 Pixel 上实测任何硬件指标。

## 9. 真机 / 弱网 Runner 前置条件与 CI 状态

- **CI 脚手架**：
  - `.github/workflows/perf-nightly.yml`（`schedule` 每日 02:00 CST + `workflow_dispatch`）：仅含 `perf-harness-checks`（`ubuntu-24.04`），执行 `perf-harness.test.mjs`、`--validate-only`（全 7 profile）和 `scripts/verify.py --static-only`。
  - `.github/workflows/perf-hardware.yml`（仅 `workflow_dispatch`）：含 `perf-hardware-benchmark`（`[self-hosted, aether-perf-hardware]`），**当前尚未配置对应 Runner 与 Secrets**，不得跳过或伪造通过。
- **2026-12-20 根因与处置**：`Perf Nightly (Scaffold)` 定时 run `50537044090`（`schedule` 触发，UTC 2026-12-19T20:39:19Z）中，`perf-harness-checks` 已成功完成（20:39:22Z–20:39:35Z），但 `perf-hardware-benchmark` 因仓库 Actions runners `total_count=0`、没有 `[self-hosted, aether-perf-hardware]` runner 而一直 `queued`，导致整个 run 状态停在 `queued` 且无 conclusion。处置：把硬件 job 拆到手动触发的 `perf-hardware.yml`，定时 `perf-nightly.yml` 只保留 ubuntu 合约测试 job，因此后续定时 run 能真正跑完并给出结论；硬件 job 保持无 runner 时不出 `success`（手动触发无匹配 runner 时仍为 `queued`），不 skip、不 fake-pass。
- **已知限制**：`perf-hardware.yml` 在 runner 与 `AETHER_PROBE_URL` / `AETHER_PROBE_TOKEN` Secrets 配置并验证前不设 `schedule`；旧 run `50537044090` 仍保持 `queued` 历史状态，需人工取消或等待 GitHub 清理。Runner 配置完成后可为 `perf-hardware.yml` 增加定时触发并核对 `perf-nightly.yml` 的定时 run 结论。
- **人工配置清单**：
  1. 准备隔离的 Windows / macOS / Linux（以及后续 Android / PICO）双端硬件机器并打标 `self-hosted`、`aether-perf-hardware`；各设备只读就绪判定与签名/安装边界见 [`docs/DEVICE_ONBOARDING.md`](DEVICE_ONBOARDING.md)。
  2. 为 `wan-relay-1080p60` 部署隔离的带鉴权中继，在仓库 Secrets/Environment 中配置 `AETHER_PROBE_URL` 与 `AETHER_PROBE_TOKEN`。
  3. 为 `weak-net` 准备可控网络损伤接口（如 Linux `tc netem` 或独立损伤网关）并固定随机种子。
  4. 为 `input` 准备硬件/低开销输入注入器与端到端帧 ID/光子捕获装置。
  5. 为 SSIM 准备 CPU 可读解码帧导出与确定性参考帧源（当前 D3D11 硬件解码路径不暴露 CPU 帧像素）。
  6. 编译与目标 commit 精确匹配的 `aether-viewer` / `aether-host` 二进制，在干净（dirty=false）且隔离（host_isolation=isolated）的 runner 上执行。

## 10. 当前实测与未实测边界

- **已验证（本地）**：
  - `scripts/perf/` 全部 CLI、schema 校验、门禁拒绝逻辑与 `scripts/tests/perf-harness.test.mjs` 确定性测试。
  - 本机回环 `smoke` 可真实拉起已构建的 `aether-host.exe` + `aether-viewer.exe probe --loopback --json` 并输出 `status: "smoke"`；真实 release 二进制 smoke 已验证资源采样、时钟校准、帧探针、重连、协议 pointer 与无 `DuplicateOutput`。
  - `ssim-check.mjs` 已用相同帧（SSIM=1，exit 0）与不同帧（SSIM=0.235684，exit 1）验证可插拔实现；默认 smoke 因无解码帧导出返回 structured `blocked`。
- **未实测（待配置真机 Runner）**：
  - `lan-p2p-1080p60`、`wan-relay-1080p60`、`weak-net`、`codec-resources`、`input`、`soak` 的真实执行路径已实现（见 8.1），但本机无真机双端/隔离中继/受控弱网接口/硬件输入注入器，**本轮未在任何真实双端硬件上执行**；缺少前提时仍输出 `blocked`（exit `2`）并携带结构化 `measurements.blocked_resources` 与 `measurements.prerequisite_blockers`。执行器的 ready 路径仅由 `scripts/tests/perf-harness.test.mjs` 以注入 fake 依赖（fake probe/sampler/tc/ssim）验证，**不代表真机实测**。
  - Android / PICO 真机串流基准、端到端采集到光子延迟、硬件跨设备时钟校准、真实硬件输入注入延迟与 3600s 长稳均尚未接入/实测。
  - 当前 `smoke` 仍是 loopback + 本机单进程双角色，不满足 `measured` 的 `hardware_runner=true`、`host_isolation="isolated"`、`provenance.dirty=false` 等红线，不能作为发布门禁证据。
  - 无人值守编排 `run-unattended.mjs` 的前置检查、分段续跑、断点保护、证据包与弱网计划已由 `scripts/tests/perf-harness.test.mjs` 以注入假依赖（fake adb / tcp / statfs / sampler）验证；尚未在真实 Pixel、真实 relay、真实 8h 双端环境或真实 `tc netem` 上执行。

## 11. 无人值守硬件编排（OKR-G3 / item 108）

入口：`scripts/perf/run-unattended.mjs`（库：`scripts/perf/unattended.mjs`）。该层只负责**外层编排与证据完整性**，不修改 `runner.mjs` / `run-benchmark.mjs` 的既有 blocked/smoke 语义与门禁红线。

```sh
# 只读前置检查（写 preflight.json + MANIFEST.json；不创建 checkpoint/runs，不启动任何单元）
node scripts/perf/run-unattended.mjs \
  --profile lan-p2p-1080p60 --repeats 1 --soak-seconds 60 --soak-segment-seconds 60 \
  --output-dir artifacts/perf/unattended-preflight --preflight-only --json

# 逐硬件 profile 执行（默认 30 次重复；soak 默认 8h = 16×1800s 分段）
node scripts/perf/run-unattended.mjs --profile all-hardware --output-dir artifacts/perf/unattended-run

# 中断后用同一 output-dir 续跑（只重跑未完成/被中断单元）
node scripts/perf/run-unattended.mjs --profile all-hardware --output-dir artifacts/perf/unattended-run --resume

# 校验证据包 manifest（exit 0 完整；exit 1 缺失/篡改/未列文件）
node scripts/perf/run-unattended.mjs --verify-bundle artifacts/perf/unattended-run --json
```

参数要点（完整列表见 `--help`）：

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `--profile <name\|all-hardware>` | 必填 | 仅接受 6 个硬件 profile；`smoke` 仅诊断用途，传入即报错（exit `64`）；支持逗号分隔或重复传入；`all-hardware` 展开为 `lan-p2p-1080p60, wan-relay-1080p60, weak-net, codec-resources, input, soak` |
| `--repeats <n>` | `30` | 非 soak profile 每个 profile 的重复次数（1–1000），单元 id `<profile>::repeat-NNN` |
| `--soak-seconds <s>` | `28800`（8h） | soak 总时长（60–259200） |
| `--soak-segment-seconds <s>` | `1800` | soak 分段大小（60 到 `--soak-seconds`），默认 16 段；设为 `28800` 即单段连续 8h |
| `--output-dir <dir>` | `artifacts/perf/unattended-<timestamp>` | 证据包目录；`artifacts/perf/` 已忽略，不提交 |
| `--second-endpoint-serial <s>` | 自动发现 | 指定 Pixel ADB 序列号 |
| `--adb <path>` | PATH / `ADB_PATH` | 指定 adb 可执行文件 |
| `--relay-url <url>` / `--relay-token-env <NAME>` | `AETHER_PROBE_URL` / `AETHER_PROBE_TOKEN` | 中继 URL 与 token 环境变量名；token 值永不打印/落日志 |
| `--target <endpoint-id>` | `AETHER_PERF_TARGET` | 真实远端 endpoint；缺失→`target_endpoint_missing`，并透传给每个单元 |
| `--direct-addr <ip:port>` / `--key-file <path>` | 无 | 透传给 viewer probe 的直连地址提示（逗号分隔）与身份 key 文件 |
| `--host-isolation <value>` | `not-established` | `isolated\|shared\|not-established\|unavailable`；非 `isolated`→`host_isolation_not_declared` |
| `--connect-timeout-seconds <s>` | `30` | viewer 连接/握手超时（3–600），透传给每个单元 |
| `--network-interface <name>` | 无 | `weak-net` 必填，否则前置 `network_impairment_interface_missing` |
| `--seed <n>` | `1` | 传给各单元的 seed（仅元数据/参数） |
| `--min-free-disk-mb <mb>` | `2048` | 最小剩余磁盘；实际要求 `free_mb >= max(min_free_disk_mb, 预计证据体积 MB)` |
| `--max-duration-seconds <s>` | `86400` | 计划总时长预算（单元 duration+warmup 之和）；超限则 blocked |
| `--resume` | 关 | 从 `output-dir/checkpoint.json` 续跑 |
| `--preflight-only` | 关 | 仅前置检查，不建 checkpoint、不跑单元 |
| `--verify-bundle <dir>` | 无 | 校验 `MANIFEST.json` |
| `--json` | 关 | 输出机器可读 JSON |

退出码：

- `0`：`--preflight-only` 且 `status=ready`；或完整运行所有单元 `completed` 且 `release_gate_eligible=true`；或 `--verify-bundle` 校验通过。
- `2`：结构化 `blocked`（前置检查失败、单元输出 `blocked`/`unavailable` 等）。
- `1`：运行后 `failed` / `incomplete` / 已完成但门禁不合格，或 `--verify-bundle` 发现缺失/篡改/未列文件。
- `64`：参数/配置错误（未知 profile、`smoke`、非法数值、输出目录已有 `checkpoint.json` 却未加 `--resume`、checkpoint 计划指纹不匹配等）。

前置检查（`schema: aetherdesk.perf-preflight/v1`，`--output-dir/preflight.json`）检查项：

- **设备**：只读执行 `adb devices -l`，按状态选在线设备（`unauthorized`/`offline` 不会被当作就绪）；显式 `--second-endpoint-serial` 不存在→`second_endpoint_not_found`；未授权→`second_endpoint_unauthorized`；无在线设备→`no_second_endpoint_online`；随后 `getprop ro.product.manufacturer/ro.product.model/ro.product.device/ro.build.version.release/ro.build.version.sdk/ro.serialno`。非 Pixel 型号（按单词边界匹配 `pixel`，`NotAPixel` 不算）→`second_endpoint_model_mismatch`；属性读取失败→`device_properties_unavailable`。**不安装、不卸载、不启动应用、不点击授权**。
- **第二端应用**：只读 `adb -s <serial> shell pm list packages com.aetherdesk`；未安装或不可用→`second_endpoint_app_not_installed`（记录在 `checks.second_endpoint_app`）。
- **真实远端 endpoint**：计划内任一 profile `requires_dual_host` 时必须提供 `--target <endpoint-id>` 或 `AETHER_PERF_TARGET`，缺失→`target_endpoint_missing`（记录在 `checks.target`）。
- **隔离声明**：必须 `--host-isolation isolated`，否则→`host_isolation_not_declared`（记录在 `checks.host_isolation`）；harness 不替操作者断言隔离。
- **中继/探测 URL 与 token**：默认 `AETHER_PROBE_URL` / `AETHER_PROBE_TOKEN`；`wan-relay-1080p60` 缺任一→`probe_url_missing`/`probe_token_missing`；URL 非法→`probe_url_invalid`；在需要中继的 profile 中，TCP 可达性探测（3s 超时）失败→`relay_unreachable`（非 relay profile 若显式传 `--relay-url` 也会探测，但只记录 `reachable`/`status`，不阻塞）。只记录 `token_present` 与 URL 的 host/port，不输出 token 原文。
- **主机侧采样器**：Windows 检查 PowerShell 与 `scripts/perf/windows-resource-sampler.ps1` 存在；其他平台检查 `ps`。失败→`host_sampler_unavailable`。
- **网络接口**：主机至少存在一个非 loopback IPv4/IPv6 接口否则→`no_network_interface`；`weak-net` 必须显式传 `--network-interface`（preflight 只检查该参数已配置，不探测接口名是否存在），缺失→`network_impairment_interface_missing`。
- **磁盘与时长预算**：`statfsSync` 沿输出目录向上找存在祖先，剩余空间不足→`disk_budget_insufficient`，探测异常→`disk_probe_failed`；计划总时长超 `--max-duration-seconds`→`duration_budget_exceeded`。
- **来源与隔离**：`hardwareFingerprint()` / `gitProvenance()` 失败或工作树脏→`hardware_fingerprint_failed`/`git_provenance_failed`/`worktree_dirty`。preflight 固定 `simulated: false`、`evidence_class: "real-hardware"`。

前置检查失败时的行为：

- `--preflight-only`：写入 `preflight.json` 与 `MANIFEST.json`，stdout 输出 preflight（`--json` 时为完整 JSON），exit `2`；**不创建** `checkpoint.json`、`runs/`。
- 完整运行：不执行任何单元；写入 `preflight.json`、`summary.json`（`status: "blocked"`, `exit_code: 2`, `release_gate_eligible: false`, `blockers` 含 preflight blockers）、`MANIFEST.json`，exit `2`；同样不创建 `checkpoint.json` 与 `runs/`。若目录里已有旧 checkpoint，仅作为只读摘要来源，不会推进或改写它。

## 12. 单元执行、8h soak 分段与断点续跑

- **计划**：`buildUnattendedPlan` 生成单元列表与 `plan_fingerprint`（SHA-256，覆盖 profiles/repeats/soak 参数/seed/单元列表）。
  - 非 soak：每个 profile 生成 `repeats` 个单元，id `<profile>::repeat-NNN`；
  - soak：按 `soak-segment-seconds` 切分为 `ceil(soak_seconds / segment_seconds)` 个单元，id `soak::segment-NNN`，每段 `duration_sec`，最后一段取余数（默认 16×1800s=28800s）。
- **单单元执行**：由 `createRunBenchmarkUnitRunner` 顺序调用：
  `node scripts/perf/run-benchmark.mjs --profile <profile> --hardware-runner --output <unit>/result.json --seed <n>`；统一透传 `--target`、`--host-isolation`、`--connect-timeout-seconds`（以及可选 `--direct-addr`/`--key-file`/`--adb`/`--second-endpoint-serial`）；`wan-relay-1080p60` 追加 `--relay-url`/`--relay-token-env`，`weak-net` 追加 `--network-interface`，soak 单元追加 `--duration <segment 秒>`。子进程 `windowsHide: true`；超时时间为 `duration + warmup + 120s`，超时后标志 `timed_out` 并记为失败/超时。stdout/stderr 写入同单元 `runner.log`，写入前把 relay URL 替换为 `<relay-url>`。
- **单元结果判定（不信任自报）**：`evaluateUnitOutcome` 读取 `result.json`、计算 SHA-256、校验 `schema.json`，并**重新调用 `evaluateReleaseGate`** 计算 `release_gate_eligible`/`release_gate_reasons`。只有子进程 exit `0` 且结果 `status="measured"` 才记为 `completed`；exit `2` 且 `blocked`/`unavailable` 记为 `blocked`；超时记为 `timeout`；其他一律 `failed`。任何非 `completed` 立即停止后续单元，剩余单元保持 `pending`。
- **checkpoint**：`checkpoint.json`（`schema: aetherdesk.perf-checkpoint/v1`）原子写入（临时文件 + rename），记录 `plan_fingerprint`、plan、`status`（`pending`/`running`/`completed`/`blocked`/`failed`/`incomplete`）、每个单元状态、`attempts[]`（含时间、exit code、result sha256、schema 校验、重算后的门禁结论与原因）与 `halt`。
  - 未加 `--resume` 且输出目录已有 `checkpoint.json`：拒绝运行，exit `64`；
  - `--resume` 且 `plan_fingerprint` 不匹配：拒绝运行，exit `64`；
  - `--resume` 时：已 `completed` 的单元先做**结果复验**（见 13 节），复验通过才不重跑并保留原 attempts 与结果 SHA；复验失败会追加一条 `status: "result-unverified"` 的 attempt、把单元回退为 `pending` 并计 `interrupted`，随后重跑。上次处于 `running`/`pending`/`failed`/`blocked` 的单元会被重跑，其中 `running` 单元先追加一条 `status: "interrupted"` 的 attempt 并计 `interrupted`，再从 `pending` 开始。
- **soak 结论口径**：`summary.soak` 记录 `planned_seconds`、`segment_seconds`、`segments_planned`、`segments_completed`、`covered_seconds`、`remaining_seconds`、`complete`、`segmented`、`single_continuous_session`、`continuous_claim`、`inter_segment_gaps_ms`、`max_inter_segment_gap_ms`、`note`。分段续跑不是单一不间断进程：默认 16 段时 `segmented=true`、`single_continuous_session=false`、`continuous_claim=false`，并如实记录完成段之间的时间间隔（ms）；`single_continuous_session` 只在**单段配置（`--soak-segment-seconds == --soak-seconds`）且该段已完成并通过结果复验**时为 `true`，单段但未完成/未通过复验一律 `false`，`continuous_claim`/`note` 同步不声明连续。段间设备重连、应用重启等并不能被此口径掩盖，证据包保留每段 result 与时间戳供复核。
- 中断恢复：进程被中断后，重新运行同一 `--output-dir --resume` 即可从断点继续；已完成单元不会被重复执行。

## 13. 证据包结构与 manifest 校验

完整证据包目录（`runs/` 仅在 preflight 通过并开始执行后出现）：

```text
<output-dir>/
├─ preflight.json                  # aetherdesk.perf-preflight/v1（前置状态、blockers、设备/主机/检查项）
├─ checkpoint.json                 # aetherdesk.perf-checkpoint/v1（仅 preflight ready 后创建）
├─ summary.json                    # aetherdesk.perf-evidence-bundle/v1（汇总、分位数、soak、退出码）
├─ MANIFEST.json                   # 除自身外全部文件的 size + sha256 清单
└─ runs/
   ├─ <profile>/repeat-NNN/
   │  ├─ result.json               # run-benchmark.mjs 原始结果（按 schema.json 校验）
   │  └─ runner.log                # 子进程 stdout/stderr（relay URL 已打码）
   └─ soak/segment-NNN/
      ├─ result.json
      └─ runner.log
```

`summary.json` 顶层关键字段：

- `schema`、`status`（`blocked`/`failed`/`incomplete`/`completed`）、`status_reason`、`exit_code`（`blocked`=2、completed 且 eligible=0、其余=1）、`release_gate_eligible`、`release_gate_reasons`、`blockers[]`（preflight 与单元级 blocker，含 `code`/`detail`/`unit_id`）；
- `plan`（含 `plan_fingerprint`、profiles、repeats、soak 参数与单元）、`device`、`environment`、`provenance`（commit/branch/dirty）；
- `per_profile[profile]`：`planned_units`、`completed_units`、`measured_units`、`states`、`exit_codes`、`attempt_statuses`、`metrics_quantiles`（对已测量单元 `metrics.<key>.value` 用 `summarizeSamples` 重算的 `latency_ms`/`owd_queue_ms`/`frame_age_ms`/`fps`/`cpu_percent`/`gpu_percent`/`rss_mb`/`input_latency_ms`/`frame_age_over_budget_ratio`/`dropped_frame_ratio`/`reconnect_recovery_ms`/`quality_invariant_ssim` 分位数与样本数；无样本时 `sample_count: 0`、分位数为 `null`，不伪造）、`release_gate_eligible`、`release_gate_reasons`；
- `soak`（见第 12 节）、`units[]`（id/profile/kind/repeat/segment_index/duration_sec/state/attempts/interrupted/exit_code/result_path/result_sha256/schema_valid/`result_verified`/`result_verification_errors`/release_gate_eligible/started_at/ended_at/error/attempt_history）、`exit_codes{overall, per_unit[]}`、`notes[]`。

`MANIFEST.json`（`schema: aetherdesk.perf-bundle-manifest/v1`）记录除自身外所有文件（`preflight.json`、`summary.json`、`checkpoint.json`、`runs/**` 等）的相对 POSIX 路径、size 与 sha256。`--verify-bundle <dir>` 检查：清单存在且可解析、列出文件缺失、大小/哈希不符、目录中存在未列文件；**并且对 `checkpoint.json` 中每个 `completed` 单元重跑结果复验（见下）**；任一失败 exit `1`，`--json` 输出 `{ bundle, valid, errors }`。注意：manifest 校验证明证据包自生成后未被改动，不替代对内容真实性（真实设备/真实网络/门禁）的复核。

**已完成单元的结果复验（fail-closed）**：`verifyCompletedUnit()` 对每个 `state="completed"` 单元逐项校验——`result_path` 存在、为相对 POSIX 路径、不含 `..` 且 resolve 后仍在证据包内；`result_sha256` 为非空 64 位 hex 且与文件字节匹配；JSON 可解析；`validateAgainstSchema` 无错；`evaluateReleaseGate(result)` 重算 `eligible === true`；`result.status === "measured"` 且记录的 `exit_code === 0`；checkpoint 自报 `release_gate_eligible=true` 但重算不通过会额外报「checkpoint claims release_gate_eligible=true but the recomputed gate rejects the result」。任一失败即：`release_gate_eligible=false`、汇总 `status` 不为 `completed`（记为 `failed`）、退出码非 `0`、`blockers[]` 增加 `unit_result_unverified`、`--verify-bundle` 返回 `valid:false`（并拒绝声称 `status=completed` / `release_gate_eligible=true` 的 `summary.json`）。同一函数同时用于 `buildBundleSummary`、`verifyBundleManifest` 与 `--resume` 复跑判定。

门禁与诚实性：

- 单元 `release_gate_eligible` 永远来自对原始 `result.json` 的 `evaluateReleaseGate` 重算，不采信 `result.checks` 里的自报值；若自报 eligible 但重算不通过，则单元仍可 `completed`（exit 0 + measured）但汇总 `release_gate_eligible=false`、`exit_code=1` 并列出原因；若单元本身 `blocked`（exit 2），整包 `status="blocked"`、`exit_code=2`。
- 结果复验失败（删除/篡改 result、缺失或错误 sha256、schema 不合法、重算门禁不通过）不会被当作 `completed`：汇总 `status="failed"`、`release_gate_eligible=false`、退出码非 `0`，`--verify-bundle` 返回 `valid:false`。
- 任一阻塞/失败都会 halt 后续单元；不会跳过缺失前提、不会用部分样本补齐分位数、不会伪造 `measured`。

## 14. 模拟弱网证据方案（plan-only，显式标注「模拟弱网」）

入口：`scripts/perf/simulated-weak-net.mjs`（**仅生成计划，绝不执行任何网络命令**）。

```sh
# 输出 JSON 计划（默认）
node scripts/perf/simulated-weak-net.mjs --namespace aether-weaknet-demo --seed 7

# 输出可人工审阅的 bash 模板（apply/verify/revert 函数），不会自动运行
node scripts/perf/simulated-weak-net.mjs --namespace aether-weaknet-demo --format shell

# --apply / --revert 被明确拒绝：exit 64
node scripts/perf/simulated-weak-net.mjs --apply
```

- **隔离与工具**：Linux `iproute2`（`ip netns` + `tc netem`），在新建的专用 network namespace 内仅整形该 namespace 的 `lo`，不触碰主机接口、默认路由或主机服务；需要 `root`/`CAP_NET_ADMIN` 与 netem 支持，且应在隔离实验环境人工执行。`namespace` 必须匹配 `^[a-z0-9][a-z0-9-]{0,31}$`。
- **参数**：从 `profiles.json` 的 `weak-net` 网络默认值读取 `rtt_ms=80`、`jitter_ms=15`、`loss_pct=3`、`burst_pct=0.5`；生成 `tc qdisc add dev lo root netem delay 40ms 15ms distribution normal loss 3%`（单向 40ms，双向经 lo 合计约 80ms RTT）。`verify` 命令为 `tc qdisc show` 与 `tc -s qdisc show`；`revert` 删除 qdisc 并删除 netns。
- **记录格式**：计划包含 `record_format`（`schema: aetherdesk.simulated-weak-net-record/v1`），要求字段：`label`（固定「模拟弱网」）、`simulated: true`、`evidence_class: "simulated-weak-net"`、`tool`、`parameters`、`namespace`、`apply_commands`、`verify_commands`、`revert_commands`、`applied_at`、`reverted_at`、`verify_output`、`run_result_json`。`run_example` 只运行 `smoke` 并把结果放到独立目录。
- **硬性边界**：输出永远包含 `simulated: true`、`label: "模拟弱网"`、`eligible_for_real_hardware_profile: false`、`eligible_for_soak_conclusion: false`、`counts_toward_kr2_real_hardware: false`；模拟弱网结果保持 `status: "smoke"`、`release_gate_eligible=false`，**不得**计入真实硬件 profile、`measured` 或 8h soak 结论，也不得填入 205 组合真实 E2E 结果。
- **残余限制**：基础 netem 丢包不忠实模拟 `burst_pct=0.5`（仅记录，不模拟）；netem 随机化不支持 seed，`--seed` 仅作元数据；未在本机实测 `tc netem`/netns（Windows 无 `ip`/`tc`，本轮未执行网络整形）。

## 15. 无人值守/真机接入残余风险与未验证边界

- **双端硬件 executor 已实现但未真机实测**：`scripts/perf/hardware-executor.mjs` 已在全部真实前置就绪时真正执行 `aether-viewer probe <target>` 并产出 `result.json`/probe/trace/日志；前置缺失仍结构化 `blocked`（exit `2`）。本轮**没有**在真实双端硬件、真实隔离中继、真实受控弱网接口或真实硬件输入注入器上执行过，ready 路径只由注入 fake 依赖的单元测试验证；因此在真机 runner 就绪前，`run-unattended.mjs` 仍会在首个硬件单元因缺前置得到 `blocked` 并 halt（`status="blocked"`、`exit_code=2`），不会 fake-pass。
- **硬件输入注入器未提供**：`input` profile 需要 `AETHER_PERF_INPUT_INJECTOR`（契约 `aetherdesk.perf-input-injector/v1`，必须自报 `hardware_injection_verified=true` 并给出有限 latency 样本），本轮无该装置，缺前置即 `blocked`；协议级 pointer 探针永不计为硬件输入延迟。
- **Pixel 仅参与就绪与采样**：Android 端无 headless probe/benchmark CLI，本仓库不声称已在 Pixel 上实测任何硬件指标；`--adb`/`--second-endpoint-serial` 只做 `pm list packages`/`pidof`/`top` 只读采样。
- **本轮未连接/安装/运行任何真实设备**：未执行 Pixel 安装/启动、未修改设备签名、未卸载任何包；未连接 PICO OS 6 头显或启动 AVD；未在 macOS 上验证 iOS 签名/真机；`adb` 不在本机 `PATH`。
- **未实测网络整形**：`simulated-weak-net.mjs` 仅生成计划，未执行 `ip netns`/`tc netem`；`weak-net` 真实 profile 仍需真实可控损伤接口与固定 seed。
- **前置检查单测使用注入假依赖**：ready 路径与各类 blocked 由 `scripts/tests/perf-harness.test.mjs` 用 fake adb/tcp/statfs/host sampler/network interfaces 验证；CLI 缺失前置 blocked 走真实本机只读检查（无 adb、无 relay 凭据）验证。
- **证据包摘要分位数**：来自各单元 `result.json` 的 `metrics.<key>.value`，`soak` profile 的 minimum_measured_samples（180000）在门禁中仍按单单元检查；分段 soak 的总体覆盖由 `soak` 字段报告，不把多段结果伪装成单次不间断会话。
- **环境/平台**：Windows 主机侧采样器依赖 PowerShell 与现有 `windows-resource-sampler.ps1`；Linux `host_sampler` 使用 `ps`；跨平台 clock/input/SSIM 仍受原有硬件与平台限制（见第 9、10 节）。
