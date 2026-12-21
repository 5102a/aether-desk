# KR 3.4 构建与发版效率证据（2026-12-21）

本文记录 KR 3.4「构建与发版效率」的有界证据切片：只读审计发版 workflow、用 GitHub 只读 API 数据计算发版耗时基线（P50/P95）、核对重复构建降本现状、在隔离目录执行 15 分钟回滚演练，以及核对 v0.8.5 发布资产的 provenance / 签名 / 校验和覆盖率。全程未 push、未建 PR、未触发任何 workflow 或 release 写操作。

机器可读快照与复算脚本：

- `harness/fixtures/kr34-release-evidence-20261221.json`：从 GitHub 只读 API 摘录的紧凑证据（发版 run 时间戳、资产 digest、attestation 计数、`SHA256SUMS.txt` / `latest.json` 摘要、tag commit）。
- `scripts/kr34_release_metrics.py`：Python 标准库只读复算脚本（不访问网络 / git / 子进程），输出耗时 P50/P95、小样本判定与资产完整性校验；默认读取上述快照。
- `scripts/tests/test_kr34_release_metrics_contracts.py`：离线契约测试（含篡改 digest / 缺失条目 / 缺 attestation / `latest.json` commit 不符等 fail-closed 反例）。
- 原始只读 JSON/TSV 与回滚演练日志保存在仓库外 `aether-desk-private/kr34-evidence/`（`runs-*.json`、`run-<id>.json`、`releases.json`、`attestation-coverage-v0.8.{4,5}.tsv`、`att-verify-latest.json`、`rollback-drill/drill.log`、`rollback-drill/cargo-test-{warm,cold}.log`、`rollback-drill/tamper-check.log`、`rollback-drill/README.md` 等，不进入 Git）。

## 0. 结论摘要

| KR 3.4 验收项 | 目标 | 本次实测 | 判定 |
| --- | --- | --- | --- |
| 发版耗时 | P50 ≤ 30 min、P95 ≤ 60 min | App 发布（`Publish GitHub Release` job 成功）n=6：P50 **25.63 min**、P95 **30.77 min**；仅 `conclusion=success` 的调用方 run n=4：P50 **25.05 min**、P95 **30.77 min** | **观测达标，但样本不足（仅观察，不冻结）**：n=6 < 20 最小冻结样本，按 `docs/CI_METRICS.md` §4 小样本规则只记录观测值 |
| 重复构建降本 | ≥ 50% | API 无 cache hit/miss 遥测；23 个 ≤30s 的 no-op 跳过 run P50=11.0s（抽检 job 全 skipped）；未执行同 commit 冷/热重复构建 A/B | **未验证**（no-op 跳过不等价于缓存/重复构建降本；`cache_hit=unavailable`） |
| 回滚 ≤ 15 min | 隔离演练 ≤ 15 min | 隔离 clone 演练总耗时 **34.03 s**（warm cargo target dir，含 clone / 远端 tag 对齐 / checkout / 资产下载与校验 / gate 单元测试 / `verify.py --static-only` / 定向 `cargo test`）；首次冷 target dir 编译 `cargo test` 耗时 124.66 s，折算首次总耗时约 2.3 min | **部分验证**：本地隔离演练达标；真实生产回滚（发布新 patch 或降级分发）需发布窗口授权，未执行 |
| provenance / 签名 / 校验和 | 100% 覆盖 | 校验和 49/49（v0.8.5 18/18、sdk-v0.8.5 13/13、v0.8.4 18/18）；GitHub build attestation 49/49（其中 v0.8.5 18/18、sdk-v0.8.5 13/13）；`gh attestation verify latest.json` 退出码 0；平台代码签名仅 Android 签名+证书 pin，macOS 为 ad-hoc，Windows 无 Authenticode，iOS 未签名；未生成 SBOM；npm `--provenance` 仅配置层核对 | **部分达成**：校验和与 build provenance 100%；平台代码签名与 SBOM 未达 100% |

## 1. 发版耗时基线

### 1.1 口径

- 数据源：GitHub 只读 API（`gh run list` / `gh run view` / `gh release view`，采集于 2026-12-21），`5102a/aether-desk` 公共仓库。
- App Release 样本：由 `Auto Release on Main`（`auto-release.yml`，`workflow_run`）创建 tag 后复用 `release.yml` 发布 GitHub Release；v0.8.5 例外，因自动 run 在 app source gate 失败，改由手动 `workflow_dispatch` 触发 `auto-release.yml`（run `50582374805`）完成 app 发布。
- 时长定义：调用方 run 的初始 `created_at` → GitHub Release 的 `published_at`（UTC，分钟，nearest-rank P50/P95）。不采用 `updated_at` 是因为 `published_at` 是 release 对外可见时刻：未重跑 run（`attempt=1`）两者仅差 1–5 秒（v0.8.0 4s、v0.8.1 3s、v0.8.5 5s，例：v0.8.5 `published_at=05:10:33Z`、run `updated_at=05:10:38Z`），而重跑 run 的 `updated_at` 反映后续 attempt 完成时刻，比 `published_at` 晚 **26m30s**（v0.8.2 `13:43:46Z`→`14:10:16Z`）、**9m47s**（v0.8.3 `16:01:56Z`→`16:11:43Z`）、**16m07s**（v0.8.4 `17:31:07Z`→`17:47:14Z`），故统一采用 `published_at` 作为对外可见时刻。
- 纳入条件：`Publish GitHub Release` job 结论为 `success` 且 Release 已发布。v0.8.0 / v0.8.1 的调用方 run 总体 `conclusion=failure` 是因为旧的 `Auto-Publish @5102a/aetherdesk-sdk to npm (0.8.x)` 仓库级 npm 发布 job 失败，App Release 本身已成功发布，因此主口径纳入 6 个样本；另给出仅 `conclusion=success` 的 4 个样本作对照。
- 小样本规则：`harness/suites/okr-kr-targets-v1.json` 与 `docs/CI_METRICS.md` §4 规定每 workflow 至少 20 个唯一 run 才能冻结长期目标；低于 20 只作观察记录。
- 重跑与快照更正口径（2026-12-21 复核补正）：原始采集文件 `run-<id>.json`（仓库外 `kr34-evidence/`）用 `gh run view --json` 采集时未包含 `run_attempt` 字段，首版 fixture 因此把 6 条 App Release 的 `attempt` 一律写成 1。本提交用只读 `gh api repos/5102a/aether-desk/actions/runs/<id>` 逐条回查并修正 fixture：v0.8.2 `50303600154`=**3**、v0.8.3 `50327843922`=**2**、v0.8.4 `50344357732`=**2**，v0.8.0 `50231988133`=1、v0.8.1 `50295670510`=1、v0.8.5 `50582374805`=1；SDK 样本补充真实 `attempt`（sdk-v0.8.2=3、sdk-v0.8.3=2、sdk-v0.8.4=2，其余=1）。原始采集文件保留未改；时长仍按初始 `run_created_at` 与 `published_at` 计算，所有耗时与 P50/P95 数值不变。

