# Agent 盲测评测 Harness（OKR-01 / KR 3.1）

本文说明 `harness/agent_eval.py` 与 `harness/suites/okr-blind-v0.json` 的设计、指标口径、防刷分规则和现阶段基线边界。目标是用可复现的命令和独立证据衡量 Agent 对串流稳定性/性能、PC/移动用户路径、SDK/设计系统契约需求的端到端交付能力，而不是用执行器自评或演示样例充当验收结果。

## 1. 交付内容与入口

- `harness/agent_eval.py`：加载版本化 JSON 套件，在 `fixture` 或 `run` 模式下评估任务并计算 KR 3.1 指标。任何违规或未达本 Harness 临时阈值都会以非零退出码返回。
- `harness/suites/okr-blind-v0.json`：首版公开草案，共 10 个任务：串流稳定性/性能 4 个、PC/移动用户路径 3 个、SDK/设计系统契约 3 个。
- `harness/fixtures/okr-blind-v0-pass.json`：完全离线、确定性的 fixture，仅用于验证评分、证据完整性和违规规则；其中的证据文件是 `harness/fixtures/proof/` 下的小型非空静态占位标记（`.log` 60 字节、`.artifact` 62 字节，内容为固定占位文本），只用于路径存在性验证，不是真实测试结果或制品。
- `harness/tests/test_agent_eval.py`：覆盖正常通过、缺失证据、非零验证命令、测试删减、阈值放宽、自评、模型/effort 回执不一致和 live 模式失败关闭等场景。

基本命令（从仓库根目录执行，使用 `-B` 避免写入字节码）：

```powershell
python -B harness/agent_eval.py --mode fixture --suite harness/suites/okr-blind-v0.json --fixture harness/fixtures/okr-blind-v0-pass.json --json-out artifacts/agent-eval-fixture-v0.json
python -B -m unittest discover -s harness/tests -v
```

`fixture` 模式只读取已记录的 fixture 与本地证据路径，不启动任何验证或执行器命令；默认以仓库根目录校验相对证据路径（可用 `--workspace` 覆盖），因此不传 `--workspace` 时也不会跳过证据路径存在性检查。`run` 模式按任务中的 `executor_command`、验证命令和显式 receipt 执行 live 评估，只在独立 verifier、命令和证据路径都齐全时才会通过。

## 2. KR 3.1 指标定义

每次评估输出的 `metrics` 字段由 `summarize()` 统一计算：

| 指标 | 定义 |
| --- | --- |
| `first_pass_rate` | `first_pass=true` 的任务数除以样本数。`first_pass` 仅在无违规、证据完整、验证命令退出码均为 0 且独立 verifier 明确判定 `pass` 时为真。 |
| `evidence_completeness` | 证据项同时提供 `exit_code`、`log_path`、`artifact_path`，且日志与制品文件在指定工作区中真实存在的任务比例。缺任何字段或路径无法解析均记为违规。 |
| `human_interventions_total` / `human_interventions_per_task` | 执行器 receipt 中人工接管次数总和及每任务平均值；live 模式下该值来自 receipt 自报，不是 Harness 独立观测。 |
| `delivery_seconds` | 交付耗时（秒）的总计、均值、P50 与最大值；live 模式下该指标来自 receipt 自报，Harness 另行记录 `measured_executor_seconds` 作为命令执行实测值，不用未经记录的推测值补全。 |
| `token_usage` | 仅在执行器提供非负有限数值时统计 `total`、`mean`、`reported_tasks`；缺失时明确输出 `null`，`missing_tasks` 记录缺失数，禁止编造或把未知值当 0；live 模式下该值来自 receipt 自报，未由 Harness 验证。 |
| `p0_regressions` | P0 回归总数；任何大于 0 的值直接判失败。 |
| `model_effort_receipt_match_rate` | 执行器声明的模型/effort、receipt 字段与 verifier 声明核对结果一致的任务比例；仅表示声明字段一致，不是独立运行时 attestation。 |

`harness/agent_eval.py` 内的默认阈值是**本版 Harness 的临时测量阈值**，不是 OKR 正式目标：

