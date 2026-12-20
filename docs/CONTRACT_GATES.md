# AetherDesk 契约门禁规范（SDK · FFI · C ABI · Design System）

> 本文档定义 `aether-desk` 的自动化契约快照、设计系统 lock 校验、CI 门禁接入方式与快照更新纪律。其中关于跨仓下游（`spatial-workbench` / AAP）的 SLA 与协作窗口均为**提案（Proposal），尚未经双方正式签署**。

---

## 1. SDK / FFI / 协议契约快照

- **校验脚本**：`scripts/verify_sdk_contracts.py`（纯 Python 标准库，无第三方依赖）
- **基线快照**：`contracts/sdk-contract-snapshot.json`（`schemaVersion: 1`）
- **运行命令**：
  ```bash
  # 校验模式（CI 默认，漂移时返回退出码 1 并打印定位 diff）
  python -B scripts/verify_sdk_contracts.py --check

  # 仅在经评审的契约变更 PR 中重生成基线快照
  python -B scripts/verify_sdk_contracts.py --write
  ```

### 覆盖范围

1. **多端版本一致性**：根 `package.json`、`Cargo.toml`（`[workspace.package]`）、`packages/{contracts,core,tokens,ui-shared}/package.json`、`sdk/js/aether-agent-sdk/package.json`、`sdk/python/aether-client/pyproject.toml`、`sdk/linux/aether-client.pc.in`、`apps/android/app/build.gradle.kts`（`versionName`）及 `apps/android/aether-client-sdk/build.gradle.kts`（`sdkGroup`、`sdkArtifactId`、`sdkVersion`、`compileSdk`、`minSdk`、`jvmTarget`、`abiFilters`）。
2. **协议常量与线序兼容性**：`crates/aether-protocol/src/{lib,wire,control,tunnel}.rs` 中的 `ALPN_AETHER_V1` / `ALPN_AETHER_V2` / `ALPN_AETHER_TUNNEL_V1`、`PROTOCOL_VERSION_*`、帧上限与魔数、`DatagramKind`、`StreamKind`、`features` 位掩码、`ControlMessage` **声明顺序**（保护 postcard v1 discriminant）与 `wire_kind_id` 映射、以及 `TunnelStreamKind`（`0x01..=0x1A`）。
3. **HITL T+0 预留位防碰撞**：快照内 `planned_reservations` 区块显式标记 `"status": "planned_not_implemented"`（详见 [HITL_CONTRACT_T0.md](HITL_CONTRACT_T0.md)），**不代表相关功能已实现**；校验器仅确保当前已实现的 `TunnelStreamKind` 不会意外占用 `0x1B` / `0x1C` / `0x1D`。
4. **Android SDK 公共 API 与零 Compose 红线**：扫描 `apps/android/aether-client-sdk/src/main/java/com/aetherdesk/{sdk,video}/*.kt` 的公开类型、方法（含 arity）与属性，并强制拒绝 `build.gradle.kts` 与源码中的任何 `androidx.compose.*` 依赖或引用。
5. **Rust UniFFI 与 C99 ABI 符号**：`crates/aether-mobile-ffi/uniffi.toml`、`crates/aether-mobile-ffi/src/{lib,agent_hub_ffi}.rs` 的 `Record` / `Error` / `Object` / `callback_interface` / 顶层函数 / 对象方法，以及 `crates/aether-c-abi/src/lib.rs` 全部 `pub (unsafe )?extern "C" fn` 导出符号。

### 版本兼容策略（建议提案 — 待下游签署）

| 变更级别 | 示例 | 兼容承诺（提案） |
| --- | --- | --- |
| **PATCH**（如 `0.8.4` → `0.8.5`） | 缺陷修复、性能优化、内部实现调整 | 保持公共 Kotlin/Swift/C ABI/UniFFI **二进制与源码兼容** |
| **MINOR**（如 `0.8.x` → `0.9.0`） | 新增可选字段、新方法、新非关键控制消息或新错误码 | **向后兼容**既有调用方，不删除/重排现有字段与变体 |
| **MAJOR** 或协议破坏性变更 | 删除/重命名公开符号、更改 `ControlMessage` 既有字段/索引、不兼容线格式 | 须提前通知下游，并建议保留 **N-1 版本兼容窗口**（当前协议层已通过 `ALPN_AETHER_V2` + `ALPN_AETHER_V1` 回退提供双栈缓冲） |

---

## 2. 设计系统 Token / 组件契约与 Lock 校验

- **校验脚本**：`scripts/verify_design_system_contracts.py`
- **基线锁文件**：`contracts/design-system.lock.json`（`schemaVersion: 1`，记录 LF 归一化后的 `sha256` 与 `bytes`）
- **复用原则**：脚本直接调用既有的 `node packages/tokens/scripts/verify-tokens.mjs`，**不复制其校验逻辑**；在此基础上补充：
  - `design/design-tokens.json`（单一真源）元信息锁与字重上限检查（`<= 600`）；
  - `design/tokens.css`、`design/DESIGN.md` 与 `design/opendesign/aetherdesk-fusion-spatial-bento/{design-tokens.json,tokens.css,DESIGN.md,manifest.json}` 镜像完整性与哈希锁；
  - `@aetherdesk/tokens`（`package.json`、`src/index.ts`、`src/theme.css`）及 `@aetherdesk/ui-shared`（`package.json`、`src/{index,ai-native,cn,layout-spec,recipes}.ts`）哈希锁与跨文件引用一致性。
