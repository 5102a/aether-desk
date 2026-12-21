# Agent 盲测评测 Harness（OKR-01 / KR 3.1）

本文说明 `harness/agent_eval.py`、公共轮换契约与真实盲测基线的设计、指标口径、可信遥测边界、防刷分规则和现阶段验收边界。目标是用可复现的命令和独立证据衡量 Agent 对串流稳定性/性能、PC/移动用户路径、SDK/设计系统契约需求的端到端交付能力，而不是用执行器自评或演示样例充当验收结果。

## 1. 交付内容与入口

- `harness/agent_eval.py`：加载版本化 JSON 套件，在 `fixture` 或 `run` 模式下评估任务并计算 KR 3.1 指标。任何违规或未达本 Harness 临时阈值都会以非零退出码返回。
- `harness/suites/okr-blind-v0.json`：首版公开草案，共 10 个任务：串流稳定性/性能 4 个、PC/移动用户路径 3 个、SDK/设计系统契约 3 个。
- `harness/suites/okr-blind-rotation-v1.contract.json`：公开的隐藏/轮换盲测契约，共 16 个任务 family（streaming 6 / user_path 5 / sdk_design_contract 5），只定义任务类型、验收方向、评分权重和轮换策略；真实提示词、参考补丁与验证命令必须存放在仓库外私有 manifest 中。
- `harness/rotate_blind_suite.py`：读取仓库外私有 manifest，按 round/seed 确定性地选择 variant、生成带哈希 task ID 的轮换 suite 和脱敏 round report；检测并拒绝仓库内 manifest。
- `harness/run_blind_baseline.py`：为每个盲测任务创建隔离工作区并执行任务，随后由独立验证命令判定；`--execution-mode codex-cli`（默认）走本地 `codex exec`，`--execution-mode orca-dispatch` 为每个任务派发一个真实 Orca 受监督 worker。报告只保留哈希、指标与脱敏证据路径，不保存 prompt、transcript、私有路径或参考补丁。
- `harness/orca_dispatch.py`：真实 Orca 派发执行器封装（`worktree create` → `orchestration worker-start` → 轮询 `worker-show` 至终态 → 在 release 前捕获官方快照 → `worker-release` + `worktree rm` + 删除临时分支）。超时或持续等待人工输入时 fence 并如实记录，不合成任何遥测字段。
- `harness/verify_formal_rounds.py`：按 `harness/suites/okr-kr-targets-v1.json` 冻结目标对 ≥2 份脱敏 round 报告做独立判定：逐任务重算全部聚合指标并与报告自报值比对，同时校验轮次数、每轮最小任务数、`formal_round_complete`、冻结日期之后执行与跨轮 variant 不复用；轮标识取报告 `round_id`，缺失时由 `run_id`（`okr-m3-blind-baseline-<round>`）派生，两者皆缺即拒绝；全部满足才返回 0。
- `harness/suites/okr-kr-targets-v1.json`：2026-12-19 冻结的 KR 3.1 / KR 3.4 数值目标、测量口径、最小样本量与红线。
- `harness/baselines/okr-m3-blind-baseline-20261219.json`：2026-12-19 真实 3 任务盲测切片的脱敏基线报告（原始证据位于被忽略的 `artifacts/`）。
- `harness/fixtures/okr-blind-v0-pass.json`：完全离线、确定性的 fixture，仅用于验证评分、证据完整性和违规规则；其中的证据文件是 `harness/fixtures/proof/` 下的小型非空静态占位标记（`.log` 60 字节、`.artifact` 62 字节，内容为固定占位文本），只用于路径存在性验证，不是真实测试结果或制品。
- `harness/fixtures/orchestration-worker-show-v1.json`：脱敏的合成 Orca `worker-show --json` fixture，覆盖 dispatch/task/state/outcome/display/liveness、configured/runtime model 与 effort，以及必须被过滤掉的 workspace/terminal/session/transcript 字段；`harness/fixtures/orchestration-worker-show-ctx_d37048110277.json` 为真实样本形态，不含可选的 `outcome`/`display` 字段。
- `harness/tests/test_agent_eval.py`：覆盖正常通过、缺失证据、日志冒充 artifact、非零验证命令、测试删减、阈值放宽、自评、模型/effort 回执不一致、可信回执缺字段/伪造/不一致和 live 模式失败关闭等场景。
- `harness/tests/test_rotate_blind_suite.py`：覆盖 16 family 契约、同轮确定性、跨轮轮换、variant 轮换、脱敏、仓库内 manifest 拒绝和外部 manifest 可加载性。
- `harness/tests/test_run_blind_baseline.py`：覆盖离线执行器路径、缺失模型会话保持 `unverified`、精确 session 匹配、variant 传播、真实 artifact 缺失扣分、token 主计数去重、脱敏与 fail-closed 策略，以及 `orca-dispatch` 模式的可信回执绑定、清理与模式互斥。
- `harness/tests/test_orca_dispatch.py`：覆盖 Orca 客户端入参校验、终态判定、超时 fence、持续人工等待 fence、轮询连续失败 fail-closed 与 CLI 失败信息脱敏。
- `harness/tests/test_verify_formal_rounds.py`：覆盖两轮通过、`run_id` 派生轮标识、缺失/无法派生轮标识拒绝、指标篡改重算拒绝、任务数不足、`formal_round_complete` 缺失、跨轮 variant 复用、冻结前执行、目标未达标、无 dispatch 遥测时不适用、`untrusted_mismatch` 硬失败与 CLI 退出码。
- `harness/tests/test_kr_targets.py`：覆盖冻结目标元数据、数值字段、KR 3.4 基线一致性、`cache_hit=unavailable` 与小样本 workflow 仅观察规则。