### 1.2 App Release 样本（n=6）

| Tag | Run ID | attempt | 触发 | 调用方 run 结论 | run created_at (UTC) | Release published_at (UTC) | 耗时 (min) | 备注 |
| --- | ---: | ---: | --- | --- | --- | --- | ---: | --- |
| v0.8.2 | 50303600154 | 3 | workflow_run | success | 2026-12-18T13:19:20Z | 2026-12-18T13:43:46Z | 24.43 | App Publish 于 attempt 1 成功（13:43:49）；旧 npm job 在 attempt 1/2 失败，attempt 3 转绿 |
| v0.8.5 | 50582374805 | 1 | workflow_dispatch | success | 2026-12-20T04:45:30Z | 2026-12-20T05:10:33Z | 25.05 | 自动 run `50568352908` 失败后手动发布；SDK/npm job 为 skipped |
| v0.8.0 | 50231988133 | 1 | workflow_run | failure | 2026-12-18T05:24:24Z | 2026-12-18T05:50:02Z | 25.63 | App 发布成功；旧 npm job 失败 |
| v0.8.1 | 50295670510 | 1 | workflow_run | failure | 2026-12-18T12:30:41Z | 2026-12-18T12:57:54Z | 27.22 | App 发布成功；旧 npm job 失败 |
| v0.8.3 | 50327843922 | 2 | workflow_run | success | 2026-12-18T15:33:42Z | 2026-12-18T16:01:56Z | 28.23 | App Publish 于 attempt 1 成功（16:01:58）；attempt 1 Apple XCFramework job cancelled，attempt 2 补齐 SDK 发布（16:11:42） |
| v0.8.4 | 50344357732 | 2 | workflow_run | success | 2026-12-18T17:00:21Z | 2026-12-18T17:31:07Z | 30.77 | App Publish 于 attempt 1 成功（17:31:09）；attempt 1 Apple XCFramework job cancelled，attempt 2 补齐 SDK 发布（17:47:14） |

统计（nearest-rank）：

| 口径 | n | P50 (min) | P95 (min) | 最小 | 最大 | 判定 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| App Release（`Publish GitHub Release` job success） | 6 | 25.63 | 30.77 | 24.43 | 30.77 | `OBSERVED_PASS_SMALL_SAMPLE` |
| App Release（调用方 run `conclusion=success`） | 4 | 25.05 | 30.77 | 24.43 | 30.77 | `OBSERVED_PASS_SMALL_SAMPLE` |

v0.8.5 发布事务内部耗时分解（run `50582374805`，04:45:30Z → 05:10:38Z）：`source` gate 04:45:45→04:50:43（298s）；`linux-x86_64` 04:50:47→05:01:41（654s）；`iOS unsigned` 04:50:46→04:56:12（326s）；`android-arm64 APK` 04:50:47→05:03:05（738s）；`macos-x86_64` 04:50:47→05:04:25（818s）；`windows-x86_64` 04:50:46→05:08:02（1036s）；`macos-arm64` 04:50:48→05:09:50（1142s）；`Publish GitHub Release` 05:09:53→05:10:37（44s，其中 Attest 05:10:20→05:10:23、Create release 05:10:23→05:10:34）。

关键异常记录：

