# AetherDesk OKR-M5 本机性能基线与阻塞证据

记录时间：2026-12-19（Asia/Shanghai），并在同日独立复核（item 55）后修订。本报告基于 OKR-M1 交付的 `scripts/perf/` Harness，记录当前 Windows 主机可运行的真实路径 profile、硬件 profile 的阻塞尝试与证据，以及 KR2.1–2.4 的可审计现状。

> 结论先行：本机只具备单机回环真实执行条件，不具备双端、隔离中继、受控弱网、硬件输入注入和跨设备时钟校准条件。6 个硬件 profile 均按设计输出结构化 `blocked`（exit `2`）且 `release_gate_eligible=false`。本报告的 loopback 数据只用于 Harness 与本机真实媒体链路观测，不能当作发布门禁或硬件性能验收数据；其中 `capture_stopped_after_start=true` 只表示日志记录到“启动后失败”，不代表采集正常。

> 当前工作树状态补充（2026-12-19，OKR-M5-GAPS，未提交）：第 2–3 节保留 item 55/61 的历史基线与 blocked 证据，不修改历史结果；本轮项目内实现、完整缺口盘点与最新验证见 [`docs/PERF_GAPS_M5.md`](PERF_GAPS_M5.md) 与 [`docs/PERF_HARNESS.md`](PERF_HARNESS.md)。当前工作树已实现资源连续采样、SSIM 可插拔采样及 structured blocked、PingProbe 时钟校准与帧探针、协议级输入探针及 `--disable-os-input`、reconnect/soak 本地短时 smoke、结构化 `capture_duplicate_output`，并修复采集重启竞态；最新两次真实 loopback smoke 的 `host.log` 均无 `DuplicateOutput`，但仍是 `status="smoke"`、`release_gate_eligible=false`。6 个硬件 profile 仍因外部资源缺失输出结构化 `blocked`，没有硬件 `measured` 数据。

## 1. 基线与工作区

- 仓库工作区：`C:\Users\lc5102a\orca\workspaces\aether-desk\okr-perf-harness`
- 分支：`5102a/okr-perf-harness`
- HEAD：`1b5734ec87bc820f2216d40f36cb4f1a395292f9`（Merge pull request #60 from 5102a/fix/android-update-resume-084）
- 工作树状态：dirty（M1/item 55 既有未提交改动保留；当前 OKR-M5-GAPS 修改覆盖 `.gitignore`、`package.json`、`.github/workflows/perf-nightly.yml`、`apps/aether-host/src/main.rs`、`apps/aether-viewer/src/probe.rs`、`crates/aether-core/src/desktop_session.rs`、`crates/aether-desk-runtime/src/backend.rs`、`docs/PERF_HARNESS.md`、`docs/PERF_GAPS_M5.md`、`docs/PERF_BASELINE_M5.md`、`scripts/perf/` 与 `scripts/tests/perf-harness.test.mjs`）。
- 未执行 commit、push、merge、发布或权限变更。

### 1.1 主机环境

| 项 | 实测值 |
| :--- | :--- |
| OS | Windows 11 Pro for Workstations（win32 `10.0.26300`，Build `26300`，64 位） |
| CPU | 13th Gen Intel(R) Core(TM) i9-13900K，24 核 / 32 逻辑处理器 |
| 内存 | 98,045 MiB |
| GPU | NVIDIA GeForce RTX 4090，驱动 `610.88`，显存 49,140 MiB |
| 第二 GPU | Intel UHD Graphics 770 |
| 虚拟化 | Windows Hypervisor 存在（HyperVisorPresent=true），非隔离硬件 runner |
| 工具链 | Node `v24.19.0`、pnpm `11.22.0`、Python `3.12.10`、rustc/cargo `1.100.1`、git `2.55.0.windows.3` |
| 中继凭据环境 | `AETHER_PROBE_URL`、`AETHER_PROBE_TOKEN` 均未配置（未打印或读取任何 secret 值） |

### 1.2 二进制版本与 HEAD 匹配性

| 产物 | 大小（bytes） | SHA-256 | 版本 / commit |
| :--- | ---: | :--- | :--- |
| `target/release/aether-host.exe`（本机从 HEAD 离线构建） | 27,029,504 | `E0CCF06B5AD5BEEA6866207C5385A036D960166E394B48B629D5D88F64BFC8C4` | 版本 `0.8.4`；构建时注入 `AETHER_GIT_SHA=1b5734e`（host 不支持 `version --json`，exit `1`） |
| `target/release/aether-viewer.exe`（本机从 HEAD 离线构建） | 25,971,200 | `9A594A31BA2C853F91E5A70B05E93BB616F6FC23276F955973D1E6EEA693FE86` | `version --json` exit `0`：`0.8.4`、`git_sha=1b5734e`、`x86_64-pc-windows-msvc` |
| 已安装 `aether-host.exe` | 27,025,408 | `5D28213722643A798C1C99A8BE8DFA22655FA711BBB428B10558226BACE7FD68` | 与 HEAD 不匹配（配套 viewer 为 `8393dbb`） |
| 已安装 `aether-viewer.exe` | 25,978,880 | `2BC499C2EA3CAA524FE2E09B755F2F252D669F592FC01CBE8CB832EAFFC8946E` | `version --json` exit `0`：`0.8.4`、`git_sha=8393dbb`、`x86_64-pc-windows-msvc` |