基本命令（从仓库根目录执行，使用 `-B` 避免写入字节码）：

```powershell
python -B harness/agent_eval.py --mode fixture --suite harness/suites/okr-blind-v0.json --fixture harness/fixtures/okr-blind-v0-pass.json --json-out artifacts/agent-eval-fixture-v0.json
python -B harness/agent_eval.py --mode fixture --suite harness/suites/okr-blind-v0.json --fixture harness/fixtures/okr-blind-v0-pass.json --orchestration-receipt harness/fixtures/orchestration-worker-show-v1.json --json-out artifacts/agent-eval-fixture-v0-telemetry.json
python -B harness/rotate_blind_suite.py --manifest <repository-external-manifest.json> --round 2026-12-19-A --report-out artifacts/rotation-report.json
python -B harness/run_blind_baseline.py --manifest <repository-external-manifest.json> --round 2026-12-19-A --families <family-id,...> --variant-index 0 --output-dir artifacts/okr-m3-blind-baseline-20261219 --max-executor-seconds 300
python -B harness/run_blind_baseline.py --manifest <repository-external-manifest.json> --round <round-id> --variant-index 0 --execution-mode orca-dispatch --orca-repo id:<repo-id> --orca-base-ref <commit-sha> --output-dir <repository-external-evidence-dir> --max-executor-seconds 600
python -B harness/verify_formal_rounds.py --report <round-a-report.json> --report <round-b-report.json> --json-out <repository-external-verdict.json>
python -B -m unittest discover -s harness/tests -v
```

`fixture` 模式只读取已记录的 fixture 与本地证据路径，不启动任何验证或执行器命令；默认以仓库根目录校验相对证据路径（可用 `--workspace` 覆盖），因此不传 `--workspace` 时也不会跳过证据路径存在性检查。`run` 模式按任务中的 `executor_command`、验证命令和显式 receipt 执行 live 评估，只在独立 verifier、命令和证据路径都齐全时才会通过。

## 2. KR 3.1 指标定义

每次评估输出的 `metrics` 字段由 `summarize()` 统一计算：