- 自动发布 run `50568352908`（2026-12-20T02:05:06Z→02:14:03Z，约 8.95 min，`conclusion=failure`）：失败 job 为 `Auto-Publish App Release (v0.8.5) / source`，步骤 `Validate release source` 报 `ValueError: Mobile RN app.json version must match the release tag`——commit `4db11e58` 的 `apps/mobile-rn/app.json` 仍是 0.8.4 / versionCode 84，而 Cargo/Gradle 已为 0.8.5。同 run 内 npm 0.8.5 与 `sdk-v0.8.5` 发布成功（`sdk-v0.8.5` published 02:14:00Z）。
- 修复 PR #79（`4c0081b5`）对齐 `app.json` 到 0.8.5 / 85 后，手动 run `50582374805` 成功发布 App v0.8.5。
- 同一 commit `4c0081b5` 上另有 `50582031954`（04:41:27→04:41:36，9s，`workflow_run`）：由于 tag 尚未由有效版本创建/发布条件不满足，所有发布 job 为 `skipped`。
- 重跑 run `50303600154`（v0.8.2，`run_attempt=3`）：attempt 1 的 `Publish GitHub Release` 于 13:43:49 已成功发布 App，但仓库级旧 npm job `Auto-Publish @5102a/aetherdesk-sdk to npm (0.8.2)` 13:19:51 失败；attempt 2 npm 仍失败（14:00:28）；attempt 3 npm 14:10:15 成功，run 于 14:10:16 转绿。`sdk-v0.8.2` 在 attempt 1 13:32:46 已发布，不受后续 npm 重跑影响。
- 重跑 run `50327843922`（v0.8.3，`run_attempt=2`）与 `50344357732`（v0.8.4，`run_attempt=2`）：attempt 1 的 App Publish 均成功（16:01:58 / 17:31:09），但 `Auto-Publish Native SDKs ... / Assemble & Verify Apple Unified Swift SDK (XCFramework)` job 被 `cancelled`；attempt 2 重跑后 Apple XCFramework 成功，`Publish Independent SDK GitHub Release` 分别于 16:11:42 / 17:47:14 成功（SDK `published_at` 16:11:40 / 17:47:12）。

### 1.3 历史直接 `release.yml` 样本（v0.8.0 之前，n=4）

| Tag | Run ID | 触发 | 结论 | run created_at (UTC) | Release published_at (UTC) | 耗时 (min) | 备注 |
| --- | ---: | --- | --- | --- | --- | ---: | --- |
| v0.7.0 | 49126719353 | workflow_dispatch | success | 2026-12-13T15:17:14Z | 2026-12-13T15:34:58Z | 17.73 | |
| v0.6.1 | 49105857269 | workflow_dispatch | success | 2026-12-13T11:49:12Z | 2026-12-13T12:06:58Z | 17.77 | |
| v0.6.0 | 49094781009 | workflow_dispatch | success | 2026-12-13T09:49:33Z | 2026-12-13T10:07:45Z | 18.20 | |
| v0.5.1 | 48875331893 | workflow_dispatch | success | 2026-12-11T21:04:07Z | 2026-12-11T21:29:04Z | 24.95 | `attempt=2`（首轮失败后重跑；时长按初始 `created_at` 计） |

统计：n=4，P50 17.77 min、P95 24.95 min（`OBSERVED_PASS_SMALL_SAMPLE`）。v0.8.0 起稳定版 App 发布改由 `Auto Release on Main` 的 reusable `workflow_call` 驱动，因此 `release.yml` 直接运行仅保留在该历史窗口，也是冻结目标中小样本 workflow 之一。

### 1.4 SDK 稳定版与 canary 样本（观测）

稳定版 SDK（n=8，`published_at - run_created_at`）：P50 15.23 min、P95 46.85 min（最小 8.90 = sdk-v0.8.5，最大 46.85 = sdk-v0.8.4），`OBSERVED_PASS_SMALL_SAMPLE`。

| Tag | Run ID | 触发/workflow | published_at (UTC) | 耗时 (min) |
| --- | ---: | --- | --- | ---: |
| sdk-v0.8.5 | 50568352908 | auto-release / workflow_run | 2026-12-20T02:14:00Z | 8.90 |
| sdk-v0.8.1 | 50295670510 | auto-release / workflow_run | 2026-12-18T12:43:11Z | 12.50 |
| sdk-v0.8.2 | 50303600154 | auto-release / workflow_run | 2026-12-18T13:32:46Z | 13.43 |
| sdk-v0.8.0 | 50231988133 | auto-release / workflow_run | 2026-12-18T05:39:38Z | 15.23 |
| sdk-v0.6.1 | 49099959786 | sdk-release.yml / push | 2026-12-13T11:10:27Z | 25.03 |
| sdk-v0.7.0 | 49126619413 | sdk-release.yml / push | 2026-12-13T15:52:41Z | 36.38 |
| sdk-v0.8.3 | 50327843922 | auto-release / workflow_run | 2026-12-18T16:11:40Z | 37.97 |
| sdk-v0.8.4 | 50344357732 | auto-release / workflow_run | 2026-12-18T17:47:12Z | 46.85 |

SDK canary（n=5）：P50 10.92 min、P95 13.68 min（最小 7.93 = canary.34，最大 13.68 = canary.36），`OBSERVED_PASS_SMALL_SAMPLE`。

重跑影响：`sdk-v0.8.3`（37.97 min）与 `sdk-v0.8.4`（46.85 min）的发布发生在 attempt 2，其 `published_at - run_created_at` 时延包含 attempt 1 被 cancelled 的 Apple XCFramework 构建与手动重跑等待，应视为含重跑等待的观测值而非单次干净构建耗时；`sdk-v0.8.2`（13.43 min）在 attempt 1 已发布，后续 npm 重跑不影响其时延；历史直发 v0.5.1 亦为 `attempt=2`。

### 1.5 判定