`8393dbb` 是 HEAD 的祖先；`git diff 8393dbb..HEAD --stat` 仅包含 Android 更新恢复相关文件（`AetherNativeModule.kt`、`ApkDownload.kt`、`ApkDownloadTest.kt`）。该事实只能说明差异范围，不能替代“二进制 commit 与目标 commit 精确匹配”的门禁要求：Harness 对已安装二进制如实报告 `binary git SHA does not match worktree commit`，因此报告以 HEAD 构建二进制为主，已安装二进制仅作对照。

离线构建命令：

```powershell
$env:AETHER_GIT_SHA='1b5734e'
cargo build --release --locked --offline -p aether-host -p aether-viewer
```

退出码 `0`，耗时约 3 分 55 秒；产物位于被 `.gitignore` 忽略的 `target/release/`。

## 2. Harness 执行入口、修复项与证据边界

统一入口：

```powershell
node scripts/perf/run-benchmark.mjs --profile <name> [--viewer <path> --host <path>] [--validate-only] [--json]
node scripts/perf/check-gate.mjs <result.json> [--json]
```

本机实际可运行的真实路径只有 `smoke`（`aether-host --loopback --once` + `aether-viewer probe --loopback --json`）。其余 6 个硬件 profile 按设计输出 `blocked`（exit `2`），没有生成 `measured` 数据。

### 2.1 本轮独立复核（item 55）修复项

1. **S1 口径与失败采集事实修正**：S1 原始 `result.json` 的 `capture_started=false`，且其 `host.log` 同时记录了启动行和后续 `DuplicateOutput 0x80070057` 失败行。本次不修改原始结果 JSON，而在本报告中逐项按真实字段和日志重列，并把启动后失败标为 `capture_stopped_after_start=true`，不再把它写成“采集成功”。
2. **采集状态字段落盘与 schema 同步**：`scripts/perf/runner.mjs` 的 `extractHostCapture` 计算的 `capture_stopped_after_start`、`capture_failed` 已写入所有 `smoke_observations` 分支；`scripts/perf/schema.json` 将其加入 `required` 与 `properties`（均为布尔）。新跑的 smoke 结果会同时落盘三个字段：`capture_started`、`capture_stopped_after_start`、`capture_failed`。
3. **测试与仓库 artifacts 隔离**：`scripts/perf/run-benchmark.mjs` 仅在未传 `--output` 时创建默认 `artifacts/perf/`；传入 `--output` 时 `runner.mjs` 将 `host.log`/`probe.log`/`probe.json` 与输出 JSON 放在同一目录。新增测试断言调用前后仓库 `artifacts/perf/` 条目完全一致，且在临时输出目录生成日志。
4. **早退路径日志竞态修复**：`waitForExit` 改为同时识别 `exitCode`/`signalCode` 与 stdout/stderr `readableEnded`，以 `close` 事件确认管道排空；新增 `settleHost`，成功与早退路径都先等待/终止 `aether-host` 并排空管道，再写 `host.log` 并以最终日志重新提取采集状态。若进程未在超时内关闭，结果降级为 `blocked` 并显式写入 `aether-host did not close before host.log flush timeout`，`finally` 也统一等待进程结束后再清理临时目录。
5. **回归测试**：`scripts/tests/perf-harness.test.mjs` 增加 capture 字段语义/schema 测试、延迟写入 stdout/stderr 的子进程退出排空测试、`--output` 仓库零污染断言；测试数从 13 增至 15。

修复未放宽任何门禁、profile 阈值或 `status="smoke"` 边界。

### 2.2 历史 smoke 结果逐项核对

下表逐个列出历史 16 个 `artifacts/perf/smoke-*` 目录的真实 `result.json` 字段与 `host.log` 事实；“无”表示该目录没有 `result.json`，属于未完成/中断运行；另有本轮修复后新跑的 1 个目录见 2.3，目录总计 17 个。17 个目录的构成为：3 个无结果目录、1 个参数错误 blocked 目录、4 个历史截断日志运行（其中 1 个仅 7 帧，其余 3 个分别为 145/304/224 帧），以及 9 个含完整 22 个有效日志行的运行（历史 8 个 + 本轮新跑 1 个）。历史 JSON 产生于新增字段落盘之前，表中“启动后失败”为依据同一目录 `host.log` 对历史数据的只读核对，不冒充历史 JSON 原生字段。