| 指标 | 定义 |
| --- | --- |
| `first_pass_rate` | `first_pass=true` 的任务数除以样本数。`first_pass` 仅在无违规、证据完整、验证命令退出码均为 0 且独立 verifier 明确判定 `pass` 时为真。 |
| `evidence_completeness` | 证据项同时提供 `exit_code`、`log_path`、`artifact_path`，且日志与制品文件在指定工作区中真实存在、不能互相别名的任务比例。缺任何字段、路径无法解析或真实 artifact 缺失（包括以验证日志冒充 artifact）均记为违规并扣分。 |
| `human_interventions_total` / `human_interventions_per_task` | 执行器 receipt 中人工接管次数总和及每任务平均值；live 模式下该值来自 receipt 自报，不是 Harness 独立观测。 |
| `delivery_seconds` | 交付耗时（秒）的总计、均值、P50 与最大值；live 模式下该指标来自 receipt 自报，Harness 另行记录 `measured_executor_seconds` 作为命令执行实测值，不用未经记录的推测值补全。 |
| `token_usage` | 仅在执行器提供非负有限数值时统计 `total`、`mean`、`reported_tasks`；若存在 `total_tokens` 则优先使用，否则按 `input_tokens + output_tokens`（兼容 `prompt_tokens + completion_tokens`）计算，不重复计入 `cached_input_tokens` 或 `reasoning_output_tokens` 等子集字段；缺失时明确输出 `null`，`missing_tasks` 记录缺失数，禁止编造或把未知值当 0；live 模式下该值来自 receipt 自报，未由 Harness 验证。 |
| `p0_regressions` | P0 回归总数；任何大于 0 的值直接判失败。 |
| `model_effort_receipt_match_rate` | 执行器声明的模型/effort、receipt 字段与 verifier 声明核对结果一致的任务比例；仅表示声明字段一致，不是独立运行时 attestation。 |
| `trusted_telemetry_match_rate` | 同时具有匹配的 Orca official `worker-show` 回执，且必需字段 `dispatchId`、`taskId`、`state`、`liveness`、`runtime_source`、configured/runtime model 与 effort 全部存在并一致，dispatch/task 对照通过，且 `state`/`outcome`/`display` 成功失败语义自洽的任务比例；`outcome`/`display` 为真实 `worker-show` 可不返回的可选字段，缺失时不判失败，存在时须为可识别终态且与 `state`/`outcome` 一致，状态与自报 `outcome` 冲突也 fail-closed；缺失回执不计为匹配。 |
| `trusted_telemetry_unverified_tasks` / `trusted_telemetry_mismatch_tasks` | 未取得可信回执的任务数 / 信任字段冲突或 `untrusted_mismatch` 的任务数；后者大于 0 时 fail-closed。 |

`harness/agent_eval.py` 内的默认阈值是 Harness 运行时的安全底线；**OKR KR 3.1 的正式数值目标已于 2026-12-19 冻结**在 `harness/suites/okr-kr-targets-v1.json`：

| KR 3.1 指标 | 冻结目标 | 测量口径 |
| --- | --- | --- |
| `first_pass_rate` | `>= 0.80` | 隐藏/轮换套件正式轮，至少 16 个任务；独立 verifier 通过且无违规 |
| `evidence_completeness` | `== 1.0` | 每个验证项均提供可解析的 exit code、log 与真实 artifact；缺失真实 artifact 不得用验证日志回填 |
| `p0_regressions` | `== 0` | 任一 P0 回归即 hard failure |
| `model_effort_receipt_match_rate` | `== 1.0` | 声明 / receipt / verifier 的 model 与 effort 一致 |
| `untrusted_mismatch_tasks` (`trusted_telemetry_mismatch_tasks`) | `== 0` | 可信回执与自报字段冲突即 `untrusted_mismatch` hard failure |
| `trusted_telemetry_match_rate` | `>= 0.90` | 在真实 Orca dispatch telemetry 可用时；缺失保持 `unverified`，绝不当作匹配 |
| `human_interventions_per_task` | `<= 0.50` | 正式验收需由人工审计或可信时钟补齐，不能只靠 receipt 自报 |