- 样本内观测满足 P50 ≤ 30 min、P95 ≤ 60 min（App n=6：25.63 / 30.77 min；strict n=4：25.05 / 30.77 min）。
- 但 n=6（或 4）远低于 20 个唯一 run 的冻结门槛，按冻结目标与 `docs/CI_METRICS.md` 红线，**不得宣称长期目标已冻结达成**；应标注为「小样本观测达标，仅观察」。
- 记录失败/重跑：v0.8.5 首次自动发布因版本面漂移失败（修复提交 `4c0081b5`）；v0.8.2（`run_attempt=3`）attempt 1 App Publish 成功但旧 npm job 失败、attempt 1/2 npm 失败后 attempt 3 转绿；v0.8.3/v0.8.4（`run_attempt=2`）attempt 1 App Publish 成功但 Apple XCFramework job 被 cancelled、SDK 仅在 attempt 2 发布；v0.8.0/v0.8.1 存在旧 npm job 失败（随后由 `Auto-Publish Native SDKs` 发布成功）；v0.5.1 直接发布为 `attempt=2`。App 耗时均以 attempt 1 的 App 首次成功发布时刻计，不受上述重跑影响；SDK 稳定版 sdk-v0.8.3/sdk-v0.8.4 时延包含被取消尝试与手动重跑等待。

## 2. 重复构建降本（≥ 50%）

### 2.1 现有机制审计（`.github/workflows/`）

- **tag/版本未变跳过**：`auto-release.yml` 在 `prepare` 检测 `HAS_APP_TAG` / `HAS_SDK_TAG`，已有 tag 时不再重复创建/发布；App/SDK 发布 job 走 `needs.prepare.outputs` 条件跳过。v0.8.0+ 的重复无变更 run 因此只执行 `prepare` 即结束。
- **SDK canary 变更检测**：`auto-release.yml:118-153` 用 `git diff --name-only LAST_SDK_TAG..HEAD` 区分 `NATIVE_CHANGED`（`crates/`、`Cargo.toml`、`Cargo.lock`、`.cargo/`、Android SDK、`sdk/(apple|c|linux|python)/`、构建脚本）与 `NPM_CHANGED`（`sdk/js/`）；仅文档/CI/桌面 UI 变更时不重建 4 平台 native SDK，只按需构建 npm SDK。
- **缓存配置存在**：`release.yml` 使用 `actions/cache`（`~/.cargo/registry/{index,cache,src}`，key `cargo-registry-${{ hashFiles('Cargo.lock') }}`）、`Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3`（`key: release-${{ matrix.artifact_target }}-v3`）与 `actions/setup-node` 的 `cache: "pnpm"`；`sdk-release.yml` 同等配置。
- **共享与并行**：`release.yml` 四平台 matrix 并行构建、`release-notices` 单次生成第三方 notices 并复用、`publish-release` 单 job 汇总校验与 attest。

### 2.2 观测与判定

- 23 个时长 ≤30s 的 `Auto Release on Main` `workflow_run` 短 run（样本来自最近 100 条 run 列表）：P50 **11.0 s**、P95 **16.0 s**；抽检 `50582031954`（9s）与 `50584746103`（11s）所有发布 job 均为 `skipped`。按 App P50 25.63 min 折算的「跳过路径」时间节省为 99.28%，但这只是**不构建**，不是重复构建的缓存/加速收益。
- 同 commit `4c0081b5` 的 `50582031954`（9s，全 skipped）对比手动发布 run `50582374805`（25.05 min），同样属于「跳过 vs 首次发布」，构不成冷/热构建 A/B。
- GitHub Actions run/attempt/job API 不提供缓存命中率（与 `harness/suites/okr-kr-targets-v1.json` 中 `cache_hit.status=unavailable` 一致）；本次未执行会触发发布写操作的重复构建实验。
- **判定：未验证**。目标 ≥50% 无法从只读 API 数据证实，脚本明确输出 `verdict=UNVERIFIED`，不将跳过路径比例冒充达标。

### 2.3 可复现测量方案（后续有界切片）

1. 在 `release.yml` 增加仅手动 `workflow_dispatch` 的 `measure_only` 输入（不创建 tag/release、不 push，不上传发布资产），在隔离分支/评审环境对同一 commit 连续执行两次 build matrix。
2. 记录两次运行的各 job 时长（`completed_at - started_at`）与关键 step 时长；从 job 日志提取 `Swatinem/rust-cache` / `actions/cache` 的 `Cache restored from key` 或 `Cache not found` 行，作为缓存命中代理。
3. 指标：`duplicate_build_saving_pct = (1 - warm_p50 / cold_p50) * 100`，要求 ≥ 50%，并同时保留 n 与原始日志；若样本不足以 20 次则只观察不冻结。特别注意：不得为提速删减测试/门禁/矩阵平台。

### 2.4 重复构建降本可执行 A/B 测量方案（当前未执行，verdict 仍为 UNVERIFIED）

本节给出下一有界切片可直接执行的冷/热重复构建 A/B 协议；在真实取得达标样本并通过独立复核前，不得把本方案或 §2.2 的 no-op 跳过比例当作 ≥50% 达标证据。

1. **固定输入**
   - 同一固定 commit（如 `v0.8.5` peeled `4c0081b57b72d590644b8e5d2095c147bc41d62b`），A/B 两臂必须同 commit SHA、同 workflow 文件内容（记录 `release.yml`/`sdk-release.yml` blob SHA）、同 runner 类型与规格（逐 job 记录 `runner_name`/`runner_group`/镜像 `Image`/`Version`）。
   - 构建范围取完整 `release.yml` build matrix（linux/windows/macos-x86_64/macos-arm64 installer、iOS unsigned、Android APK）及 `sdk-release.yml` 全部目标（Apple XCFramework、Android AAR、Desktop C99+Python、npm SDK），不删减任何 job/step/测试/平台/门禁。
   - 隔离执行：仅通过手动 `workflow_dispatch` 的 `measure_only` 输入（或等价 fork/独立演练仓）运行，不创建 tag/release、不 push、不上传发布资产、不运行 attest/发布 job；禁止在真实发布窗口对生产发布流程做实验。