| 目录（`artifacts/perf/`） | 状态 | 二进制 SHA | decoded | received | decoded_fps | rtt_ms | `capture_started`（JSON） | `capture_backend`（JSON） | `host.log` 字节 / 有效行 | 启动行 / 失败行 |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: | :--- | :--- | ---: | :--- |
| `smoke-2026-12-19T09-25-18-598Z` | blocked（`smoke runner is only valid for smoke profile`） | `8393dbb` | — | — | — | — | 无 observations | null | 0 / 0 | 无 / 无 |
| `smoke-2026-12-19T09-25-49-512Z` | smoke（旧日志截断） | `8393dbb` | 145 | 145 | 48.116776 | 0.507 | false | null | 594 / 2 | 无 / 无 |
| `smoke-2026-12-19T09-33-34-259Z` | smoke（旧日志截断，含 ANSI） | `8393dbb` | 304 | 304 | 101.26873 | 0.365 | false | null | 804 / 2 | 无 / 无 |
| `smoke-2026-12-19T09-41-13-978Z` | 无 `result.json`（未完成） | — | — | — | — | — | — | — | 0 / 0 | 无 / 无 |
| `smoke-2026-12-19T09-41-53-432Z` | smoke（旧日志截断，含 ANSI） | `8393dbb` | 224 | 224 | 74.44735 | 0.394 | false | null | 804 / 2 | 无 / 无 |
| `smoke-2026-12-19T09-42-27-677Z` | 无 `result.json`（未完成） | — | — | — | — | — | — | — | 0 / 0 | 无 / 无 |
| `smoke-2026-12-19T10-02-08-958Z` | smoke（旧日志截断） | `1b5734e` | 7 | 7 | 2.3258262 | 0.505 | false | null | 594 / 2 | 无 / 无 |
| `smoke-2026-12-19T10-06-29-233Z`（S1） | smoke | `1b5734e` | 319 | 319 | 106.32965 | 0.277 | **false** | `Windows DXGI -> D3D11 -> NVENC/MF` | 4,911 / 22 | 有 / 有（`DuplicateOutput 0x80070057`） |
| `smoke-2026-12-19T10-07-34-078Z`（S2） | smoke | `1b5734e` | 323 | 323 | 107.58728 | 0.310 | true | 同上 | 4,911 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-08-09-400Z` | smoke | `1b5734e` | 322 | 322 | 107.3307 | 0.268 | true | 同上 | 4,911 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-08-21-288Z`（S3） | smoke | `1b5734e` | 313 | 313 | 104.15181 | 0.271 | true | 同上 | 4,911 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-08-26-530Z`（S4） | smoke | `1b5734e` | 292 | 292 | 97.11629 | 0.330 | true | 同上 | 4,911 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-08-30-768Z`（S5） | smoke | `1b5734e` | 323 | 323 | 107.62967 | 0.305 | true | 同上 | 4,909 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-08-41-547Z`（D1，10s） | smoke | `1b5734e` | 1096 | 1096 | 109.57579 | 0.276 | true | 同上 | 4,910 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-09-38-746Z`（I1，已安装对照） | smoke | `8393dbb` | 320 | 320 | 106.59968 | 0.289 | true | 同上 | 4,911 / 22 | 有 / 有（同上） |
| `smoke-2026-12-19T10-10-22-152Z` | 无 `result.json`（未完成） | — | — | — | — | — | — | — | 0 / 0 | 无 / 无 |

对历史 8 个完整运行（S1、S2、10:08:09、S3、S4、S5、D1、I1）的关键事实：

- S1 的原始 `result.json` 明确为 `capture_started=false`；不能依据日志反改为 `true`。其余 7 个历史完整运行（S2、10:08:09、S3、S4、S5、D1、I1）的 `capture_started=true` 来自当时修复后的口径，但同一批 `host.log` 均记录到启动后 `IDXGIOutput1::DuplicateOutput failed ... 0x80070057`，因此这些运行的真实结论是“曾启动采集、随后失败”，不是“成功采集”。新增字段后，对应语义为 `capture_stopped_after_start=true`、`capture_failed=false`。
- 早期 09:25–10:02 的 4 个有 `result.json` 运行均处于旧日志竞态/截断状态：`host.log` 仅 2 个有效行、没有采集启动行或失败行，`capture_started=false`、`capture_backend=null`。其中 7 帧运行（10:02）是截断样本，不能用于性能结论。
- 9 个完整运行（历史 8 个 + 本轮新跑 1 个）的 `status="smoke"`、`smoke_only=true`、`evidence.loopback_only=true`、`evidence.hardware_runner=false`、`environment.host_isolation="not-established"`、`provenance.dirty=true`、`checks.release_gate_eligible=false`。
- 所有 9 个完整运行的协商格式均为 `Hevc` / `Yuv420` / `Bit8`；编码路径 `Windows DXGI -> D3D11 -> NVENC/MF`，解码标注为 `aether-viewer hardware decoder`；视频尺寸 `3840x2176`，`path_mode="DirectP2p"`。
- `metrics.latency_ms` 与 `metrics.fps` 的 `sample_count` 为 `1`（探针单次聚合读数），不是逐帧分位数样本；`sample_count` 为解码帧数。`rtt_ms` 是探针单次聚合 RTT，不是端到端采集到光子延迟，也不是 OWD 排队延迟。loopback 的 `lost_frames=0`、`fec_recoveries=0` 不能外推为真实弱网结果。
- 3 个无 `result.json` 的目录（09:41:13、09:42:27、10:10:22）只有空日志，属于未完成运行，不计入实测性能样本。

### 2.3 修复后新跑的真实 smoke 实测（M5-fix-1）