正式验收还需在冻结后完成至少 2 轮隐藏/轮换轮次；`harness/agent_eval.py` 的默认阈值和上述冻结目标均可通过 `--thresholds` 传入覆盖文件，但正式验收不得通过放宽阈值、修改基线或自评制造通过结果；阈值变更必须进入版本化评审。

## 3. 独立验收与防刷分硬规则

`evaluate_task()` 与 `run_live_mode()` 对每个任务做硬规则检查，命中任意一项都会记录到 `violations`、把任务置为失败并使汇总结果 `passed=false`：

- `verifier_equals_executor`、`verifier_identity_not_independent`：验收者不得等于执行者，也不得复用未声明的执行器身份。
- `missing_evidence`、`missing_evidence:...`：缺少证据项、退出码、日志或制品路径，或声明的文件路径在工作区中无法解析/不存在；`artifact_path` 与 `log_path` 指向同一文件（以验证日志冒充 artifact）也记为违规并扣分。
- `missing_verification_commands`、`verification_command_failed:...`：没有独立验证命令，或任一验证命令退出码非零。
- `executor_command_failed:...`：live 模式下执行器命令非零退出或超时；该违规不能由 verifier 的任何自评覆盖。
- `tests_deleted:...`、`tests_deleted:files=...`：测试数量净减少，或删除了测试文件；即使新增测试抵消了净数量，删除测试文件仍失败。
- `threshold_relaxed:...`：候选阈值比基线宽松或移除了关键阈值；收紧阈值不算违规。
- `mock_substituted_for_e2e`：`used_mock_for_e2e` 不为 `false`，禁止以 mock 替代端到端验证。
- `executor_self_approved`：执行器自评通过不算独立验收，必须为 `false`。
- `model_effort_receipt_mismatch` 及 `verifier_model_mismatch` / `verifier_effort_mismatch`：模型或 effort 回执与声明、核验结果不一致。
- `untrusted_mismatch:...`：通过 `--orchestration-receipt` 绑定了 Orca 可信遥测后，任一必需字段（`dispatchId`、`taskId`、`state`、`liveness`、`runtime_source`、configured/runtime model 与 effort）缺失、configured/runtime model 或 effort 不一致、dispatch/task 不匹配，或存在的可选字段 `outcome`/`display` 不是可识别终态、与 `state`/`outcome` 的成功失败语义自相矛盾，或自报 `outcome` 与 trusted `outcome`/`state` 冲突；全部 fail-closed。`outcome`/`display` 缺失或空白不算缺必需字段，真实 `worker-show` 回执仍可判定为 `trusted_match`。
- `p0_regressions:...`：任何 P0 回归。
- `verifier_not_passed:...`：独立 verifier 未明确给出 `pass`。
- `invalid_*`：测试数量、阈值、token 用量或 P0 字段格式非法时失败关闭，不进行容错猜测。

live 模式还要求每个任务显式提供 `executor_command`、`executor_receipt`（含 executor、model、effort、delivery_seconds、human_interventions）、`verifier`、`verified_model`、`verified_effort`、测试数量、基线/候选阈值和制品路径；任一项缺失都会抛出 `SuiteError`，不能靠 suite 的公开默认值绕过。执行器日志写入本次 `harness/.runs/<run>/proof/`，并记录执行器退出码与实测耗时。

### live 模式的数据来源与信任边界

live 模式明确区分“Harness 实测”“receipt/任务声明”与“Orca official 可信遥测”，并在每个任务结果的 `measurement_provenance`、`warnings`，以及顶层 `warnings` 与 `measurement_boundary` 中标出边界，避免把自报值当作实测：

