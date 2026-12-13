# Android SDK regression priorities · Android SDK 补测

After identifying SDK changes and before planning additional tests, run from the repository root.
确认 SDK 变更后，在仓库根目录运行。只读脚本不会联网、执行测试或修改构建计划。

```sh
python -I -B scripts/sdk_regression_advisory.py INPUT.json
python -I -B scripts/sdk_regression_advisory.py INPUT.json --receipts RECEIPTS.json
python -I -B scripts/tests/test_sdk_regression_advisory.py
```

Use the reviewed commit SHA and its repository-relative paths with forward slashes.
The caller verifies the checkout and supplies both values. The CLI does not inspect Git.
Replace the synthetic values below. For local rules alone omit the four flags and summary.
使用已核实的提交和相对路径，确保检出版本一致。仅看本地规则时只需 revision 和 paths。

```json
{
  "revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "paths": ["apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherStreamSlot.kt"],
  "multiple_behaviors": true,
  "coverage_gap": true,
  "approved": true,
  "manually_redacted": true,
  "summary": "A disconnect callback ignores stale sessions and the protocol gains a new field."
}
```

Only set all flags for a multi-behavior gap with explicit permission to share that exact manually redacted summary.
Use one line of up to 500 characters without paths, diffs, logs, identifiers or secrets. Pattern checks cannot guarantee privacy.
Only a recognized behavioral source path can prepare a request. Packaging alone skips it.
Review stdout locally. An authorized host can send just the prepared arguments once to the named tool and retain the original response locally.
仅多行为仍有缺口且获准外发手工脱敏简述时才启用四项。限单行 500 字，禁止原始差异、路径、日志、身份和凭据，程序无法保证脱敏。仅打包跳过。人工检查输出，获准宿主只发送请求参数一次，本地保留原始请求和回执。

For replay use a one-element JSON array. Each element has `request` (the complete prepared object including id) and `reply`
with `isError: false`, `structuredContent.model` matching the request and a single `choices` entry under `structuredContent`.
Require `finish_reason: "stop"` and `message.content` containing JSON text with exactly four booleans
(`contract`, `ui`, `recovery`, `delivery`). The digest detects changed inputs or test sources, without authenticating the provider.
回放数组只能有一条，保存完整请求和原回执。核对来源，摘要只能发现内容变化。异常、冲突或缺账沿用原流程。

- `baseline` uses curated path and call relationships. `suggested` adds matching local JUnit IDs. `priorities` is their union.
  The scanner recognizes the current Kotlin test layout. Review unknown paths and new test styles manually.
  按路径和调用关系给出基线，建议仅追加本地测试。新路径、新测试写法需人工复核。
- `gaps` flags missing mapped methods or no unit-test mapping, including delivery. Check whether each case exercises the actual change.
  核实缺失方法和未映射场景，已有同类用例也需核对具体行为。
- Keep SDK unit tests, AAR, APK, native library and 16 KB alignment checks unchanged. Inspect an existing full run first.
  保留全量单测、打包、原生库和对齐检查，已有任务不重复排队。建议不能作为准入依据。