命令（在仓库根执行，未传 `--duration`，使用默认 3s）：

```powershell
node scripts/perf/run-benchmark.mjs --profile smoke `
  --viewer target/release/aether-viewer.exe `
  --host target/release/aether-host.exe --json
```

真实退出码 `0`，实测墙钟约 `6815 ms`（含进程启动、1s 预热与收尾；JSON 内 `wall_elapsed_ms=5889.7735`），结果文件 `artifacts/perf/smoke-2026-12-19T10-31-55-370Z/result.json`，同目录生成 `host.log`（4,911 bytes，22 个有效行 / 23 行含末尾空行）、`probe.log`、`probe.json`。

关键真实字段：

| 字段 | 实测值 |
| :--- | :--- |
| `status` / `probe_pass` / `probe_exit_code` | `smoke` / `true` / `0` |
| 二进制 / commit | `target/release/aether-viewer.exe`，`0.8.4`，`binary_git_sha=1b5734e` |
| `capture_backend` | `Windows DXGI -> D3D11 -> NVENC/MF` |
| `capture_started` / `capture_stopped_after_start` / `capture_failed` | `true` / `true` / `false` |
| `decoded_frames` / `received_frames` / `dgram_frames` / `uni_frames` | `253` / `253` / `233` / `20` |
| `decode_none` / `decode_errs` / `lost_frames` / `fec_recoveries` | `0` / `0` / `0` / `0` |
| `probe_decoded_fps` | `84.14229` |
| `probe_rtt_ms` | `0.233`（探测单次聚合 RTT） |
| `probe_video_width x height` / `probe_path_mode` | `3840x2176` / `DirectP2p` |
| `probe_codec` / `probe_chroma` / `probe_bit_depth` | `Hevc` / `Yuv420` / `Bit8` |
| `input_samples`（`cursor_updates`） | `1` |
| `checks.release_gate_eligible` | `false`（smoke 不可进入发布门禁） |

独立门禁校验：

```powershell
node scripts/perf/check-gate.mjs artifacts/perf/smoke-2026-12-19T10-31-55-370Z/result.json --json
```

真实退出码 `1`，`schema_valid=true`，`release_gate_eligible=false`。`host.log` 仍明确记录启动行、首帧发送行，以及启动约 180 ms 后的 `IDXGIOutput1::DuplicateOutput failed ... 0x80070057`。因此本次结果证明“真实本机链路能拉起并持续解码部分帧”，但不证明“采集无失败/稳定”。新字段如实落盘了这一失败采集边界，没有放宽门禁。

另以 `--output artifacts/perf/m5-fix-attempts/early-flush-result.json` 实跑一次显式输出目录 smoke（相同 HEAD 二进制）：真实 exit `0`，`status="smoke"`，`decoded_frames=310`、`received_frames=310`（`289 + 21`）、`probe_decoded_fps=102.95579`、`probe_rtt_ms=0.21`、`capture_started=true`、`capture_stopped_after_start=true`、`capture_failed=false`；`host.log` 与 `result.json` 同目录生成，`join(artifacts/perf/m5-fix-attempts/host.log)` 为 4,911 bytes 且同样记录 `DuplicateOutput 0x80070057`；`check-gate` exit `1`、`schema_valid=true`、`release_gate_eligible=false`。该轮验证了 `--output` 落盘位置与端到端运行，不改变失败采集边界。

## 3. 硬件 Profile：validate-only、真实尝试与 blocked 证据

### 3.1 全部 7 个 profile 的 `--validate-only`

命令：`node scripts/perf/run-benchmark.mjs --profile <name> --validate-only`

| profile | exit | stdout 摘要 |
| :--- | ---: | :--- |
| `smoke` | 0 | `{"ok":true,"profile":"smoke","schema_version":1}` |
| `lan-p2p-1080p60` | 0 | `{"ok":true,"profile":"lan-p2p-1080p60","schema_version":1}` |
| `wan-relay-1080p60` | 0 | `{"ok":true,"profile":"wan-relay-1080p60","schema_version":1}` |
| `weak-net` | 0 | `{"ok":true,"profile":"weak-net","schema_version":1}` |
| `codec-resources` | 0 | `{"ok":true,"profile":"codec-resources","schema_version":1}` |
| `input` | 0 | `{"ok":true,"profile":"input","schema_version":1}` |
| `soak` | 0 | `{"ok":true,"profile":"soak","schema_version":1}` |

### 3.2 6 个硬件 profile 的真实尝试（复测）

命令模板：`node scripts/perf/run-benchmark.mjs --profile <name> --output artifacts/perf/m5-fix-attempts/<name>.json --json`；随后执行 `node scripts/perf/check-gate.mjs artifacts/perf/m5-fix-attempts/<name>.json --json`。本轮同 M5 首轮尝试一样，全部结构化为 `blocked`，`run exit 2`、`gate exit 1`、`schema_valid=true`、`release_gate_eligible=false`；产物位于被 `.gitignore` 忽略的 `artifacts/perf/m5-fix-attempts/`。