- **运行命令**：
  ```bash
  python -B scripts/verify_design_system_contracts.py --check
  python -B scripts/verify_design_system_contracts.py --write
  ```

> **已知缺口**：当前设计系统校验覆盖离线 Token/镜像/桥接源码哈希与结构契约，**不包含**跨浏览器/移动端视觉黄金截图（Visual Golden Snapshot）回归，亦不替代下游仓的实际渲染验收。

---

## 3. 下游消费方（Spatial Workbench / AAP）契约与 SLA 建议

> **状态声明：以下均为提案（Proposal），尚未经 `aether-desk`、`spatial-workbench` 与 AAP 三方正式签署。**

- **制品消费建议**：
  - `spatial-workbench` 通过 `mavenLocal()` 或独立 SDK Release 制品 `AetherClientSDK-sdk-v<version>-android-arm64.aar` 固定依赖精确版本号（当前基线 `0.8.4`），并在消费侧 CI 核对 SHA-256。
  - AAP 若消费 `@aetherdesk/tokens` / `@aetherdesk/ui-shared` 或协议/SDK 制品，建议固定引用对应 `contracts/design-system.lock.json` 与 `contracts/sdk-contract-snapshot.json` 摘要，避免隐式漂移。
- **协作与通知 SLA 建议（提案）**：
  - `PATCH` 修复：可随时发布，建议 24 小时内同步 release notes 与回归摘要。
  - `MINOR` 增量：建议提前 3 个工作日同步契约 diff 与快照变更说明。
  - 破坏性 / `MAJOR` 变更或 HITL T+1 审批接口切换：建议提前至少 1 个迭代周期通知，双方确认迁移计划与 N-1 退场日期；PICO 真机就绪前，模拟器验证不得替代真机签署。

---

## 4. CI 门禁接入与 `meta_gate.py` 保护

- **CI 接入点**：`.github/workflows/ci.yml` 的 `fast-gate` job 中新增独立步骤 **`Verify SDK, FFI, C ABI, and Design System contracts`**：
  - 执行 `scripts/verify_sdk_contracts.py --check`
  - 执行 `scripts/verify_design_system_contracts.py --check`
  - 执行 `python3 -I -B -m unittest discover -s scripts/tests -p "test_*contracts.py" -v`
- **UX 文档与 SDK 版本一致性门禁**：同一 `fast-gate` job 中另设无条件执行的独立步骤 **`Verify UX docs and SDK version consistency`**，使用 Node.js 22 运行 `node scripts/verify-ux-docs.mjs`（纯 Node 内置模块，无需 `npm install`）。除核对交互设计系统与用户路径文档外，该脚本还校验 `sdk/js/aether-agent-sdk/src/mcp.ts` 的 `SDK_VERSION`、`sdk/js/aether-agent-sdk/package-lock.json` 与 `docs/SDK_CONTRACT_SUMMARY.md` 等当前 SDK 版本源一致性，并保留既有 `WARN` 提示而不修改旧真源。
- **无漏跑保障**：上述契约校验与 UX 文档校验步骤在 `fast-gate` 中均**无条件执行**（不受 `run_rust` / `run_js` / `run_frontend` path filter 控制），确保任意共享核心、`crates/`、`apps/android/`、`design/`、`packages/`、`contracts/` 或 `docs/` 改动均无法绕过校验；同时保留既有 job 名称集合，`ci-complete` required checks 语义不受影响。
- **`meta_gate.py` 协同**：
  - 将 `scripts/verify_sdk_contracts.py` 与 `scripts/verify_design_system_contracts.py` 纳入 `GOVERNANCE_EXACT` 保护，防止业务 PR 顺带篡改校验脚本。
  - **刻意不将 `contracts/*.json` 放入 `GOVERNANCE_EXACT`**，以允许合法的 API/Token 变更 PR 在同一评审中显式更新基线快照，而不会被治理隔离规则死锁。
  - Check 2（防删测断言数净减少）已保守扩展至 JS/TS 测试文件（`.test.*`/`.spec.*`/`/test(s)/`/`/__tests__/`) 与 Kotlin 测试文件（`/src/test/`、`/src/androidTest/`、`*Test.kt`）。

---

## 5. 更新快照的纪律要求

1. **禁止静默放宽或跳过**：严禁在同一业务 PR 中通过修改校验脚本、添加跳过参数、删除基线字段或放宽正则表达式来掩盖漂移。
2. **显式评审流程**：
   - 当确属有意变更公共 API、协议常量、版本或设计系统 Token 时，在完成源码修改后执行对应 `--write` 命令更新 `contracts/sdk-contract-snapshot.json` 或 `contracts/design-system.lock.json`；
   - 在 PR 描述中列明变更项、兼容级别（`PATCH` / `MINOR` / `MAJOR`）及下游影响说明（涉及跨仓契约时需通知对应负责人）。
3. **版本同步升级**：升级版本号时须同步更新所有版本清单（`package.json`、`Cargo.toml`、Android Gradle、workspace packages、`sdk/{js,python,linux}`），并在发布前核对 `docs/pico-spatial-sdk-contract.md` 等对接文档。