2. **冷/热定义与缓存命中证据**
   - 冷（cold）：运行前清除相关 GitHub Actions cache（或使用全新 cache key/禁用 restore），使 `Swatinem/rust-cache`、`actions/cache`（cargo registry）与 `setup-node` pnpm cache 全部未命中；以 job 日志 `Cache not found` / 无 restore 记录确认。
   - 热（warm）：紧接同一 commit、同一 runner 类型、同一 cache key 再跑一次，确认 `Cache restored from key` 等命中日志并记录恢复的 key 与缓存体积。
   - 命中判定完全以 job 日志为准；热臂未命中或冷臂意外命中则该 pair 作废重测。
3. **样本量与统计口径**
   - 配对单位：同一 commit 上「一次冷 + 紧随一次热」为一个 pair；至少 n=10 pairs（20 次运行），目标 n=20 pairs 达到与 §1 相同的冻结门槛；n<20 仅报观测值，不冻结 PASS。
   - 时长口径：主口径取构建矩阵 wall-clock（`run_started_at` → 最晚构建 job `completed_at`，排除排队等待），同时报告 job/step 级 `completed_at - started_at` 明细；用 nearest-rank 计算冷、热各自的 P50/P95，以及每 pair 节省率 `saving_i=(1-warm_i/cold_i)*100%` 的中位数与分布。
   - 判定规则：P50 节省 ≥50% 且无系统性反向（例如 P95 下界或最差有效 pair 接近 0）方可判观测达标；若 P50 ≥50% 但离散度跨越阈值，判「未稳定达标」，不得写 PASS。异常 pair（GitHub 排队 >5 分钟、runner 镜像更新、cache service 故障）单列并写明剔除依据，不得静默剔除。
4. **交替顺序与污染控制**
   - 顺序交替：pair 间交替 `cold→warm` 与 `warm→cold`（确认后者 warm 命中前一 pair 的缓存），或随机化冷/热先后，以抵消时间段漂移；记录每次 run 的 id、attempt、起止时间与队列延迟。
   - 污染控制：避开工作日高峰与仓库并发 CI/发布高峰；同一 cache key 在测量窗口内不得有其它 workflow 并发运行；runner 镜像版本变化即作废该 pair；另测至少 2 组同臂重复（cold-cold 或 warm-warm）估计噪声基线。
   - 噪声预期：GitHub-hosted runner 时长存在分钟级波动（量级需由同臂重复实测确定），只有冷热差值显著大于同臂变异系数时才可归因于缓存复用。
5. **产物与禁止事项**
   - 产物：仓库外保存每次运行的 run/job/step 时间 JSON 与关键日志摘录、pair 汇总表（cold_min、warm_min、saving_pct）及复算输入；n 达标并独立复核前，`scripts/kr34_release_metrics.py` 维持 `verdict=UNVERIFIED`。
   - 禁止：修改 workflow 语义或减少测试/门禁/平台来制造节省；用 no-op 跳过路径（§2.2）冒充重复构建；伪造/手改 GitHub 时间戳；用不同 commit、不同 runner 类型或不同 cache key 拼 pair；在未隔离的真实 release 流程创建 tag/release 或上传产物。

## 3. 回滚演练与 Runbook

### 3.1 版本与 tag 现状（重要发现）

- 当前 worktree 的本地 `v0.8.5` tag 指向陈旧对象 `cb879e6` → peeled `4db11e58`（PR #76 的 commit，`app.json` 仍是 0.8.4 / 84），与远端不一致；远端真实 tag 为 annotated `b81e9d081700fe3af1f7b1c0f96df12e247d601b` → peeled `4c0081b57b72d590644b8e5d2095c147bc41d62b`（PR #79 `fix(release): align app version surface to 0.8.5`），与 `latest.json.commit`、发布 run `50582374805` 的 `headSha` 一致。`git fetch --dry-run --tags origin` 报 `would clobber existing tag`。
- 本次未修改 worktree 的 tag；隔离演练在临时 clone 中从 GitHub 重新 fetch `refs/tags/v0.8.5` 与 `refs/tags/v0.8.4` 对齐远端（`git ls-remote` 结果：v0.8.5 `b81e9d08…`→`4c0081b5…`；v0.8.4 `9de492f4…`→`8393dbb6…`）。
- 远端 v0.8.5 tag 为 `github-actions[bot]` 创建的 annotated tag，message 为 `AetherDesk v0.8.5`，**无 GPG 签名**（Git tags API 无签名块）。
- 维护者后续如需本地发布 tag 与远端一致，需在非本次作业范围内执行强制对齐 tag；本切片不改动。

### 3.2 回滚约束与 Runbook

`.github/workflows/release/README.md` 与 `release.yml:598-614` 明确：workflow **拒绝覆盖已有 release 或 draft**（`Refusing to replace an existing release or draft.`），修正必须使用新的评审版本；回退 workflow 代码不会撤回已发布资产。

推荐回滚路径（发布后）：