| profile | run exit | gate exit | `schema_valid` | 状态 / `status_reason` | 结果 JSON |
| :--- | ---: | ---: | :--- | :--- | :--- |
| `lan-p2p-1080p60` | 2 | 1 | true | blocked：requires two configured real endpoints (host and viewer); requires self-hosted real-hardware runner; --hardware-runner was not provided | `artifacts/perf/m5-fix-attempts/lan-p2p-1080p60.json` |
| `wan-relay-1080p60` | 2 | 1 | true | blocked：requires two configured real endpoints; requires self-hosted real-hardware runner; requires --relay-url and relay credentials via env; requires relay token in env var AETHER_PROBE_TOKEN; --hardware-runner was not provided | `artifacts/perf/m5-fix-attempts/wan-relay-1080p60.json` |
| `weak-net` | 2 | 1 | true | blocked：requires two configured real endpoints; requires self-hosted real-hardware runner; requires a controlled network impairment interface; --hardware-runner was not provided | `artifacts/perf/m5-fix-attempts/weak-net.json` |
| `codec-resources` | 2 | 1 | true | blocked：requires two configured real endpoints; requires self-hosted real-hardware runner; --hardware-runner was not provided | `artifacts/perf/m5-fix-attempts/codec-resources.json` |
| `input` | 2 | 1 | true | blocked：requires two configured real endpoints; requires self-hosted real-hardware runner; requires a hardware input injector and frame-ID capture; --hardware-runner was not provided | `artifacts/perf/m5-fix-attempts/input.json` |
| `soak` | 2 | 1 | true | blocked：requires two configured real endpoints; requires self-hosted real-hardware runner; --hardware-runner was not provided | `artifacts/perf/m5-fix-attempts/soak.json` |

补充反证（确认“传 flag 也不会伪装通过”）：

| 场景 | run exit | gate exit | `status_reason` 摘要 | 结果 JSON |
| :--- | ---: | ---: | :--- | :--- |
| `lan-p2p-1080p60 --hardware-runner` | 2 | 1 | requires two configured real endpoints; dual-endpoint real-hardware executor is not yet provisioned in harness v1 | `artifacts/perf/m5-fix-attempts/lan-p2p-1080p60-hardware-flag.json` |

所有 blocked 尝试均通过 schema 校验（`schema_valid=true`），但 `check-gate` 均以 exit `1` 拒绝，`release_gate_eligible=false`；未伪造数据、未创建/修改任何中继、网络或硬件配置。

## 4. 缺失前置条件：历史 v1 代码缺口 vs 环境/硬件缺口

### 4.1 历史 Harness v1 代码/实现缺口（item 55 时点）

- 尚未实现双端真实硬件执行器：Host/Viewer 双进程编排、设备发现、会话启动、预热、样本采集与失败证据汇总。即使传 `--hardware-runner`，也只会把原因落为 `dual-endpoint real-hardware executor is not yet provisioned in harness v1` 并 blocked，不能执行硬件 profile。
- 尚未实现 WAN relay 真实链路：当前只校验 `--relay-url`、token 环境变量和配置原因，不发起 relay 性能采集。
- 尚未接入受控网络损伤（如 netem/损伤网关）与固定 seed 的实际流量控制，也没有背压/重连测量实现。
- 尚未实现硬件输入注入、端到端帧 ID/显示时间戳捕获与采集到显示闭合链路。
- 尚未实现跨设备单调时钟校准、帧 ID 端到端延迟、OWD 排队延迟与帧龄采样（schema 有预留字段，执行器未实现）。
- 尚未采集 CPU/GPU/RSS 资源采样与基于参考源的 SSIM 画质不变量。

### 4.2 环境/硬件缺口（当前主机不具备）

- 没有带 `self-hosted, aether-perf-hardware` 标签的隔离双端 Runner；当前主机 `host_isolation="not-established"` 且工作树 dirty。
- 没有第二台真实端点（Host/Viewer 双设备）及隔离网络环境。
- 没有隔离 WAN Relay，也没有配置 `AETHER_PROBE_URL` / `AETHER_PROBE_TOKEN`（当前均为未配置；不记录任何 secret 值）。
- 没有可控网络损伤接口或独立弱网网关。
- 没有硬件输入注入器、端到端帧 ID/显示时间戳捕获装置或 SSIM 参考源。
- 已安装二进制对应 `8393dbb`，与 HEAD `1b5734e` 不匹配；HEAD 构建产物位于被忽略的 `target/release/`，尚未在干净、无 dirty 的目标 commit 上部署。

### 4.3 当前工作树已实现项目内能力（OKR-M5-GAPS）

