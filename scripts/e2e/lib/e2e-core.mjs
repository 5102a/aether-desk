#!/usr/bin/env node
/**
 * Zero-dependency core for the OKR-M4 E2E matrix.
 *
 * Rules enforced here:
 * - A pass is accepted only when the result explicitly comes from a real
 *   process/protocol/input chain and the evidence paths exist and are non-empty.
 * - Missing devices, builds, peers or environments are represented as blocked
 *   or unavailable records, never as passes.
 * - Any mock/simulated/demo result can never count as a pass.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const PLATFORMS = ["windows", "macos", "linux", "android", "ios", "web", "pico"];
export const SUPPORT_LEVELS = ["supported", "experimental", "unverified", "unsupported"];
export const NETWORK_MODES = [
  "direct_p2p",
  "relay_fallback",
  "network_switch",
  "offline",
  "reconnect",
];
export const STATUSES = ["pass", "fail", "blocked", "unavailable"];
export const EXECUTION_MODES = ["real_process", "real_protocol", "real_input_chain"];
export const FAILURE_STAGES = [
  "environment",
  "pairing",
  "handshake",
  "first_frame",
  "input",
  "clipboard",
  "file_transfer",
  "reconnect",
  "disconnect",
  "evidence_validation",
];

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const DEFAULT_MATRIX_PATH = path.resolve(__dirname, "..", "matrix.json");

function isObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function nonEmptyString(value) {
  return typeof value === "string" && value.trim().length > 0;
}

function unique(values) {
  return [...new Set(values)];
}

export function loadJsonFile(filePath) {
  const absolute = path.resolve(filePath);
  let text;
  try {
    text = fs.readFileSync(absolute, "utf8");
  } catch (error) {
    throw new Error(`无法读取 JSON 文件 ${absolute}: ${error.message}`);
  }
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new Error(`JSON 解析失败 ${absolute}: ${error.message}`);
  }
}

export function readGitCommitSha(cwd = process.cwd()) {
  function readRef(gitDir, ref) {
    if (!gitDir || !ref) return "";
    const refPath = path.join(gitDir, ref);
    if (fs.existsSync(refPath)) {
      const sha = fs.readFileSync(refPath, "utf8").trim();
      if (/^[0-9a-f]{40}$/i.test(sha)) return sha;
    }
    const packed = path.join(gitDir, "packed-refs");
    if (fs.existsSync(packed)) {
      for (const line of fs.readFileSync(packed, "utf8").split(/\r?\n/)) {
        const [sha, name] = line.trim().split(/\s+/);
        if (name === ref && /^[0-9a-f]{40}$/i.test(sha ?? "")) return sha;
      }
    }
    return "";
  }

  try {
    const dotGit = path.join(cwd, ".git");
    let gitDir = null;
    if (fs.existsSync(dotGit)) {
      const stat = fs.statSync(dotGit);
      if (stat.isDirectory()) {
        gitDir = dotGit;
      } else if (stat.isFile()) {
        const pointer = fs.readFileSync(dotGit, "utf8").trim();
        const match = /^gitdir:\s*(.+)$/i.exec(pointer);
        if (match) gitDir = path.resolve(cwd, match[1].trim());
      }
    }
    if (gitDir) {
      const headFile = path.join(gitDir, "HEAD");
      if (fs.existsSync(headFile)) {
        const head = fs.readFileSync(headFile, "utf8").trim();
        if (/^[0-9a-f]{40}$/i.test(head)) return head;
        if (head.startsWith("ref:")) {
          const ref = head.slice(4).trim();
          const sha = readRef(gitDir, ref);
          if (sha) return sha;
          const commonDirFile = path.join(gitDir, "commondir");
          if (fs.existsSync(commonDirFile)) {
            const commonDir = path.resolve(gitDir, fs.readFileSync(commonDirFile, "utf8").trim());
            const commonSha = readRef(commonDir, ref);
            if (commonSha) return commonSha;
          }
        }
      }
    }
  } catch {
    // Fall back to environment below; the caller decides whether this is complete.
  }
  return process.env.GIT_COMMIT_SHA || process.env.GITHUB_SHA || "";
}

export function validateMatrix(matrix) {
  const errors = [];
  if (!isObject(matrix)) return ["matrix 必须是对象"];
  if (matrix.schema !== "aetherdesk.e2e-matrix/v1") {
    errors.push("schema 必须为 aetherdesk.e2e-matrix/v1");
  }
  if (!Array.isArray(matrix.tasks)) {
    errors.push("tasks 必须是数组");
    return errors;
  }
  if (matrix.tasks.length < 12) errors.push(`主任务至少 12 项，当前 ${matrix.tasks.length}`);

  const ids = new Set();
  let p0Count = 0;
  for (const [index, task] of matrix.tasks.entries()) {
    const at = `tasks[${index}]`;
    if (!isObject(task)) {
      errors.push(`${at} 必须是对象`);
      continue;
    }
    if (!nonEmptyString(task.id) || !/^[a-z0-9][a-z0-9-]*$/.test(task.id)) {
      errors.push(`${at}.id 必须是 kebab-case 字符串`);
    } else if (ids.has(task.id)) {
      errors.push(`重复的任务 ID: ${task.id}`);
    } else {
      ids.add(task.id);
    }
    if (!nonEmptyString(task.title)) errors.push(`${at}.title 不能为空`);
    if (!["P0", "P1"].includes(task.priority)) errors.push(`${at}.priority 必须是 P0/P1`);
    if (task.priority === "P0") p0Count += 1;
    if (!["L0", "L1", "L2", "L3"].includes(task.layer)) {
      errors.push(`${at}.layer 必须是 L0/L1/L2/L3`);
    }
    if (!nonEmptyString(task.entry)) errors.push(`${at}.entry 不能为空`);
    if (!nonEmptyString(task.expected)) errors.push(`${at}.expected 不能为空`);
    if (!Array.isArray(task.evidence_required) || task.evidence_required.length === 0) {
      errors.push(`${at}.evidence_required 必须是非空数组`);
    }
    if (!isObject(task.platforms)) {
      errors.push(`${at}.platforms 必须是对象`);
    } else {
      for (const platform of PLATFORMS) {
        const entry = task.platforms[platform];
        if (!isObject(entry)) {
          errors.push(`${at}.platforms.${platform} 缺失`);
          continue;
        }
        if (!SUPPORT_LEVELS.includes(entry.support)) {
          errors.push(`${at}.platforms.${platform}.support 非法: ${String(entry.support)}`);
        }
        if (!nonEmptyString(entry.note)) {
          errors.push(`${at}.platforms.${platform}.note 不能为空`);
        }
        if (!Array.isArray(entry.networks) || entry.networks.length === 0) {
          errors.push(`${at}.platforms.${platform}.networks 必须是非空数组`);
        } else {
          for (const network of entry.networks) {
            if (!NETWORK_MODES.includes(network)) {
              errors.push(`${at}.platforms.${platform}.networks 含非法网络: ${String(network)}`);
            }
          }
        }
      }
    }
  }
  if (p0Count === 0) errors.push("至少需要一个 P0 主任务");
  return errors;
}

export function expandMatrix(matrix) {
  const cases = [];
  for (const task of matrix.tasks) {
    for (const platform of PLATFORMS) {
      const entry = task.platforms?.[platform];
      if (!entry) continue;
      for (const network of unique(entry.networks || [])) {
        cases.push({
          case_id: `${task.id}::${platform}::${network}`,
          task_id: task.id,
          title: task.title,
          priority: task.priority,
          layer: task.layer,
          platform,
          support: entry.support,
          platform_note: entry.note,
          network,
          entry: task.entry,
          expected: task.expected,
          evidence_required: task.evidence_required,
        });
      }
    }
  }
  return cases;
}

function resolveEvidencePath(candidate, baseDir) {
  if (!nonEmptyString(candidate)) return null;
  const absolute = path.isAbsolute(candidate) ? candidate : path.resolve(baseDir, candidate);
  try {
    const stat = fs.statSync(absolute);
    if (!stat.isFile() || stat.size <= 0) return null;
    fs.accessSync(absolute, fs.constants.R_OK);
    return absolute;
  } catch {
    return null;
  }
}

function normaliseExecutionMode(value) {
  if (Array.isArray(value)) {
    if (value.length === 0 || value.some((item) => !EXECUTION_MODES.includes(item))) return null;
    return value;
  }
  return EXECUTION_MODES.includes(value) ? [value] : null;
}

function normalizeEvidenceList(value) {
  if (!Array.isArray(value)) return [];
  return value.filter((item) => nonEmptyString(item));
}

export function validateCaseResult({
  caseDef,
  result,
  baseDir,
  runtimeCommitSha = "",
  runtimeOs = "",
  allowEmptyEvidenceForBlocked = true,
}) {
  const errors = [];
  const warnings = [];
  const input = isObject(result) ? result : {};
  let status = STATUSES.includes(input.status) ? input.status : "blocked";
  if (!isObject(result)) errors.push("缺少该组合的真实结果记录");
  else if (!STATUSES.includes(input.status)) errors.push(`非法状态: ${String(input.status)}`);

  const retries = Number.isInteger(input.retries) && input.retries >= 0 ? input.retries : 0;
  const durationMs =
    Number.isFinite(input.duration_ms) && input.duration_ms >= 0 ? input.duration_ms : 0;
  const commitSha =
    nonEmptyString(input.commit_sha) ? input.commit_sha.trim() : runtimeCommitSha;
  const osInfo = isObject(input.os)
    ? {
        platform: nonEmptyString(input.os.platform) ? input.os.platform : "",
        version: nonEmptyString(input.os.version) ? input.os.version : "",
        arch: nonEmptyString(input.os.arch) ? input.os.arch : "",
      }
    : nonEmptyString(input.os)
      ? { platform: input.os, version: "", arch: "" }
      : { platform: runtimeOs, version: "", arch: "" };
  const device = isObject(input.device)
    ? {
        name: nonEmptyString(input.device.name) ? input.device.name : "",
        model: nonEmptyString(input.device.model) ? input.device.model : "",
        serial: nonEmptyString(input.device.serial) ? input.device.serial : "",
      }
    : nonEmptyString(input.device)
      ? { name: input.device, model: "", serial: "" }
      : { name: "", model: "", serial: "" };
  const network = isObject(input.network)
    ? {
        mode: nonEmptyString(input.network.mode) ? input.network.mode : caseDef.network,
        detail: nonEmptyString(input.network.detail) ? input.network.detail : "",
      }
    : {
        mode: nonEmptyString(input.network) ? input.network : caseDef.network,
        detail: "",
      };
  const executionMode = normaliseExecutionMode(input.execution_mode);
  const mock = input.mock === true;
  const simulated = input.simulated === true || input.simulated === "true";
  const demoBridge = input.demo_bridge === true;

  const rawLogs = Array.isArray(input.logs) ? input.logs : [];
  const rawArtifacts = Array.isArray(input.artifacts) ? input.artifacts : [];
  const logs = rawLogs.map((item) => resolveEvidencePath(item, baseDir)).filter(Boolean);
  const artifacts = rawArtifacts.map((item) => resolveEvidencePath(item, baseDir)).filter(Boolean);
  const missingLogs = rawLogs.filter((item) => !resolveEvidencePath(item, baseDir));
  const missingArtifacts = rawArtifacts.filter((item) => !resolveEvidencePath(item, baseDir));

  const requiredEvidence = normalizeEvidenceList(input.evidence);
  const missingRequiredEvidence = normalizeEvidenceList(caseDef.evidence_required).filter(
    (item) => !requiredEvidence.includes(item),
  );

  if (mock || simulated || demoBridge) {
    errors.push("mock/simulated/demo bridge 结果禁止计为 pass");
  }
  if (status === "pass") {
    if (!nonEmptyString(commitSha)) errors.push("缺少 commit SHA");
    if (!nonEmptyString(osInfo.platform)) errors.push("缺少 OS platform");
    if (!nonEmptyString(device.name) && !nonEmptyString(device.model) && !nonEmptyString(device.serial)) {
      errors.push("缺少设备标识");
    }
    if (!nonEmptyString(network.mode)) errors.push("缺少网络模式");
    if (!executionMode || executionMode.length === 0) {
      errors.push("缺少 real_process/real_protocol/real_input_chain 执行模式");
    }
    if (rawLogs.length === 0) errors.push("缺少日志路径");
    if (missingLogs.length > 0) errors.push(`日志不存在或为空: ${missingLogs.join(", ")}`);
    if (rawArtifacts.length === 0) errors.push("缺少制品路径");
    if (missingArtifacts.length > 0) errors.push(`制品不存在或为空: ${missingArtifacts.join(", ")}`);
    if (missingRequiredEvidence.length > 0) {
      errors.push(`缺少必需证据: ${missingRequiredEvidence.join(", ")}`);
    }
    if (status === "pass" && errors.length > 0) {
      status = "fail";
    }
  } else if (status === "fail") {
    if (!nonEmptyString(input.failure_stage) || !FAILURE_STAGES.includes(input.failure_stage)) {
      warnings.push("fail 记录缺少合法 failure_stage");
    }
  } else {
    if (!nonEmptyString(input.reason)) errors.push("blocked/unavailable 记录必须给出 reason");
    if (allowEmptyEvidenceForBlocked) {
      // Blocked/unavailable evidence is intentionally empty unless a probe wrote files.
    }
  }

  const failureStage =
    status === "pass"
      ? null
      : status === "fail" && errors.length > 0 && !input.failure_stage
        ? "evidence_validation"
        : input.failure_stage || (status === "fail" ? "evidence_validation" : "environment");

  const evidenceComplete =
    status === "pass" &&
    errors.length === 0 &&
    logs.length > 0 &&
    artifacts.length > 0 &&
    missingRequiredEvidence.length === 0;

  return {
    case_id: caseDef.case_id,
    task_id: caseDef.task_id,
    title: caseDef.title,
    priority: caseDef.priority,
    layer: caseDef.layer,
    platform: caseDef.platform,
    support: caseDef.support,
    network: network.mode || caseDef.network,
    status,
    failure_stage: failureStage,
    retries,
    duration_ms: durationMs,
    commit_sha: commitSha,
    os: osInfo,
    device,
    network_detail: network.detail,
    execution_mode: executionMode || [],
    evidence_complete: evidenceComplete,
    evidence_missing: [
      ...missingRequiredEvidence.map((item) => `required:${item}`),
      ...missingLogs.map((item) => `log:${item}`),
      ...missingArtifacts.map((item) => `artifact:${item}`),
      ...errors,
    ],
    reason: nonEmptyString(input.reason) ? input.reason : null,
    logs,
    artifacts,
    errors,
    warnings,
  };
}

export function defaultBlockedReason(caseDef) {
  if (caseDef.support === "unsupported") {
    return `该平台组合未实现或被明确标为 unsupported：${caseDef.platform_note}`;
  }
  if (caseDef.platform === "web") {
    return "纯 Web 仅提供 demo bridge/静态壳，不能替代真实 Tauri/Rust 协议与输入链路。";
  }
  if (caseDef.platform === "android" || caseDef.platform === "ios") {
    return `未提供已构建移动端制品、已授权真机对端与真实协议/输入自动化 runner；${caseDef.platform_note}`;
  }
  if (caseDef.platform === "pico") {
    return `未提供 PICO 真机、Spatial Workbench 宿主、AAR 与多窗口槽位/输入真机 runner；${caseDef.platform_note}`;
  }
  return `本机未提供该平台的真实进程、对端设备、构建制品或自动化驱动：${caseDef.platform_note}`;
}

export function buildBlockedRecord(caseDef, { reason, runtimeCommitSha = "", runtimeOs = "" } = {}) {
  const blockedReason = nonEmptyString(reason) ? reason : defaultBlockedReason(caseDef);
  return validateCaseResult({
    caseDef,
    result: {
      status: "blocked",
      reason: blockedReason,
      retries: 0,
      duration_ms: 0,
      commit_sha: runtimeCommitSha,
      os: { platform: runtimeOs, version: "", arch: "" },
      device: { name: "", model: "", serial: "" },
      network: { mode: caseDef.network, detail: "" },
      logs: [],
      artifacts: [],
      evidence: [],
    },
    baseDir: process.cwd(),
    runtimeCommitSha,
    runtimeOs,
  });
}

export function summarizeResults(records, { tasks = [] } = {}) {
  const counts = { pass: 0, fail: 0, blocked: 0, unavailable: 0 };
  const p0 = { total: 0, pass: 0, fail: 0, blocked: 0, unavailable: 0 };
  let evidenceComplete = 0;
  let retries = 0;
  let durationMs = 0;
  for (const record of records) {
    counts[record.status] = (counts[record.status] || 0) + 1;
    if (record.priority === "P0") {
      p0.total += 1;
      p0[record.status] += 1;
    }
    if (record.evidence_complete) evidenceComplete += 1;
    retries += record.retries || 0;
    durationMs += record.duration_ms || 0;
  }
  const total = records.length;
  const executed = counts.pass + counts.fail;
  return {
    total_cases: total,
    executed_cases: executed,
    counts,
    pass_rate_all: total === 0 ? 0 : counts.pass / total,
    pass_rate_executed: executed === 0 ? 0 : counts.pass / executed,
    p0_failures: p0.fail,
    p0_blocked: p0.blocked,
    p0_unavailable: p0.unavailable,
    p0_pass: p0.pass,
    p0_total: p0.total,
    evidence_completeness_rate: total === 0 ? 0 : evidenceComplete / total,
    evidence_complete_cases: evidenceComplete,
    total_retries: retries,
    total_duration_ms: durationMs,
    task_count: tasks.length,
    p0_task_count: tasks.filter((task) => task.priority === "P0").length,
  };
}

export function renderMarkdownReport(report) {
  const s = report.summary;
  const lines = [
    "# AetherDesk OKR-M4 E2E Matrix Report",
    "",
    `- Generated: ${report.generated_at}`,
    `- Commit: \`${report.commit_sha || "unknown"}\``,
    `- OS: ${report.environment.platform} ${report.environment.version || ""} (${report.environment.arch})`,
    `- Tasks: ${s.task_count} (P0 tasks: ${s.p0_task_count})`,
    `- Cases: ${s.total_cases}; pass=${s.counts.pass}, fail=${s.counts.fail}, blocked=${s.counts.blocked}, unavailable=${s.counts.unavailable}`,
    `- Pass rate (all): ${(s.pass_rate_all * 100).toFixed(1)}%`,
    `- Pass rate (executed): ${(s.pass_rate_executed * 100).toFixed(1)}%`,
    `- P0 failures: ${s.p0_failures}; P0 blocked: ${s.p0_blocked}; P0 unavailable: ${s.p0_unavailable}`,
    `- Evidence completeness: ${(s.evidence_completeness_rate * 100).toFixed(1)}% (${s.evidence_complete_cases}/${s.total_cases})`,
    `- Total retries: ${s.total_retries}; total duration: ${s.total_duration_ms} ms`,
    "",
    "## Case Results",
    "",
    "| Case | Priority | Status | Stage | Retries | Duration (ms) | Reason |",
    "| --- | --- | --- | --- | ---: | ---: | --- |",
  ];
  for (const record of report.results) {
    const reason = (record.reason || record.errors.join("; ") || "").replace(/\|/g, "\\|");
    lines.push(
      `| \`${record.case_id}\` | ${record.priority} | ${record.status} | ${record.failure_stage ?? "-"} | ${record.retries} | ${record.duration_ms} | ${reason} |`,
    );
  }
  lines.push("", "## Rules", "");
  lines.push(
    "- Only real process/protocol/input-chain runs with existing non-empty logs and artifacts can be `pass`.",
    "- `blocked` and `unavailable` never count as pass and make the runner exit non-zero.",
    "- Mock, simulated or demo-bridge results are rejected as evidence.",
  );
  return lines.join("\n") + "\n";
}

export function normalizeResultIndex(rawResults) {
  if (rawResults == null) return { cases: {}, baseDir: process.cwd() };
  const payload = Array.isArray(rawResults) ? { results: rawResults } : rawResults;
  if (!isObject(payload)) return { cases: {}, baseDir: process.cwd(), invalid: true };
  const baseDir = nonEmptyString(payload.base_dir)
    ? path.resolve(payload.base_dir)
    : process.cwd();
  const cases = {};
  const list = Array.isArray(payload.results) ? payload.results : [];
  for (const item of list) {
    if (!isObject(item)) continue;
    const id = item.case_id || (item.task_id && item.platform && item.network
      ? `${item.task_id}::${item.platform}::${item.network}`
      : "");
    if (nonEmptyString(id)) cases[id] = item;
  }
  return { cases, baseDir, invalid: !Array.isArray(payload.results) };
}

export function evaluateMatrix({
  matrix,
  rawResults = null,
  commitSha = "",
  environment = {},
  now = new Date().toISOString(),
}) {
  const validationErrors = validateMatrix(matrix);
  if (validationErrors.length > 0) {
    return {
      schema: "aetherdesk.e2e-report/v1",
      generated_at: now,
      commit_sha: commitSha,
      environment,
      matrix_errors: validationErrors,
      results: [],
      summary: summarizeResults([]),
    };
  }
  const cases = expandMatrix(matrix);
  const { cases: resultMap, baseDir } = normalizeResultIndex(rawResults);
  const results = cases.map((caseDef) => {
    const provided = resultMap[caseDef.case_id];
    if (!provided) return buildBlockedRecord(caseDef, { runtimeCommitSha: commitSha, runtimeOs: environment.platform });
    return validateCaseResult({
      caseDef,
      result: provided,
      baseDir,
      runtimeCommitSha: commitSha,
      runtimeOs: environment.platform,
    });
  });
  return {
    schema: "aetherdesk.e2e-report/v1",
    generated_at: now,
    commit_sha: commitSha,
    environment,
    matrix_errors: [],
    results,
    summary: summarizeResults(results, { tasks: matrix.tasks }),
  };
}

export function reportExitCode(report, { requirePass = false, allowBlocked = false } = {}) {
  if (report.matrix_errors?.length) return 2;
  const s = report.summary;
  if (requirePass && s.counts.pass !== s.total_cases) return 1;
  if (s.counts.fail > 0) return 1;
  if (!allowBlocked && (s.counts.blocked > 0 || s.counts.unavailable > 0)) return 1;
  return 0;
}

export function parseCliArgs(argv) {
  const args = {
    matrix: DEFAULT_MATRIX_PATH,
    results: null,
    out: null,
    json: false,
    markdown: null,
    requirePass: false,
    allowBlocked: false,
    help: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--help" || token === "-h") args.help = true;
    else if (token === "--json") args.json = true;
    else if (token === "--require-pass") args.requirePass = true;
    else if (token === "--allow-blocked") args.allowBlocked = true;
    else if (token === "--matrix" || token === "--results" || token === "--out" || token === "--markdown") {
      const value = argv[++i];
      if (!value) throw new Error(`${token} 缺少参数值`);
      if (token === "--matrix") args.matrix = value;
      if (token === "--results") args.results = value;
      if (token === "--out") args.out = value;
      if (token === "--markdown") args.markdown = value;
    } else {
      throw new Error(`未知参数: ${token}`);
    }
  }
  return args;
}

export function runtimeEnvironment() {
  return {
    platform: process.platform,
    version: process.version,
    arch: process.arch,
  };
}

export function runCli(argv = process.argv.slice(2), io = { stdout: process.stdout, stderr: process.stderr }) {
  let args;
  try {
    args = parseCliArgs(argv);
  } catch (error) {
    io.stderr.write(`${error.message}\n`);
    return 2;
  }
  if (args.help) {
    io.stdout.write(
      [
        "Usage: node scripts/e2e/run-e2e-matrix.mjs [options]",
        "  --matrix <path>       Matrix JSON (default: scripts/e2e/matrix.json)",
        "  --results <path>      Optional real-run results JSON",
        "  --out <path>          Write machine-readable report JSON",
        "  --markdown <path>     Write human-readable report Markdown",
        "  --json                Print JSON report to stdout",
        "  --require-pass        Require every case to be pass",
        "  --allow-blocked       Do not fail solely due to blocked/unavailable cases",
        "",
      ].join("\n"),
    );
    return 0;
  }
  let matrix;
  try {
    matrix = loadJsonFile(args.matrix);
  } catch (error) {
    io.stderr.write(`${error.message}\n`);
    return 2;
  }
  let rawResults = null;
  if (args.results) {
    try {
      rawResults = loadJsonFile(args.results);
    } catch (error) {
      io.stderr.write(`${error.message}\n`);
      return 2;
    }
  }
  const environment = runtimeEnvironment();
  const commitSha = readGitCommitSha(process.cwd());
  const report = evaluateMatrix({ matrix, rawResults, commitSha, environment });
  if (args.out) {
    const target = path.resolve(args.out);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, JSON.stringify(report, null, 2) + "\n", "utf8");
  }
  if (args.markdown) {
    const target = path.resolve(args.markdown);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, renderMarkdownReport(report), "utf8");
  }
  if (args.json) {
    io.stdout.write(JSON.stringify(report, null, 2) + "\n");
  } else {
    io.stdout.write(renderMarkdownReport(report));
  }
  return reportExitCode(report, { requirePass: args.requirePass, allowBlocked: args.allowBlocked });
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(__filename)) {
  process.exitCode = runCli();
}