1. **止血与范围确认**：核对 `latest.json`（tag/version/commit 与 release asset digest）确认受影响版本；记录事件 commit。
2. **策略 A（推荐，符合 workflow 约束）**：在 `main` 上 `git revert` 问题提交并走正常评审流程，提升 patch 版本（如 `v0.8.6`）后按 `auto-release.yml` / `release.yml` 重新发布；或由维护者手动 `workflow_dispatch` 指定修复后的 tag。不得尝试覆盖 `v0.8.5` 资产或 draft。
3. **策略 B（客户端降级/止损）**：让受影响用户安装已知良好 `v0.8.4`（远端 peeled commit `8393dbb6f35efb5f6af06cc5bd245b595ea975ed`）并校验：
   - `sha256sum -c SHA256SUMS.txt`（PowerShell 用 `Get-FileHash -Algorithm SHA256` 对照）；
   - `gh attestation verify SHA256SUMS.txt --repo 5102a/aether-desk`（或对具体资产执行，使用 `--source-digest 8393dbb6…`）；
   - 核对 `latest.json` 中 `tag=v0.8.4`、`version=0.8.4`、`commit=8393dbb6…`。
   注意：客户端 updater 如何消费 `latest.json`（是否支持切换到旧版本/独立通道）本次未审计，需另行确认后才能依赖策略 B 作为自动回滚。
4. **配置与数据兼容**（`crates/aether-core/src/app_config.rs`）：
   - 两版本 `CURRENT_CONFIG_SCHEMA_VERSION = 2`，`schema_version` 相同。
   - v0.8.5 新增 `DeskAppConfig.disable_os_input`（`#[serde(default)]`，默认 `false`）；结构体无 `deny_unknown_fields`，因此 v0.8.4 加载 v0.8.5 写出的配置会忽略未知字段并成功读取。
   - 降级回 v0.8.4 后再保存会丢失 `disable_os_input` 设置（升级回 v0.8.5 需重新设置）。
   - `LocalAgentConfig` 预设默认 `auto_approve` 在 v0.8.4 为 `true`、v0.8.5 改为 `false`；降级会恢复旧默认（安全语义回退），需在回滚公告中说明。
5. **演练后清理**：删除临时 clone / 临时资产目录，确认未修改工作树 tag 与远端。

### 3.3 隔离演练记录（2026-12-21）

环境：Windows + Git Bash；隔离目录为仓库外 `aether-desk-private/kr34-evidence/rollback-drill/`（临时 clone `repo/`、`v085-assets/`、`v084-assets/`）；Python 全程 `PYTHONDONTWRITEBYTECODE=1 python -I -B`；无 push、无 tag 远端写、无 GUI/服务启动。演练日志：`rollback-drill/drill.log`；文件索引与更正说明见 `rollback-drill/README.md`、`rollback-drill/INDEX.md`。

| 步骤 | 命令（摘要） | 退出码 | 耗时 |
| --- | --- | ---: | ---: |
| 0. 隔离 clone | `git clone --no-hardlinks <worktree> <tmp>/repo` | 0 | 1255 ms |
| 1. 对齐远端 tag | `git fetch --force https://github.com/5102a/aether-desk.git refs/tags/v0.8.5:refs/tags/v0.8.5 refs/tags/v0.8.4:refs/tags/v0.8.4` | 0 | 2480 ms |
| 2. 模拟当前发布 v0.8.5 | `git checkout --detach v0.8.5` | 0 | 420 ms |
| 3. 下载 v0.8.5 校验文件 | `gh release download v0.8.5 --pattern SHA256SUMS.txt --pattern latest.json` | 0 | 2881 ms |
| 4. 模拟回滚到 v0.8.4 | `git checkout --detach v0.8.4` | 0 | 313 ms |
| 5. 下载 v0.8.4 校验文件 | `gh release download v0.8.4 --pattern SHA256SUMS.txt --pattern latest.json` | 0 | 2796 ms |
| 6. cargo 元数据离线解析 | `cargo metadata --offline --locked --format-version 1` | 0 | 868 ms |
| 7. release gate 离线 fixtures | `python -I -B -m unittest discover -s .github/workflows/release -t .github/workflows/release -p test_gate.py -v` | 0 | 600 ms |
| 8. 静态门禁 | `python -I -B scripts/verify.py --static-only` | 0 | 2434 ms |
| 9. 受影响包定向测试（warm） | `cargo test --offline --locked -p aether-core --lib app_config::tests` | 0 | 19980 ms |
| **合计（第 0–9 步）** | | | **34027 ms（34.03 s）** |
| 附：首次冷 target dir 同测试 | 同一命令（target dir 为空，依赖首次编译） | 0 | 124660 ms（8 passed; 0 failed; 44 filtered） |

证据落盘（仓库外 `rollback-drill/`，均保留原始文件）：`drill.log` 记录第 0–9 步全过程；`cargo-test-warm.log` 为从 `drill.log` 第 51–72 行原样提取的 warm 输出（`Finished ... in 17.96s`、`test result: ok. 8 passed ... finished in 1.19s`）；`cargo-test-cold.log` 为首次冷 target dir 输出（`Finished ... in 2m 02s`、`finished in 1.31s`）；原 `cargo-test.log` 与 `cargo-test-cold.log` 字节完全相同（md5 `f4df13beae95cde425380f43d6b172b1`），是冷输出的重复副本而非 warm 输出，保留原文件并在 `README.md`/`INDEX.md` 中更正。

核验结果：

- 版本面一致：
  - v0.8.5（`4c0081b5…`）：Cargo 0.8.5；Gradle `versionCode=85, versionName="0.8.5"`；RN `0.8.5/85`；Python SDK 0.8.5；JS SDK 0.8.5。
  - v0.8.4（`8393dbb6…`）：Cargo 0.8.4；Gradle `versionCode=84, versionName="0.8.4"`；RN `0.8.4/84`；Python SDK 0.8.4；JS SDK 0.8.4。