- 资源采样：`scripts/perf/resource-sampler.mjs` 与 `scripts/perf/windows-resource-sampler.ps1` 连续采样 host/viewer CPU、WorkingSet/RSS；GPU 通过 `nvidia-smi` 采样并标记 `scope="device_level_not_per_process"`；输出样本数、均值、p50/p95/p99 与首尾窗口趋势，无样本时 structured `blocked`。
- SSIM：`scripts/perf/ssim.mjs` / `scripts/perf/ssim-check.mjs` 支持 ffmpeg 参考帧/采集帧配对与 `All:` 指标解析；相同帧实测 SSIM=1（exit 0），不同帧 SSIM=0.235684（exit 1）；默认 smoke 因硬件解码器未导出 CPU 帧且无参考源，如实返回 structured `blocked`。
- OWD/帧 ID/时钟：`apps/aether-viewer/src/probe.rs` 实现 PingProbe 最小 RTT 中点校准、`frame_id`/host 编码时间戳/viewer 解码时间记录与帧龄/估算延迟分位数；方向为 `offset_us = host_clock - viewer_clock`，估算覆盖 encode+transport+decode，不写入 `metrics.owd_queue_ms`，不冒充 capture-to-photon。
- 输入探针：`aether-host --disable-os-input` 与 `DeskAppConfig.disable_os_input` 按 fail-safe OR 合并，贯通 standalone、daemon 与 GUI runtime 的 `HostSessionPolicy.allow_os_input_injection`；禁用时不创建 OS 注入器但保留协议应答；`--pointer` 发送协议级 pointer 探针，输出 `hardware_injection_verified=false`、`latency_ms=null`。
- soak/重连/本地双端：`--duration`、`--reconnect`、`--pointer`、`--resource-interval-ms`、`--ssim-reference-dir`、`--ssim-captured-dir`、`--ssim-threshold` 已接入 `smoke`；`reconnect_ms`、`run_elapsed_ms` 与资源趋势落盘，始终 `status="smoke"`、`release_gate_eligible=false`。
- DuplicateOutput：`DisplaySwitchRuntime` 增加 `initial_capture_attempted`、`capture_transition_in_progress` 与 RAII `CaptureTransitionGuard`；`SelectDisplay`、DirectUpgrade、250ms retry 与 macOS 虚拟显示器切换统一经 `prepare_capture_restart` / `acquire_capture_restart` 串行化，忙时保留 pending 并重试，避免初始采集或切换期间并发启动第二条 pipeline；并发与回归测试通过，历史两次修复后真实 smoke 的 `host.log` 均无 `DuplicateOutput 0x80070057`，结构化 `capture_duplicate_output=false`。
- 6 个硬件 profile 的 `measurements.blocked_resources` 已结构化输出 `resource/responsible_party/unblock_condition`；`check-gate` 仍严格拒绝 `blocked`/`smoke`。

## 5. KR2.1–KR2.4 现状映射

| KR | 目标口径 | 本机已有真实可审计数据 | 仍缺的真实条件/数据 | 判定 |
| :--- | :--- | :--- | :--- | :--- |
| KR2.1 端到端延迟 / OWD 排队 / 帧龄 | 双端真实采集时延、逐帧 ID、跨设备时钟校准后的端到端延迟/OWD/帧龄分布 | 仅 loopback 探针单次聚合 RTT（0.233 ms，修复后 M5-fix-1；历史 0.268–0.507 ms）与解码帧计数；不含 OWD 排队或帧龄 | 双端硬件、跨设备时钟校准、帧 ID 时间戳链路、逐帧采样与隔离环境 | 未达标；真实硬件证据 blocked |
| KR2.2 丢帧 / 背压 / 重连 | 可控弱网下丢帧、FEC、背压、重连恢复分布与长稳 | 仅 loopback 下 `lost_frames=0`、`fec_recoveries=0`；无弱网注入与重连样本 | `weak-net` 受控损伤接口、固定 seed、双端真实链路、背压与重连注入 | 未达标；blocked |
| KR2.3 编解码与资源 | 协商编解码、CPU/GPU/RSS 活动采样与 SSIM 画质不变量 | 真实协商到 `Hevc`/`Yuv420`/`Bit8`，编码 `Windows DXGI -> D3D11 -> NVENC/MF`、解码 `aether-viewer hardware decoder`，loopback 真实帧尺寸 `3840x2176`；含真实 `DuplicateOutput 0x80070057` 失败日志 | `codec-resources` 双端 CPU/GPU/RSS 资源采样、SSIM 参考源与隔离硬件 runner | 仅有真实链路观测；未达正式门禁，blocked |
| KR2.4 输入跟手度 | 硬件输入注入到采集帧端到端延迟分布及帧 ID/时间戳证据 | 仅 loopback `cursor_updates=1`（非硬件输入注入、非端到端输入延迟） | 硬件输入注入器、帧 ID/显示时间戳捕获、300+ 样本的双端场景 | 未实测；blocked |

上述 loopback 数据满足 `evidence.hardware_runner=false`、`evidence.loopback_only=true`、`environment.host_isolation="not-established"`、`provenance.dirty=true`，不能作为任何 KR 的硬件性能达标证据。

当前工作树补充（不改变历史判定）：KR2.1 已有 PingProbe 时钟校准与帧探针的本地 smoke 样本，但仍无跨设备硬件时钟校准和真实双端 OWD；KR2.2 已有 `--reconnect` 本地重连阶段，但仍无受控弱网与固定 seed 注入；KR2.3 已有资源采样和可插拔 SSIM，但默认 smoke 的 SSIM 为 `blocked`，且缺少双端硬件 runner；KR2.4 仅有协议级 pointer 探针和 `--disable-os-input`，没有硬件输入注入、光子/显示时间戳捕获，`hardware_injection_verified=false`。四项均未达到正式硬件门禁。

