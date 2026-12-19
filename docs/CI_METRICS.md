# CI/CD 效率度量（OKR-01 / KR 3.4）

本文说明 `harness/ci_metrics.py` 的只读采集方式、KR 3.4 指标定义、真实 GitHub Actions 首版基线、局限性以及尚未确认的正式目标。

## 1. 工具与数据来源

入口：

```powershell
python -B harness/ci_metrics.py --window 30 --no-proxy --workers 4 --timeout 30 --json-out artifacts/ci-metrics-live-20261219-recheck.json
python -B harness/ci_metrics.py --fixture harness/fixtures/ci-metrics-v1.json --json-out artifacts/ci-metrics-fixture-v1.json
```

`harness/ci_metrics.py` 只调用 `gh api` 的只读 GET 端点，不执行 workflow dispatch、rerun、修改仓库或发布操作。支持 `--workflow`（可重复或逗号分隔）、`--window`（天数）、`--json-out`、`--repo`、`--fixture`、`--gh`、`--timeout`、`--no-proxy`、`--workers` 与 `--skip-merge-lookup`。默认仓库为 `5102a/aether-desk`，默认工作流为 `ci.yml`、`sdk-release.yml`、`release.yml`、`auto-release.yml`。

真实模式依次读取：

- `GET repos/{repo}/actions/workflows?per_page=100`：工作流清单及 workflow ID。
- `GET repos/{repo}/actions/workflows/{id}/runs?created=>=cutoff&per_page=100&page=N`：按 `--window` 截止时间分页读取运行记录（最多 20 页，100 条/页）。
- `GET repos/{repo}/actions/runs/{run_id}/attempts/{attempt}`：列表 API 通常只返回每个 run 的最新 attempt；脚本对 `run_attempt > 1` 的历史 attempt 补查，用于重跑/flaky 统计。
- `GET repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100&page=N`：读取各 attempt 下 job 的开始、结束与结论。
- `GET repos/{repo}/commits/{sha}/pulls`（可用 `--skip-merge-lookup` 跳过）：为 release/SDK canary 运行查询同一 SHA 的 PR `merged_at`，用于合并到 canary 的 lead time；最多查询 50 个唯一 SHA，失败会写入 `warnings`，不伪造缺失值。

脚本保存每条 API 请求的 `receipt`（命令、退出码、耗时等）和 `data_source.endpoints`。如 `gh` 未登录、限流、网络不可达、字段缺失或 API 返回非预期结构，会输出结构化 `blocked` 报告，写明原因、命令和退出码，并以非零退出码返回；fixture 模式同样支持 `blocked` 结构。

## 2. KR 3.4 指标口径

每个 workflow 的 `metrics.workflows` 记录 `samples`/`unique_runs`、`attempt_samples`、`duration_seconds`、`queue_seconds`、`outcomes`、`reruns` 以及按 `jobs` 聚合的明细；每个 job 也计算时长、排队和结果分布。`samples`/`unique_runs` 与结果率、最长路径耗时都按唯一 run 的最终 attempt 计算；`attempt_samples` 与 `reruns` 保留所有 attempt 供重跑/flaky 审计。`sample_counts.workflow_runs` 是原始 attempt 记录数，`sample_counts.unique_run_ids` 是唯一 run 数。