- 资产与清单校验：
  - v0.8.5 `SHA256SUMS.txt` sha256 `5c18a44b5ea4111f2aaa15436ad0e810aee59ed72374133caadd7a3cd2dbc6e9`，与 release asset digest 一致；`latest.json` sha256 `338edf54931b889c5f53d9877484f56248c592ed09ca993cab8b21c691a928dd`，`sha256sum -c`（`latest.json: OK`）通过；`latest.json` 指向 `v0.8.5 0.8.5 4c0081b5…`。
  - v0.8.4 `SHA256SUMS.txt` sha256 `07d307ff3c9ac7a1793c9458b600643a4c316a1f0a0b8b2f7a69f39c22b9c06b`，与 release asset digest 一致；`latest.json` sha256 `2ab49184404cb83ab6e4428b4a443c545d7148bebb05fd5f7fc01b93c123b0c4`，`sha256sum -c` 通过；`latest.json` 指向 `v0.8.4 0.8.4 8393dbb6…`。
  - 负向探针：复制 `latest.json` 追加 1 字节后按 `SHA256SUMS.txt` 校验失败（`TAMPER_CHECK=FAILED_AS_EXPECTED`）；原 `drill.log` 仅记 `rc_nonzero` 未记命令与精确 rc，2026-12-21 在隔离临时目录补测 `sha256sum --strict -c SHA256SUMS.txt` 得到 `rc=1`，命令与输出见 `rollback-drill/tamper-check.log`。
- `test_gate.py`：离线 fixtures 全通过（stdout/stderr 见 `drill.log`）。
- `verify.py --static-only`：`PASS [static-guards] 0 violations`。
- `cargo test -p aether-core --lib app_config::tests`：8 passed / 0 failed / 44 filtered，覆盖 v1 配置加载、备份恢复、relay 凭据密封等现有配置兼容测试。

演练未覆盖：完整桌面 app 构建与打包、macOS 签名/公证、Android APK 本地重签名验证、真实安装/降级运行、真实发布新 patch 版本（均涉及重型构建或写操作/发布授权）。因此判定为「本地隔离演练完成，生产回滚未验证」。

## 4. Provenance / 签名 / 校验和覆盖

### 4.1 资产完整性汇总（脚本 `verify_assets` 复算，全部 fail-closed 通过）

| Release | 资产数 | SHA256SUMS 覆盖 | Build attestation 覆盖 | latest.json 校验 |
| --- | ---: | ---: | ---: | --- |
| `v0.8.5` | 18 | 18/18（100%，17 行 + `SHA256SUMS.txt` 自身摘要） | 18/18（100%） | 摘要、tag/version/commit、8 个资产 digest 匹配 |
| `sdk-v0.8.5` | 13 | 13/13（100%，12 行 + 自身摘要） | 13/13（100%） | 无 `latest.json` |
| `v0.8.4`（回滚目标） | 18 | 18/18（100%） | 18/18（100%，本次补查） | 摘要、tag/version/commit、8 个资产 digest 匹配 |
| **合计** | **49** | **49/49（100%）** | **49/49（100%）** | 两版均通过 |

逐条核对方法：

- 从 `gh api repos/5102a/aether-desk/releases/tags/<tag>` 或 `releases.json` 取每个资产的 `name` 与 `digest`；下载对应 release 的 `SHA256SUMS.txt` 后解析每行 `<sha256>  <filename>`，与资产 digest 表单逐项比对；`SHA256SUMS.txt` 自身摘要与 release asset digest 比对；`latest.json` 的摘要、`tag`、`version`、`commit`（等于远端 peeled tag commit）与 `assets.*.archive_sha256/installer_sha256` 与 `SHA256SUMS.txt` 比对。
- provenance 覆盖：对每个资产调用 `gh api repos/5102a/aether-desk/attestations/sha256:<digest>` 统计 `.attestations|length`，要求 ≥1。注意 `LICENSE-APACHE`、`LICENSE-MIT`、部分 `third-party-notices` / `THIRD_PARTY_NOTICES.txt` 因内容相同在多个 release 中共享 digest，API 返回多条聚合 attestation（如 26/23/9 条），不代表单一 release 专属数量；所有 49 个资产均 ≥1。
- 发布 workflow 在 `publish-release` job 内执行 `(cd release-assets && sha256sum --strict -c SHA256SUMS.txt)`，随后 `actions/attest-build-provenance@e8998f949152b193b063cb0ec769d69d929409be # v2.4.0`（`subject-path: release-assets/*`，`id-token: write`、`attestations: write`），最后 `gh release create ... --verify-tag` 且先检查同名 release 已存在则拒绝。

### 4.2 签名与 provenance 现状