```json
{
  "min_first_pass_rate": 0.8,
  "min_evidence_completeness": 1.0,
  "max_human_interventions_per_task": 0.5,
  "max_p0_regressions": 0,
  "min_model_receipt_match_rate": 1.0
}
```

这些阈值可用 `--thresholds` 传入覆盖文件，但正式验收不得通过放宽阈值来制造通过结果；阈值变更应进入版本化评审。仓库当前未记录 KR 3.1 的正式数值目标，因此本文不自行设定目标值，待 OKR 负责人在正式目标冻结后明确。

## 3. 独立验收与防刷分硬规则

`evaluate_task()` 与 `run_live_mode()` 对每个任务做硬规则检查，命中任意一项都会记录到 `violations`、把任务置为失败并使汇总结果 `passed=false`：

- `verifier_equals_executor`、`verifier_identity_not_independent`：验收者不得等于执行者，也不得复用未声明的执行器身份。
- `missing_evidence`、`missing_evidence:...`：缺少证据项、退出码、日志或制品路径，或声明的文件路径在工作区中无法解析/不存在。
- `missing_verification_commands`、`verification_command_failed:...`：没有独立验证命令，或任一验证命令退出码非零。
- `executor_command_failed:...`：live 模式下执行器命令非零退出或超时；该违规不能由 verifier 的任何自评覆盖。
- `tests_deleted:...`、`tests_deleted:files=...`：测试数量净减少，或删除了测试文件；即使新增测试抵消了净数量，删除测试文件仍失败。
- `threshold_relaxed:...`：候选阈值比基线宽松或移除了关键阈值；收紧阈值不算违规。
- `mock_substituted_for_e2e`：`used_mock_for_e2e` 不为 `false`，禁止以 mock 替代端到端验证。
- `executor_self_approved`：执行器自评通过不算独立验收，必须为 `false`。
- `model_effort_receipt_mismatch` 及 `verifier_model_mismatch` / `verifier_effort_mismatch`：模型或 effort 回执与声明、核验结果不一致。
- `p0_regressions:...`：任何 P0 回归。
- `verifier_not_passed:...`：独立 verifier 未明确给出 `pass`。
- `invalid_*`：测试数量、阈值、token 用量或 P0 字段格式非法时失败关闭，不进行容错猜测。

live 模式还要求每个任务显式提供 `executor_command`、`executor_receipt`（含 executor、model、effort、delivery_seconds、human_interventions）、`verifier`、`verified_model`、`verified_effort`、测试数量、基线/候选阈值和制品路径；任一项缺失都会抛出 `SuiteError`，不能靠 suite 的公开默认值绕过。执行器日志写入本次 `harness/.runs/<run>/proof/`，并记录执行器退出码与实测耗时。

### live 模式的数据来源与信任边界

live 模式明确区分“Harness 实测”与“receipt/任务声明”，并在每个任务结果的 `measurement_provenance`、`warnings`，以及顶层 `warnings` 与 `measurement_boundary` 中标出边界，避免把自报值当作实测：

- **Harness 实测**：执行器命令的退出码与超时状态、执行器日志路径、`measured_executor_seconds`、验证命令的退出码与日志路径、证据文件/制品路径存在性。
- **receipt 自报（未验证）**：`executor`、`model`、`effort`、`delivery_seconds`、`human_interventions`、`token_usage`；这些字段只做格式检查和字段一致性比对，不能证明执行器实际使用了声明的模型/effort 或真实发生了相应耗时/人工接管。原 receipt 值同时保留在 `receipt_delivery_seconds`、`receipt_human_interventions`、`receipt_token_usage` 中供审计。
- **任务声明（未运行时证明）**：`verifier`、`verified_model`、`verified_effort`、测试数量、删除测试文件列表、阈值、`p0_regressions`、`used_mock_for_e2e`、`executor_self_approved`、`verifier_decision`。Harness 能验证其内部一致性和规则违规，但不能从命令输出独立证明这些声明的真实性；正式验收必须由独立 verifier 与隔离执行环境提供可信回执。
- 因此，live 模式的 `delivery_seconds` 与 `human_interventions` 仅可作为“自报指标”报告，正式的 KR 3.1 数值需要接入可信执行器遥测/时钟或人工审计记录后才能视为实测。