- **Workflow 时长**：对每个唯一 run 取其最大 `run_attempt`（最终 attempt），计算 `run.updated_at - run.run_started_at`（缺失 start 时回退 `created_at`），单位秒。
- **Workflow 排队时间**：最终 attempt 的 `run.run_started_at - run.created_at`。
- **Job 时长**：最终 attempt 的 `job.completed_at - job.started_at`；**Job 排队时间**：最终 attempt 的 `job.started_at - job.created_at`。
- **分位数**：使用 nearest-rank 的 P50/P95，样本为空时明确为 `null`，不插值或估算。
- **结果率**：按唯一 run 的最终 conclusion 统计 success、failure、cancelled、skipped、other 及各自比例；`failure` 包含 `failure`、`timed_out`、`startup_failure`，`cancelled` 兼容 `cancelled`/`canceled`。
- **重跑与 flaky proxy**：`runs_with_attempt_gt_1` 统计唯一 run 中最大 attempt 大于 1 的数量；`failed_then_success_reruns`/`flaky_proxy` 统计先前 attempt 为 failure/cancelled/timeout/startup_failure、后续 attempt 为 success 的唯一 run 数量。它是“失败后重跑成功”的运行级代理，不等于已证明的单测 flaky。
- **缓存命中**：GitHub Actions workflow-run、attempt 和 job API 不提供每次运行的缓存命中数/率，因此 `cache_hit.status=unavailable`、`value=null`；不使用估算值填充。
- **CI→release/SDK canary lead time**：对成功的 `sdk-release.yml`、`release.yml`、`auto-release.yml` 运行，取目标 run 的 `run_started_at` 减去同一 `head_sha` 最近的、开始前已成功的 `ci.yml` 的 `updated_at`，单位为秒。`lead_time` 输出全量及 `by_target` 分布。
- **PR merge→canary lead time**：取目标 run 的 `run_started_at` 减去 `/commits/{sha}/pulls` 中同一 SHA 最早 `merged_at`，输出全量及按目标工作流的分布。未能配对的样本不猜测。

## 3. 真实只读采集结果

执行环境：Windows worktree，当前用户已配置 `gh` 后，以 `--no-proxy` 让 `ci_metrics.py` 的 `gh` 子进程直连 GitHub API（仅影响子进程环境，不改系统代理）。

```powershell
python -B harness/ci_metrics.py --window 30 --no-proxy --workers 4 --timeout 30 --json-out artifacts/ci-metrics-live-20261219-recheck.json > artifacts/ci-metrics-live-20261219-recheck.stdout.log
```

- 退出码：`0`
- `status`：`ok`；`blocked`：`null`；`warnings`：`[]`
- `generated_at`：`2026-12-19T10:22:13Z`；窗口 30 天，截止 `2026-11-19T10:18:55Z`
- 样本：workflow run/attempt 记录 `224` 条，唯一 run ID `211` 个，job 记录 `1619` 条；唯一 run 分工作流 `ci.yml=177`、`sdk-release.yml=4`、`release.yml=7`、`auto-release.yml=23`，全部 attempt 分工作流 `ci.yml=185`、`sdk-release.yml=4`、`release.yml=8`、`auto-release.yml=27`
- 采集回执：`254` 条 API receipts / `254` 个 endpoints；输出 JSON 已做键名敏感字段检查，未写入 email/author/token 等凭据或个人信息
- 原始结果位于 `artifacts/ci-metrics-live-20261219-recheck.json`；`artifacts/` 已加入 `.gitignore`，为本地只读快照，不进入 Git 跟踪文件
- 修复前的 `artifacts/ci-metrics-live-20261219.json` 是旧口径快照，曾按 attempt 记录统计结果率，不能用于本版结果率结论；本版基线仅引用 `...-recheck.json`

首版真实基线（单位：秒；比例基于唯一 run 最终结果）：

| Workflow | 唯一 run 样本（attempt） | 时长 P50 | 时长 P95 | 排队 P50 | 排队 P95 | success / failure / cancelled | 重跑数 | failed→success |
| --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| `ci.yml` | 177（185） | 390 | 904 | 0 | 0 | 160 / 9 / 8（90.40% / 5.08% / 4.52%） | 7 | 7 |
| `sdk-release.yml` | 4（4） | 1504 | 2185 | 0 | 0 | 2 / 2 / 0（50% / 50% / 0%） | 0 | 0 |
| `release.yml` | 7（8） | 531 | 1097 | 0 | 970 | 4 / 1 / 2（57.14% / 14.29% / 28.57%） | 1 | 1 |
| `auto-release.yml` | 23（27） | 297 | 2541 | 0 | 2060 | 6 / 7 / 3（26.09% / 30.43% / 13.04%；另有 skipped 7） | 3 | 3 |

`ci.yml` 关键 job（样本 / 时长 P50 / P95，秒）：