| 面 | 现状 | 证据/说明 |
| --- | --- | --- |
| GitHub build provenance（Sigstore attestation） | **已覆盖** 49/49 资产 | 对 `latest.json` 运行 `gh attestation verify latest.json --repo 5102a/aether-desk --format json` 退出码 0：signer `https://github.com/5102a/aether-desk/.github/workflows/release.yml@refs/heads/main`，`githubWorkflowName=Auto Release on Main`，`githubWorkflowSHA=4c0081b57b72d590644b8e5d2095c147bc41d62b`，`githubWorkflowTrigger=workflow_dispatch`，`runnerEnvironment=github-hosted`；`latest.json` 为 v0.8.5 run `50582374805` 发布 |
| Git tag 签名 | **未签名** | 远端 `v0.8.5` 为 `github-actions[bot]` annotated tag，无 GPG 签名块 |
| Android APK | **已签名 + CI 证书 pin 校验** | `release.yml` `build-android` 需要 4 个 `ANDROID_*` secret + repo var `ANDROID_CERT_SHA256`，`gate.py signing` / `verify_android` 比对证书 pin；发布 APK 字节本次未在本地用 `apksigner`/`keytool` 复核 |
| macOS（.dmg/.app） | **ad-hoc 签名（非 Developer ID，未公证）** | `packaging/macos/create-dmg.sh:81-90`：CI 无本地签名身份时 `SIGN_IDENTITY="-"`，`codesign --force --deep --sign "$SIGN_IDENTITY"` |
| Windows（.exe/.tar.gz） | **无 Authenticode 代码签名** | workflow/打包脚本未发现 signtool/osslsigncode 步骤 |
| iOS | **unsigned 构建** | `build-ios` 复用 `ios-device.yml` 未签名 arm64 构建，作为验证 job |
| SBOM | **未生成** | `release.yml` / `auto-release.yml` 无 CycloneDX/SPDX/syft 等步骤；`latest.json` 无 sbom 字段；publish 仅 `attest-build-provenance` |
| npm provenance | **配置存在，未验证 registry 侧** | `auto-release.yml:241` `npm publish ... --provenance`（`id-token: write`）；本次未查询 npm registry attestations |
| Release 不可变性 | `immutable=false` | `gh api releases/tags/v0.8.5` 返回 `immutable: false`；workflow 层面拒绝覆盖已有 release/draft |

## 5. 缺口与后续有界建议

1. **真实重复构建降本测量**（当前 `UNVERIFIED`）：按 §2.3 增加不发布的测量输入或从历史 job 日志提取缓存命中，取得同 commit 冷/热重复构建样本后再判定 ≥50%，不要用 no-op 跳过比例替代。
2. **SBOM 纳入 provenance**：在 `release.yml` 的 `release-assets` 阶段生成 CycloneDX/SPDX SBOM 并随资产一起 `attest-build-provenance` 与写入 SHA256SUMS；需修改 `.github/workflows/`（governance 路径），应另立有界切片并评审。
3. **代码签名补齐**：Windows Authenticode、macOS Developer ID + notarization 需要证书/秘密与 runner 支持（涉及外部凭据与成本），本次只读范围未改动；Android 发布 APK 可增加发布后 `apksigner verify --print-certs` 独立复核脚本。
4. **npm registry provenance 核对**：查询 `@5102a/aetherdesk-sdk@0.8.5` 的 npm attestation 并与 `sdk-v0.8.5-npm.tgz` digest 对齐。
5. **版本面门禁前置**：v0.8.5 首次自动发布失败源于 `apps/mobile-rn/app.json` 未随 Cargo/Gradle 同步；`scripts/cut-release.ps1` 仅 bump `Cargo.toml`/`Cargo.lock`，建议在 cut-release 或 release source gate 前统一检查全部版本面并给出修复提示（本次仅在文档披露，未改脚本）。
6. **本地 tag 漂移处理**：worktree 的本地 `v0.8.5` 仍指向旧 commit；维护者在需要本地校验 tag 前应对齐远端 tag，避免用陈旧 tag 做发布/对比。
7. **生产回滚演练**：本次只做隔离目录演练；真实发布窗口内的回滚（新 patch 版本或降级分发）需维护者授权并另行验证。

## 6. 复算命令与验证结果

```powershell
# 只读复算（默认读取 fixture，不访问网络）
python -I -B scripts/kr34_release_metrics.py
python -I -B scripts/kr34_release_metrics.py --json
python -I -B scripts/kr34_release_metrics.py --self-test

# 契约测试（CI 通过 unittest discover scripts/tests -p "test_*contracts.py" 自动执行）
python -I -B -m unittest discover -s scripts/tests -p "test_kr34*contracts.py" -v

# 静态与元门禁（提交后）
python -I -B scripts/verify.py --static-only
python -I -B scripts/meta_gate.py --base origin/main --head HEAD --branch feat/mainline-kr34-release-evidence
python -I -B scripts/verify_sdk_contracts.py --check
python -I -B -m unittest discover -s scripts/tests -p "test_*contracts.py"
```

说明：本机所有 Python 调用均设置 `PYTHONDONTWRITEBYTECODE=1` 且使用 `-I -B`，不写 `__pycache__`。上述命令的实际退出码记录在回执与 `scripts/tests/test_kr34_release_metrics_contracts.py` 执行输出中；提交后验证结果见交付回执。

## 7. 诚实边界

- 全程只读 GitHub API 与仓库文件；未 push、未开 PR、未合并、未创建/修改 tag 或 release、未触发 workflow、未启动真实 `aether-host`/`aether-viewer` 或任何服务/GUI。
- 发版耗时为小样本观测（n=6），未达 20 个唯一 run 冻结门槛；不宣称长期达标。
- 重复构建降本未验证：GitHub API 不暴露 cache hit/miss，且未执行重复构建 A/B。
- 回滚仅本地隔离演练（34.03 s warm / 约 2.3 min 含首次冷编译），未执行真实生产发布或客户端降级。
- 校验和与 GitHub build attestation 已逐资产核对（49/49），但大二进制文件未逐字节下载重算；发布 APK 签名、macOS 签名/公证、Windows Authenticode、iOS 签名、npm registry provenance、SBOM 均未在本地验证或未覆盖。
- 原始只读证据在仓库外保留用于复核，不进入 Git；仓库内 fixture 为其中可复算字段的脱敏摘录。
