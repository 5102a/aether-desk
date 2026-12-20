# AetherDesk 串流性能基准 Harness（v1 + OKR-M5-GAPS）

本文件定义 **AetherDesk OKR-M1/M5** 串流性能基准 Harness、结果 JSON 契约（`schema.json`）、发布门禁红线与 Nightly CI 脚手架。该 Harness 是 KR 3.2（可量化串流基准压测与跨端自动回归门禁）及 KR 2.1–2.4（端到端延迟/OWD 排队/帧龄、弱网丢帧/背压/重连、编解码与资源、输入跟手度）的统一入口。

配套文档：历史基线与 item 55/61 复核证据见 [`docs/PERF_BASELINE_M5.md`](PERF_BASELINE_M5.md)；本轮 6 个硬件 profile 的代码缺口盘点、已实现能力、外部阻塞与 DuplicateOutput 排查见 [`docs/PERF_GAPS_M5.md`](PERF_GAPS_M5.md)。

> [!IMPORTANT]
> 本仓库目前尚未配置 `self-hosted` + `aether-perf-hardware` 真机双端 Runner。Harness **严禁伪造任何性能数据**，所有缺少真机/双端/隔离中继/弱网控制器/输入注入器的 profile 必须输出结构化 `blocked` 或 `unavailable` 并以非零退出码（`2`）结束。`smoke` 只用于本机回环真实二进制诊断，永远是 `smoke_only=true`、`release_gate_eligible=false`。

## 1. 目录与入口

| 路径 | 职责 |
| :--- | :--- |
| `scripts/perf/run-benchmark.mjs` | 统一 CLI 入口，支持全部 7 个 profile、`--validate-only`、`--json`、`--output` |
| `scripts/perf/runner.mjs` | 执行器：本地回环 `smoke` 复用 `aether-host` + `aether-viewer probe --json`；硬件 profile 缺少前提时输出 `blocked` 及结构化 `measurements.blocked_resources` |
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
- `blocked`：缺少双端/硬件 runner/中继/弱网接口/输入注入器等前提，或真实 probe 失败（CLI 退出 `2` 或 `1`）。
- `unavailable`：当前机器缺少可执行二进制或所需平台能力（CLI 退出 `2`）。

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

## 9. 真机 / 弱网 Runner 前置条件与 CI 状态

- **CI 脚手架**：
  - `.github/workflows/perf-nightly.yml`（`schedule` 每日 02:00 CST + `workflow_dispatch`）：仅含 `perf-harness-checks`（`ubuntu-24.04`），执行 `perf-harness.test.mjs`、`--validate-only`（全 7 profile）和 `scripts/verify.py --static-only`。
  - `.github/workflows/perf-hardware.yml`（仅 `workflow_dispatch`）：含 `perf-hardware-benchmark`（`[self-hosted, aether-perf-hardware]`），**当前尚未配置对应 Runner 与 Secrets**，不得跳过或伪造通过。
- **2026-12-20 根因与处置**：`Perf Nightly (Scaffold)` 定时 run `50537044090`（`schedule` 触发，UTC 2026-12-19T20:39:19Z）中，`perf-harness-checks` 已成功完成（20:39:22Z–20:39:35Z），但 `perf-hardware-benchmark` 因仓库 Actions runners `total_count=0`、没有 `[self-hosted, aether-perf-hardware]` runner 而一直 `queued`，导致整个 run 状态停在 `queued` 且无 conclusion。处置：把硬件 job 拆到手动触发的 `perf-hardware.yml`，定时 `perf-nightly.yml` 只保留 ubuntu 合约测试 job，因此后续定时 run 能真正跑完并给出结论；硬件 job 保持无 runner 时不出 `success`（手动触发无匹配 runner 时仍为 `queued`），不 skip、不 fake-pass。
- **已知限制**：`perf-hardware.yml` 在 runner 与 `AETHER_PROBE_URL` / `AETHER_PROBE_TOKEN` Secrets 配置并验证前不设 `schedule`；旧 run `50537044090` 仍保持 `queued` 历史状态，需人工取消或等待 GitHub 清理。Runner 配置完成后可为 `perf-hardware.yml` 增加定时触发并核对 `perf-nightly.yml` 的定时 run 结论。
- **人工配置清单**：
  1. 准备隔离的 Windows / macOS / Linux（以及后续 Android / PICO）双端硬件机器并打标 `self-hosted`、`aether-perf-hardware`。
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
  - `lan-p2p-1080p60`、`wan-relay-1080p60`、`weak-net`、`codec-resources`、`input`、`soak` 全部尚未在双端真实硬件上执行，当前输出均为 `blocked`（exit `2`），并携带结构化 `measurements.blocked_resources`。
  - Android / PICO 真机串流基准、端到端采集到光子延迟、硬件跨设备时钟校准、真实硬件输入注入延迟与 3600s 长稳均尚未接入/实测。
  - 当前 `smoke` 仍是 loopback + 本机单进程双角色，不满足 `measured` 的 `hardware_runner=true`、`host_isolation="isolated"`、`provenance.dirty=false` 等红线，不能作为发布门禁证据。