| Job | 样本 | P50 | P95 | 说明 |
| --- | ---: | ---: | ---: | --- |
| Fast Gate | 177 | 83 | 227 | failure 5，cancelled 3 |
| Build & Test (Linux x86_64) | 177 | 192 | 363 | cancelled 4 |
| Build & Test (Windows x86_64) | 177 | 273 | 824 | cancelled 8 |
| Build & Test (macOS Apple Silicon) | 177 | 194 | 584 | cancelled 10 |
| Build & Verify Android APK | 177 | 279 | 342 | cancelled 3 |
| iOS device build | 177 | 348 | 727 | cancelled 10 |
| CI Complete | 63（时长样本 60） | 3 | 6 | failure 7，skipped 3 |

其他关键结果：

- `sdk-release.yml` 的 `Build Apple Unified Swift SDK`：3 个时长样本，P50 `1693` 秒、P95 `2141` 秒。
- `release.yml` 的 `Build Installer (windows-x86_64)`：4 个时长样本，P50 `1019` 秒、P95 `1051` 秒。
- `cache_hit`：`status=unavailable`、`value=null`，原因 API 不暴露缓存命中率。
- CI→release/SDK canary lead time：`7` 个样本，P50 `1236` 秒、P95 `3037` 秒；其中 `release.yml` 1 个样本，`auto-release.yml` 6 个样本，`sdk-release.yml` 当前窗口无可配对样本。
- PR merge→canary lead time：`11` 个样本，P50 `40` 秒、P95 `3144` 秒；`sdk-release.yml` 2 个（P50 30 秒）、`release.yml` 3 个（P50 96 秒）、`auto-release.yml` 6 个（P50 34 秒，P95 3144 秒）。

## 4. 局限、未实测项与目标状态

- `sdk-release.yml`（4 个唯一 run）与 `release.yml`（7 个唯一 run）样本极少，P95 仅是样本内观测值，不能代表长期稳定分布；随着数据积累应周期性重跑并保留窗口与采集时间。
- Actions 列表 API 只给每个 run 的最新 attempt，脚本会补查历史 attempts，但只统计 API 实际返回的记录；如果历史记录被清理、分页达到 20 页或字段缺失，报告会置空并给出 warning，不能解释为“没有失败/没有重跑”。
- 缓存命中数据当前不可从这些 API 获得，不能将 `unavailable` 当作 0%；若未来要量化缓存，需要引入额外的只读数据源并单独验证。
- 重跑/flaky 是 run 级代理，可能包含代码修复后重跑、基础设施问题或人工取消后的成功重跑，不能替代测试级的 flaky 归因。
- merge→canary 查询最多 50 个唯一 SHA；无合并 PR（例如直接推送）或 API 受限的提交不会产生配对样本，也不能被当成 0 秒 lead time。
- lead time 使用同一仓库运行记录与时间戳计算，未验证发布制品签名、真机安装、应用商店审核或对外发布结果；这些不属于本只读采集器的已验证范围。
- `artifacts/` 下的真实 JSON 是本地采集快照，包含运行元数据与 receipts，但已通过 `.gitignore` 排除，不作为跟踪文件提交；当前未发现需写入仓库的敏感字段。
- 仓库与任务说明没有给出 KR 3.4 的正式数值目标，因此本文只报告首版真实基线 `current baseline`，不自行编造目标值；正式目标与验收窗口应由 OKR 负责人冻结后，再对比本工具输出的 P50/P95、失败率、重跑率和 lead time。

## 5. 确定性测试

离线测试不访问网络：

```powershell
python -B -m unittest discover -s harness/tests -v
python -B harness/ci_metrics.py --fixture harness/fixtures/ci-metrics-v1.json --json-out artifacts/ci-metrics-fixture-v1.json
```

测试覆盖 fixture 解析、分位数 nearest-rank、唯一 run 最终 conclusion 的结果率（含 fixture 的 run 1001 第 1 次 attempt 失败、第 2 次 attempt 成功，与 run 1002 success，最终得到 `unique_runs=2`、`samples=2`、`success=2`、`failure=0`，以及早期 success/最终 failure 回归）、同 run 多次 attempt 的失败→成功重跑去重、缺失字段/空样本返回 `null`、重复 JSON 键拒绝、`gh api` 只读调用与子进程代理隔离、`gh` 缺失/失败时结构化 blocked 和非零退出。fixture 的成功仅验证采集器逻辑，不代表生产 CI 指标。