## 6. 最小必要校验与工作区结论

本次实际执行并记录的退出码：

| 命令 | exit | 结果摘要 |
| :--- | ---: | :--- |
| `node --check scripts/perf/runner.mjs` / `run-benchmark.mjs` | 0 / 0 | 语法检查通过 |
| `node --test scripts/tests/perf-harness.test.mjs` | 0 | `15 tests / 15 pass / 0 fail`，约 `10.0s`；测试在系统临时目录创建输出，断言仓库 `artifacts/perf/` 无新增条目，不污染仓库 |
| `node scripts/perf/run-benchmark.mjs --profile smoke --viewer target/release/aether-viewer.exe --host target/release/aether-host.exe --json` | 0 | 生成 `artifacts/perf/smoke-2026-12-19T10-31-55-370Z/result.json`；253 帧、84.14229 fps、rtt 0.233 ms；`capture_started=true`、`capture_stopped_after_start=true`、`capture_failed=false` |
| `node scripts/perf/check-gate.mjs artifacts/perf/smoke-2026-12-19T10-31-55-370Z/result.json --json` | 1 | `schema_valid=true`，`release_gate_eligible=false`（smoke 不可进发布门禁） |
| 7 个 profile 的 `--validate-only` | 0（逐个） | 7/7 schema 与 profile 校验通过 |
| 6 个硬件 profile 的真实尝试 | 2（逐个） | 6/6 结构化 blocked，`schema_valid=true` |
| 6 个 blocked 结果的 `check-gate` | 1（逐个） | 6/6 被门禁拒绝，未放宽门禁 |
| `lan-p2p-1080p60 --hardware-runner` 反证尝试 | 2（run）/ 1（gate） | 仍为 blocked，未因 flag 伪装通过 |
| 临时目录隔离手动核对：`smoke --viewer/--host 缺失路径 --output <tmp>/smoke.json` | 2 | 输出 `unavailable`；仓库 `artifacts/perf/` 条目前后一致，临时目录生成 `smoke.json`、`host.log`、`probe.log` |
| `smoke --viewer target/release/aether-viewer.exe --host target/release/aether-host.exe --output artifacts/perf/m5-fix-attempts/early-flush-result.json --json` | 0 | `status="smoke"`，310 帧、102.95579 fps、rtt 0.21 ms、`capture_stopped_after_start=true`；`check-gate` exit 1，未进发布门禁 |
| `python -B scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations` |
| `node packages/tokens/scripts/verify-tokens.mjs` | 0 | `PASS [verify-tokens] Unified Design System v2.0 ... synchronized` |

最终工作区只包含 M1 既有未提交改动、本任务对 Harness 的上述修复及报告；`artifacts/perf/` 与 `target/` 被 `.gitignore` 忽略，未提交、未推送、未合并。

### 6.1 OKR-M5-GAPS 当前工作树真实验证补充

| 命令 | 退出码 | 实际结果 |
| :--- | ---: | :--- |
| `node --test scripts/tests/perf-harness.test.mjs` | 0 | `19 tests / 19 pass / 0 fail` |
| `cargo test --locked --offline -p aether-viewer probe::tests` | 0 | `5 passed` |
| `cargo test --locked --offline -p aether-core desktop_session::tests::capture_restart_waits_for_initial_capture_attempt_to_finish` | 0 | `1 passed` |
| `cargo check --locked --offline -p aether-host -p aether-viewer -p aether-core` / `cargo fmt --check` | 0 / 0 | 编译与格式检查通过 |
| `$env:AETHER_GIT_SHA='1b5734e'; cargo build --release --locked --offline -p aether-host -p aether-viewer` | 0 | 重建 release 二进制成功 |
| `node --check scripts/perf/{runner,run-benchmark,ssim,ssim-check,resource-sampler}.mjs` | 0 | 语法检查全部通过 |
| `python -B scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations` |
| `node packages/tokens/scripts/verify-tokens.mjs` | 0 | PASS |
| `CARGO_BUILD_JOBS=1 cargo test --locked --offline -p aether-core desktop_session::tests` / `app_config::tests::disable_os_input_defaults_false_and_roundtrips_true` | 0 / 0 | `13 passed; 0 failed` / `1 passed; 0 failed`（含并发 capture transition guard、`SelectDisplay` 串行化与配置默认/往返回归） |
| `CARGO_BUILD_JOBS=1 cargo test --locked --offline -p aether-host` / `-p aether-desk-runtime` | 0 / 0 | `1 passed; 0 failed` / `5 passed; 0 failed; 1 ignored`（CLI/config 与 GUI host 注入禁用传递） |
| `CARGO_BUILD_JOBS=1 cargo check --locked --offline -p aether-host -p aether-viewer -p aether-core -p aether-desk-runtime` / `cargo fmt --all -- --check` | 0 / 0 | 编译检查与格式检查通过 |
| 6 个硬件 profile `run-benchmark.mjs --profile <name> --output artifacts/perf/m5-gaps-blocked/<name>.json --json` | 2（逐个） | 6/6 结构化 `blocked`，`schema_valid=true` |
| 6 个 blocked 结果 `check-gate.mjs artifacts/perf/m5-gaps-blocked/<name>.json --json` | 1（逐个） | 6/6 `schema_valid=true`、`release_gate_eligible=false` |
| `node scripts/perf/ssim-check.mjs` 相同帧 / 黑帧 vs testsrc | 0 / 1 | `passed`（SSIM=1）/ `failed`（SSIM=0.235684） |
| `node scripts/perf/run-benchmark.mjs --profile smoke ... --duration 4 --reconnect --pointer --output artifacts/perf/smoke-m5-gaps-final/result.json --json` | 0 | 186 帧、46.48674 fps、`capture_duplicate_output=false`、`host.log` DuplicateOutput 匹配 0、`reconnect_ms=2`、资源样本 38、GPU 样本 22、`ssim_status=blocked`；`check-gate` exit 1 |
| `node scripts/perf/run-benchmark.mjs --profile smoke ... --duration 5 --reconnect --pointer --resource-interval-ms 250 --output artifacts/perf/smoke-m5-gaps-repeat/result.json --json` | 0 | 272 帧、54.315353 fps、`capture_duplicate_output=false`、DuplicateOutput 匹配 0、`reconnect_ms=3`、资源样本 72、GPU 样本 42、`ssim_status=blocked`；`check-gate` exit 1 |