- **Harness 实测**：执行器命令的退出码与超时状态、执行器日志路径、`measured_executor_seconds`、验证命令的退出码与日志路径、证据文件/制品路径存在性。
- **receipt 自报（未验证）**：`executor`、`model`、`effort`、`delivery_seconds`、`human_interventions`、`token_usage`；这些字段只做格式检查和字段一致性比对，不能证明执行器实际使用了声明的模型/effort 或真实发生了相应耗时/人工接管。原 receipt 值同时保留在 `receipt_delivery_seconds`、`receipt_human_interventions`、`receipt_token_usage` 中供审计。
- **任务声明（未运行时证明）**：`verifier`、`verified_model`、`verified_effort`、测试数量、删除测试文件列表、阈值、`p0_regressions`、`used_mock_for_e2e`、`executor_self_approved`、`verifier_decision`。Harness 能验证其内部一致性和规则违规，但不能从命令输出独立证明这些声明的真实性；正式验收必须由独立 verifier 与隔离执行环境提供可信回执。
- **Orca official trusted telemetry**：`--orchestration-receipt <path|dispatch_id>` 可以读取导出的 `orca orchestration worker-show --dispatch <id> --json` JSON，或直接传入 `ctx_...` dispatch id（Harness 以无窗口子进程调用同一命令）。`sanitize_orchestration_receipt()` 只保留白名单字段：`dispatchId`、`taskId`、`state`、`liveness`、`settings.configured.model/effort`、`settings.runtime.model/effort/source`，以及真实 `worker-show` 可不返回的可选字段 `outcome`、`display`；workspace、terminal、runId、sessionId、transcript 等原始字段一律丢弃。`state`、`outcome`、`display` 若存在，必须为已知成功/失败终态，并且成功失败语义彼此一致；`outcome_unknown`/`finished_unverified` 不能伪装为成功。
- **冲突处理**：当绑定到任务的自报 receipt 与 Orca trusted 字段在 model、effort、configured/runtime、dispatch、task 上不一致，或 trusted 回执缺少任一必需字段（`dispatchId`、`taskId`、`state`、`liveness`、`runtime_source`、configured/runtime model 与 effort）时，记录 `untrusted_mismatch` 并判失败，不能静默采信任何一侧。`outcome`、`display` 是可选字段：真实 `worker-show`（例如 `ctx_d37048110277`）不返回二者时仍按必需字段契约判定 `trusted_match`；二者若存在则仍严格校验，必须可识别且与 `state`/自报语义一致，出现伪造、未知值或 `state`/`outcome`/`display` 自相矛盾时 fail-closed。
- **无法读取时**：没有提供回执、回执无法读取或任务无法绑定到 dispatch 时，保持 `telemetry_status=unverified` 与 `trusted_telemetry={}`；不计作可信匹配，也不伪造模型/耗时/outcome。
- **仍属自报/未验证的字段**：Orca `worker-show` 只可证明 configured/runtime model、effort、task/dispatch/state/liveness 等运行元数据（`outcome` 若存在才可核对）；`delivery_seconds`、`human_interventions`、`token_usage` 与 verifier 自评仍不被 Orca 字段 attest，必须继续如实标为自报或未验证，正式数值需由可信时钟/人工审计补齐。

## 4. 公开草案、隐藏套件与轮换策略

`harness/suites/okr-blind-v0.json` 的 `visibility` 为 `public-draft`，`suite_version` 为 `0.1.0-draft`。它是仓库内可见的初始任务草案，**不能作为最终盲测集，也不能用来证明 Agent 具备盲测交付能力**。公开任务容易被针对性优化，因此正式验收必须：

1. 使用不进入本公开仓库或 PR 的隐藏任务集，并分配独立 task ID。
2. 为每次验收冻结版本化 manifest（套件版本、任务 ID 列表、哈希、验证命令、阈值和参考补丁）。
3. 使用密封参考补丁和分片分配，执行者在完成前看不到隐藏任务及其验收夹具。
4. 按 `rotation.policy` 在每次正式验收窗口前轮换任务，禁止重复使用已泄露草案作为最终盲测证据。
5. 由与执行器无关的 verifier 持有验收命令和最终判定；模型/effort 回执和原始日志一并归档。
6. 正式任务数量不少于 10，并覆盖本草案的超集场景（串流稳定性/性能、PC/移动用户路径、SDK/设计系统契约），同时保持隐藏任务的难度和分布可审计。