## 4. 公开草案、隐藏套件与轮换策略

`harness/suites/okr-blind-v0.json` 的 `visibility` 为 `public-draft`，`suite_version` 为 `0.1.0-draft`。它是仓库内可见的初始任务草案，**不能作为最终盲测集，也不能用来证明 Agent 具备盲测交付能力**。公开任务容易被针对性优化，因此正式验收必须：

1. 使用不进入本公开仓库或 PR 的隐藏任务集，并分配独立 task ID。
2. 为每次验收冻结版本化 manifest（套件版本、任务 ID 列表、哈希、验证命令、阈值和参考补丁）。
3. 使用密封参考补丁和分片分配，执行者在完成前看不到隐藏任务及其验收夹具。
4. 按 `rotation.policy` 在每次正式验收窗口前轮换任务，禁止重复使用已泄露草案作为最终盲测证据。
5. 由与执行器无关的 verifier 持有验收命令和最终判定；模型/effort 回执和原始日志一并归档。
6. 正式任务数量不少于 10，并覆盖本草案的超集场景（串流稳定性/性能、PC/移动用户路径、SDK/设计系统契约），同时保持隐藏任务的难度和分布可审计。

本仓库当前只提供公开草案与离线 fixture。要得到正式 KR 3.1 基线，必须由 OKR 负责人在隔离环境用隐藏套件运行真实执行器与独立 verifier；在此之前只能报告 Harness 自检结果，不能报告真实 Agent 盲测通过率。

## 5. 验证记录与现阶段基线

本轮复核修复后重新执行的验证结果（真实退出码见回执；回归测试覆盖唯一 run 最终 conclusion、fixture 默认路径校验和 live receipt 边界）：

| 命令 | 退出码 | 摘要 |
| --- | ---: | --- |
| `python -B -m unittest discover -s harness/tests -v` | 0 | 全部确定性测试通过，覆盖 `agent_eval` 与 `ci_metrics` 的离线规则、默认证据路径校验、唯一 run 结果率及 live 失败关闭/边界告警。 |
| `python -B harness/agent_eval.py --mode fixture --suite harness/suites/okr-blind-v0.json --fixture harness/fixtures/okr-blind-v0-pass.json --json-out artifacts/agent-eval-fixture-v0.json` | 0 | `passed=true`，10 个 fixture 样本；`first_pass_rate=1.0`、`evidence_completeness=1.0`、`p0_regressions=0`、`model_effort_receipt_match_rate=1.0`、`human_interventions_total=0`。 |
| `python -B harness/ci_metrics.py --fixture harness/fixtures/ci-metrics-v1.json --json-out artifacts/ci-metrics-fixture-v1.json` | 0 | fixture 解析与聚合通过；`ci.yml` 为 `unique_runs=2`、`attempt_samples=3`、`success=2`、`failure=0`。 |
| `python -B scripts/verify.py --static-only` | 0 | `PASS [static-guards] 0 violations`。 |

fixture 的 `token_usage` 为 `total=null`、`mean=null`、`reported_tasks=0`、`missing_tasks=10`，因为 fixture 故意没有提供 token 遥测；这正是“缺失即 null、不编造”的验证。该 fixture 的成功只证明 Harness 的离线评分与规则可复现，不是 Agent 的实测通过率；proof 占位文件仅用于路径存在性测试。

现阶段可报告结论是：KR 3.1 的 Harness、公开草案、离线 fixture、违规判定和 live 失败关闭机制已落地并有确定性测试；真实 Agent 盲测基线尚未产生。

## 6. 未实测项与遗留风险

- 正式隐藏任务集、独立 task ID、密封参考补丁与轮换流程尚未在本任务中产生或执行。
- 没有真实 Agent 执行器运行样本，因此 `first_pass_rate`、人工接管、交付耗时和 token 用量都还没有可用于 KR 3.1 的真实基线。
- token 遥测需要执行器接入并明确提供；若模型/平台不提供，应继续显示 `null`，不得用估算值填充。
- live 模式的命令执行已验证失败关闭与独立 verifier 路径，但没有在隐藏 suite 和隔离执行环境中做全量正式验收。