两次 smoke 均记录 `clock_calibrated=true`、`frame_probe_samples` 等于解码帧数、`hardware_injection_verified=false`；`check-gate` 均为 `schema_valid=true`、`release_gate_eligible=false`。`artifacts/perf/m5-gaps-blocked/`、`smoke-m5-gaps-final/`、`smoke-m5-gaps-repeat/` 均位于被 `.gitignore` 忽略的目录，仅作为本地证据，不进入提交。

## 7. 诚实边界、风险与下一步资源

**已实测**：本机 HEAD 构建二进制的历史 loopback smoke（M5-fix-1，exit 0，253 帧）及历史 8 个完整 smoke/诊断轮核对；OKR-M5-GAPS 修复后的两次真实 loopback smoke（`smoke-m5-gaps-final` 186 帧、`smoke-m5-gaps-repeat` 272 帧，均无 `DuplicateOutput`，均为 `status="smoke"`、`release_gate_eligible=false`）；Harness 的 CLI/schema/门禁/19 项自测、7 个 profile validate-only、SSIM 正反例、Rust 单元测试与 6 个硬件 profile 的真实 blocked 尝试。

**未实测/Blocked**：6 个双端硬件 profile 均未执行真实硬件测量；KR2.1 端到端/硬件时钟校准 OWD/帧龄、KR2.2 受控弱网/背压/重连、KR2.3 双端资源与 SSIM 矩阵、KR2.4 硬件输入延迟与显示/光子捕获均无达标真实数据。默认 smoke 的 SSIM 因缺少 CPU 可读解码帧导出和参考源而为 `blocked`；协议级 pointer 探针 `hardware_injection_verified=false`。

**遗留风险**：历史 smoke 的 `host.log` 仍保留采集启动后 `IDXGIOutput1::DuplicateOutput 0x80070057` 的记录；当前工作树已用 `initial_capture_attempted`、`capture_transition_in_progress` / RAII `CaptureTransitionGuard` 串行化 `SelectDisplay`、DirectUpgrade、retry 与 macOS 虚拟显示器切换，并通过并发回归测试，且两次历史修复后 smoke 中未见该错误；本轮新增严格串行化后尚未重新执行真实 smoke，也未在干净隔离的双端 runner 上复验，不能把本机结果外推为跨环境稳定性。历史 09:25–10:02 的早期 smoke 目录属于旧日志竞态截断样本，不能作为性能证据。

**下一步所需资源与负责人（建议）**：

1. 平台/CI 负责人：配置带 `self-hosted, aether-perf-hardware` 标签的隔离双端 Runner（Windows/macOS/Linux，后续 Android/PICO），并在干净、无 dirty 的目标 commit 上构建和部署精确匹配的 `aether-host` / `aether-viewer` 二进制。
2. 运维/平台负责人：部署隔离的 token 鉴权 WAN Relay，在 CI Secrets/Environment 配置 `AETHER_PROBE_URL` 与 `AETHER_PROBE_TOKEN`；准备可控弱网接口（如 Linux `tc netem` 或独立损伤网关）及固定 seed 注入。
3. 硬件/测试负责人：准备第二物理端点、硬件输入注入器、端到端帧 ID/显示/光子时间戳捕获、跨设备硬件时钟校准装置及 SSIM 参考源；提供双端物理校准流程。
4. 媒体/编解码负责人：实现 D3D11 硬件解码帧到 CPU 可读图像的导出，并准备确定性参考帧源，使 `--ssim-reference-dir`/`--ssim-captured-dir` 可产生真实 SSIM 样本。
5. 性能 Harness 负责人：在双端 runner、relay、netem、解码帧导出、硬件输入/光子捕获等外部资源到位后接入执行器并回填真实硬件证据；在此之前保持 6 个硬件 profile 的 `blocked` 分支、`release_gate_eligible=false` 与现有门禁边界不变。