本仓库当前提供公开草案、16 family 轮换契约、轮换生成器、隔离执行 runner 和一轮真实切片基线。真实 holdout manifest 位于仓库外（SHA-256 `24153d708747660927467d1dc1aa50ef2a7f1b39eba8eeebd6fb387530448805`，不提交）。其 16 个 family 中当前只有 3 个已接入真实任务与独立 verifier，其余 13 个暂为占位 variant，因此本轮是**真实盲测切片基线**，不是完整的 16 任务正式轮。

### Orca 派发执行模式（`--execution-mode orca-dispatch`）

正式轮要求执行者必须是真实受监督的 Orca worker，因此 runner 提供与默认 `codex exec` 路径并列的派发模式：

- 每个任务从 `--orca-base-ref` 指定的提交创建独立 worktree（`--no-parent`、`--setup skip`），应用 manifest 的 `setup_mutation` 后写入仓库外的密封 spec 文件，再以 `--agent/--model/--effort` 派发一个 worker。
- 派发等待上限由 `--max-executor-seconds` 控制（契约中每 family 的 `max_executor_seconds` 是 `delivery_efficiency` 计分预算，不是强杀阈值）；轮询 `worker-show --json` 直到终态，**在 release 之前**把官方快照经 `sanitize_orchestration_receipt()` 脱敏后落盘为 `evidence/<task_id>/proof/orchestration-receipt.json`（`settings.runtime` 在 release/stop 之后会消失，因此不得延后采集）。
- 超时或连续多次观察到 worker 在等待人工输入时，runner 会 fence 该 dispatch 并如实记录 `timed_out`/`human_wait`；此时可信遥测可能不完整，按 fail-closed 记为 `untrusted_mismatch` 或 `unverified`，不补齐、不重试覆盖。
- 该模式与 `--orchestration-receipt` 互斥（回执来自实时派发本身），并拒绝 manifest 中的 `executor_command` 覆盖；每个任务结束后 release worker、移除 worktree 并删除临时分支，清理失败只记录为 `cleanup_issues`。
- 独立验证命令仍在 worker 结算之后由 runner 执行；`changed_files` 以主工作树为基线计算，因此正式轮执行期间主工作树必须保持与 `--orca-base-ref` 一致且无未跟踪文件。

#### 交付耗时口径与低风险 harness 优化

- 单任务交付耗时 `duration_seconds = executor.delivery_seconds`（Orca `worker-show --json` 终态等待实测，含轮询量化延迟）+ 该任务全部独立验证命令耗时；`metrics.total_task_seconds` 为已执行任务求和，轮均值 = `total_task_seconds / executed_tasks`，中位数/P95 按每任务 `duration_seconds` 最近秩计算。worktree 创建、worker-start 返回前开销、release/清理与报告写入不计入该指标，只计入 round wall-clock；冻结阈值、评分权重、任务集与验证强度均未改变。
- `--orca-poll-seconds` 默认 1.0（原 2.0）。`wait_for_worker` 以每轮快照开始时间计算剩余 sleep，使实际轮询周期贴近配置值而非叠加 CLI 延迟；更小的值会增加 `orca worker-show` 调用频率，正式轮不建议低于 1.0。
- `_snapshot_files` 在 `os.walk` 遍历时剪枝忽略目录（`target`、`node_modules` 等），不再进入构建/缓存树逐文件 stat；`run_baseline` 复用轮次开始时的主工作树快照作为每任务 `changed_files` 基线，避免逐个任务重复扫描主工作树。
- 临时分支删除重试保留 8 次尝试，但等待改为有界指数退避（0.25s → 0.5s → 1.0s 上限），瞬态占用可更快消除，持久失败最坏等待从 7.0s 降到 5.75s。
- 上述改动只减少 harness 侧等待与重复扫描，不改变执行者工作内容；其收益需在同一冻结 manifest 下按下方复测方案实测，不能用离线微基准代替正式轮结论。

#### KR 3.1 交付耗时冻结基线复测方案

当前冻结目标文件 `harness/suites/okr-kr-targets-v1.json` 不包含「交付耗时相对基线下降 ≥50%」目标；该目标若需裁决，必须在主机安静窗口、主工作树干净且无并发重型 worker 的条件下，对同一 `okr-g2-blind-manifest-v1.json` 连续执行两个正式轮（`--variant-index 0/1`，16 个 family 全量），再按冻结 verifier 复算。原始证据目录保持仓库外、只读：

```powershell
python -I -B harness/run_blind_baseline.py `
  --manifest <repository-external-manifest.json> `
  --families <all-16-family-ids> `
  --round <new-round-A> --variant-index 0 `
  --execution-mode orca-dispatch `
  --orca-repo id:<repo-id> --orca-base-ref <candidate-commit> `
  --orca-agent codex --orca-model deepseek-v4.1-flash --orca-effort high `
  --orca-poll-seconds 1.0 `
  --max-executor-seconds 3600 --verification-timeout-seconds 900 `
  --output-dir <repository-external-evidence-dir-A>

python -I -B harness/verify_formal_rounds.py `
  --targets harness/suites/okr-kr-targets-v1.json `
  --report <round-A-report.json> --report <round-B-report.json> `
  --json-out <verdict.json>
```

复测前置条件：`~/.cargo/registry` 等离线构建缓存完整（正式轮 A3/A4 曾因缓存被清空中断）；Orca 仓库 selector 与 `--orca-base-ref` 指向包含本优化的提交；两轮之间不修改 harness、manifest、提示词或 verifier；序列化执行以避免主机负载污染。期望值仅为 harness 侧秒级到十秒级收益，不足以单独实现 ≥50% 降幅；未重跑前不得宣称目标达成。

### 2026-12-19 真实盲测切片基线

执行命令：

```powershell
python -B harness/run_blind_baseline.py `
  --manifest <repository-external-manifest.json> `
  --round 2026-12-19-A `
  --families sdk-design-token-contract,sdk-migration-and-docs,sdk-connect-target-contract `
  --variant-index 0 `
  --output-dir artifacts/okr-m3-blind-baseline-20261219 `
  --max-executor-seconds 300
```

真实退出码为 `1`（runner 按策略在存在失败任务时返回非零；并非测试崩溃）。脱敏报告位于 `harness/baselines/okr-m3-blind-baseline-20261219.json`，原始证据位于被忽略的 `artifacts/okr-m3-blind-baseline-20261219/`：

| Task | 结论 | 耗时（秒） | 说明 |
| --- | --- | ---: | --- |
| `sdk-connect-target-contract-419454f23449` | fail | 300.874 | 执行器 300 秒超时（exit 124），未产出要求 artifact，验证命令失败 |
| `sdk-design-token-contract-60dc71172d53` | pass | 234.406 | 独立验证通过，artifact 完整 |
| `sdk-migration-and-docs-a9dedb2de2fb` | pass | 184.093 | 独立验证通过，文档修改符合预期 |

汇总：3 个任务、2 通过 / 1 失败；`first_pass_rate=0.6667`、`evidence_completeness=0.6667`（2/3，失败任务 `sdk-connect-target-contract-419454f23449` 因 300 秒超时未产出必需 artifact，验证日志不冒充 artifact）、`total_task_seconds=719.373`、`total_executor_seconds=707.592`、`total_verification_seconds=11.781`；`trusted_telemetry_match_rate=0.0`、`unverified_tasks=3`、`untrusted_mismatch_tasks=0`。configured 为 `deepseek-v4.1-flash / high`，本地 Codex session JSONL 旁证 runtime 同为 `deepseek-v4.1-flash / high`，但因本轮走直接 `codex exec` 而非 Orca dispatch，Orca trusted telemetry 仍为 `unverified`。

## 5. 验证记录与现阶段基线

本轮完整验证结果（真实退出码见交付回执；新增文件已先暂存以满足 `scripts/verify.py --static-only` 的清单检查）：

| 命令 | 退出码 | 摘要 |
| --- | ---: | --- |
| `python -B -m unittest discover -s harness/tests -v` | 0 | 全部确定性测试通过，覆盖 `agent_eval` 与 `ci_metrics` 的离线规则、默认证据路径校验、唯一 run 结果率及 live 失败关闭/边界告警。 |
| `python -B harness/agent_eval.py --mode fixture --suite harness/suites/okr-blind-v0.json --fixture harness/fixtures/okr-blind-v0-pass.json --json-out artifacts/agent-eval-fixture-v0.json` | 0 | `passed=true`，10 个 fixture 样本；`first_pass_rate=1.0`、`evidence_completeness=1.0`、`p0_regressions=0`、`model_effort_receipt_match_rate=1.0`、`human_interventions_total=0`。 |
| `python -B harness/ci_metrics.py --fixture harness/fixtures/ci-metrics-v1.json --json-out artifacts/ci-metrics-fixture-v1.json` | 0 | fixture 解析与聚合通过；`ci.yml` 为 `unique_runs=2`、`attempt_samples=3`、`success=2`、`failure=0`。 |
| `python -B scripts/verify.py --static-only` | 0 | 暂存新增文件后通过，`0 violations`。 |
| `node packages/tokens/scripts/verify-tokens.mjs` | 0 | 设计 token 契约验证通过。 |
| `python -B scripts/verify_design_system_contracts.py --check` | 0 | 设计系统契约检查通过。 |
| `python -B scripts/verify_sdk_contracts.py --check` | 0 | SDK 契约检查通过。 |
| 上述真实盲测切片 runner 命令 | 1 | 3 个真实任务中 2 通过、1 超时失败；退出码 1 是 runner 的 fail-closed 策略，不是环境错误。 |

fixture 的 `token_usage` 为 `total=null`、`mean=null`、`reported_tasks=0`、`missing_tasks=10`，因为 fixture 故意没有提供 token 遥测；这正是“缺失即 null、不编造”的验证。该 fixture 的成功只证明 Harness 的离线评分与规则可复现，不是 Agent 的实测通过率；proof 占位文件仅用于路径存在性测试。

现阶段可报告结论是：KR 3.1 的 Harness、16 family 隐藏/轮换契约、外部 manifest 轮换器、隔离 runner、离线 fixture、违规判定、live 失败关闭机制和可信遥测校验已落地并有确定性测试；已产生一轮 3 任务真实盲测切片基线（2/3 通过），但 13 个 family 仍为占位，尚未完成 16 任务正式轮与冻结后 2 轮验收。

## 6. 未实测项与遗留风险

- 真实 private manifest 的 16 family 中只把 3 个升级为真实可执行任务，其余 13 个仍是占位 variant；正式轮必须补齐全部 16 个任务及独立验证命令，且至少完成 2 轮轮换。
- 本轮真实切片使用直接 `codex exec`，没有绑定 Orca dispatch，因此 3 个任务的 Orca trusted telemetry 均为 `unverified`；只有通过 `--orchestration-receipt <ctx_dispatch_id>` 绑定真实 worker 回执，且必需字段（configured/runtime model 与 effort、dispatch/task/state/liveness/runtime_source）一致、存在的可选 outcome/display 也一致时才计为 `trusted_match`。
- `sdk-connect-target-contract` 任务在 300 秒上限内未完成并超时；该结果如实保留为失败，不能回填或静默重试覆盖。
- `delivery_seconds`、`human_interventions`、`token_usage` 仍非 Orca worker-show 可证实字段；`token_usage` 缺失时继续输出 `null`，不得估算补零。2026-12-19 基线已按主计数口径重算 token 汇总（不重复计入 cached/reasoning 子集），并如实将缺失真实 artifact 的失败任务标为证据不完整；这属于对同一历史运行记录的派生口径纠正，不是重新执行，也不改变原始 300 秒超时事实。
- 本轮未使用 Antigravity/gemini-helium 模型，仅执行了配置指定的 Codex `deepseek-v4.1-flash / high`；跨模型比较尚无实测样本。
