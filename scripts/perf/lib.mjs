import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import os from "node:os";
import path from "node:path";

export const PERF_DIR = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(PERF_DIR, "..", "..");
export const SCHEMA_PATH = path.join(PERF_DIR, "schema.json");
export const PROFILES_PATH = path.join(PERF_DIR, "profiles.json");

export const PROFILE_NAMES = Object.freeze([
  "smoke",
  "lan-p2p-1080p60",
  "wan-relay-1080p60",
  "weak-net",
  "codec-resources",
  "input",
  "soak",
]);
export const PERFORMANCE_PROFILES = PROFILE_NAMES;
export const RESULT_STATUSES = Object.freeze(["measured", "smoke", "blocked", "unavailable"]);
export const HOST_ISOLATION_VALUES = Object.freeze([
  "isolated",
  "shared",
  "not-established",
  "unavailable",
]);
export const SUPPORTED_SCHEMA_KEYWORDS = Object.freeze([
  "$schema",
  "$id",
  "title",
  "description",
  "type",
  "additionalProperties",
  "required",
  "properties",
  "const",
  "enum",
  "pattern",
  "format",
  "minimum",
  "maximum",
  "exclusiveMinimum",
  "minItems",
  "items",
  "$ref",
  "$defs",
]);

export const METRIC_KEYS = Object.freeze([
  "latency_ms",
  "owd_queue_ms",
  "frame_age_ms",
  "fps",
  "cpu_percent",
  "gpu_percent",
  "rss_mb",
  "input_latency_ms",
]);

const SHA_RE = /^[0-9a-f]{40}$/;
const SHORT_SHA_RE = /^[0-9a-f]{7,40}$/;
const ISO_DATE_TIME_RE =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/;

export function loadProfiles(file = PROFILES_PATH) {
  const parsed = JSON.parse(readFileSync(file, "utf8"));
  if (parsed?.schema_version !== 1 || typeof parsed.profiles !== "object" || parsed.profiles === null) {
    throw new Error("profiles.json must contain schema_version=1 and profiles");
  }
  return parsed;
}

export function loadSchema(file = SCHEMA_PATH) {
  return JSON.parse(readFileSync(file, "utf8"));
}

/**
 * Status to report when a required local binary is missing.
 * `profiles.json` declares `blocked_when_unavailable`: hardware profiles set it to
 * `true` so a missing binary is a structured, actionable prerequisite blocker;
 * `smoke` keeps `false` so a missing local binary stays `unavailable`.
 */
export function missingBinaryStatus(profile) {
  return profile?.blocked_when_unavailable === true ? "blocked" : "unavailable";
}

export function parseArgs(argv) {
  const args = {
    profile: null,
    output: null,
    seed: 1,
    duration: null,
    viewer: null,
    host: null,
    target: null,
    directAddr: null,
    keyFile: null,
    hostIsolation: "not-established",
    adb: null,
    secondEndpointSerial: null,
    connectTimeoutSec: 30,
    relayUrl: null,
    relayTokenEnv: null,
    networkInterface: null,
    hardwareRunner: false,
    loopbackOnly: false,
    synthetic: false,
    reconnect: false,
    pointer: false,
    resourceIntervalMs: 500,
    ssimReferenceDir: null,
    ssimCapturedDir: null,
    ssimThreshold: 0.97,
    validateOnly: false,
    json: false,
  };
  const flagsWithValue = new Map([
    ["--profile", "profile"],
    ["--output", "output"],
    ["--seed", "seed"],
    ["--duration", "duration"],
    ["--viewer", "viewer"],
    ["--host", "host"],
    ["--target", "target"],
    ["--direct-addr", "directAddr"],
    ["--key-file", "keyFile"],
    ["--host-isolation", "hostIsolation"],
    ["--adb", "adb"],
    ["--second-endpoint-serial", "secondEndpointSerial"],
    ["--connect-timeout-seconds", "connectTimeoutSec"],
    ["--relay-url", "relayUrl"],
    ["--relay-token-env", "relayTokenEnv"],
    ["--network-interface", "networkInterface"],
    ["--resource-interval-ms", "resourceIntervalMs"],
    ["--ssim-reference-dir", "ssimReferenceDir"],
    ["--ssim-captured-dir", "ssimCapturedDir"],
    ["--ssim-threshold", "ssimThreshold"],
  ]);
  const booleanFlags = new Map([
    ["--hardware-runner", "hardwareRunner"],
    ["--loopback-only", "loopbackOnly"],
    ["--synthetic", "synthetic"],
    ["--reconnect", "reconnect"],
    ["--pointer", "pointer"],
    ["--validate-only", "validateOnly"],
    ["--json", "json"],
  ]);

  for (let i = 0; i < argv.length; i += 1) {
    const raw = argv[i];
    if (raw === "--help" || raw === "-h") {
      args.help = true;
      continue;
    }
    if (booleanFlags.has(raw)) {
      args[booleanFlags.get(raw)] = true;
      continue;
    }
    let flag = raw;
    let value = null;
    const eq = raw.indexOf("=");
    if (eq > 0) {
      flag = raw.slice(0, eq);
      value = raw.slice(eq + 1);
    }
    if (flagsWithValue.has(flag)) {
      if (value === null) {
        i += 1;
        if (i >= argv.length) {
          throw new Error(`missing value for ${flag}`);
        }
        value = argv[i];
      }
      if (value === "") {
        throw new Error(`empty value for ${flag}`);
      }
      args[flagsWithValue.get(flag)] = value;
      continue;
    }
    throw new Error(`unknown argument: ${raw}`);
  }

  if (args.seed !== null) {
    const seed = Number(args.seed);
    if (!Number.isSafeInteger(seed) || seed < 0) {
      throw new Error("--seed must be a non-negative integer");
    }
    args.seed = seed;
  }
  if (args.duration !== null) {
    const duration = Number(args.duration);
    if (!Number.isFinite(duration) || duration <= 0 || duration > 86400) {
      throw new Error("--duration must be a positive number of seconds (<= 86400)");
    }
    args.duration = duration;
  }
  if (args.resourceIntervalMs !== null) {
    const interval = Number(args.resourceIntervalMs);
    if (!Number.isFinite(interval) || interval < 50 || interval > 60_000) {
      throw new Error("--resource-interval-ms must be between 50 and 60000");
    }
    args.resourceIntervalMs = interval;
  }
  if (args.ssimThreshold !== null) {
    const threshold = Number(args.ssimThreshold);
    if (!Number.isFinite(threshold) || threshold < 0 || threshold > 1) {
      throw new Error("--ssim-threshold must be within [0, 1]");
    }
    args.ssimThreshold = threshold;
  }
  if ((args.ssimReferenceDir && !args.ssimCapturedDir) || (!args.ssimReferenceDir && args.ssimCapturedDir)) {
    throw new Error("--ssim-reference-dir and --ssim-captured-dir must be supplied together");
  }
  if (args.relayTokenEnv !== null && !/^[A-Z_][A-Z0-9_]*$/i.test(args.relayTokenEnv)) {
    throw new Error("--relay-token-env must be a valid environment variable name");
  }
  if (args.hostIsolation !== null && !HOST_ISOLATION_VALUES.includes(args.hostIsolation)) {
    throw new Error(`--host-isolation must be one of: ${HOST_ISOLATION_VALUES.join(", ")}`);
  }
  if (args.connectTimeoutSec !== null) {
    const connectTimeout = Number(args.connectTimeoutSec);
    if (!Number.isFinite(connectTimeout) || connectTimeout < 3 || connectTimeout > 600) {
      throw new Error("--connect-timeout-seconds must be between 3 and 600");
    }
    args.connectTimeoutSec = connectTimeout;
  }
  return args;
}

export function quantile(sortedValues, q) {
  if (!Array.isArray(sortedValues) || sortedValues.length === 0) {
    return null;
  }
  if (!Number.isFinite(q) || q < 0 || q > 1) {
    throw new RangeError("q must be within [0, 1]");
  }
  const index = (sortedValues.length - 1) * q;
  const lo = Math.floor(index);
  const hi = Math.ceil(index);
  if (lo === hi) {
    return sortedValues[lo];
  }
  const weight = index - lo;
  return sortedValues[lo] * (1 - weight) + sortedValues[hi] * weight;
}

export function summarizeSamples(values) {
  const finite = values.filter((value) => Number.isFinite(value));
  if (finite.length === 0) {
    return {
      sample_count: 0,
      p50: null,
      p95: null,
      p99: null,
      min: null,
      max: null,
      mean: null,
    };
  }
  const sorted = [...finite].sort((a, b) => a - b);
  const sum = sorted.reduce((acc, value) => acc + value, 0);
  return {
    sample_count: sorted.length,
    p50: quantile(sorted, 0.5),
    p95: quantile(sorted, 0.95),
    p99: quantile(sorted, 0.99),
    min: sorted[0],
    max: sorted[sorted.length - 1],
    mean: sum / sorted.length,
  };
}

export function metric(value = null, unit, sampleCount = 0, summary = null) {
  return {
    value,
    unit,
    sample_count: sampleCount,
    mean: summary?.mean ?? null,
    min: summary?.min ?? null,
    max: summary?.max ?? null,
    p50: summary?.p50 ?? null,
    p95: summary?.p95 ?? null,
    p99: summary?.p99 ?? null,
  };
}

export function summarizeTrend(samples, key, windowSize = 3) {
  const values = (samples ?? [])
    .filter((sample) => Number.isFinite(sample?.[key]))
    .map((sample) => ({
      elapsed_ms: Number.isFinite(sample?.elapsed_ms) ? sample.elapsed_ms : null,
      value: sample[key],
    }));
  if (values.length === 0) {
    return {
      sample_count: 0,
      first_window_mean: null,
      last_window_mean: null,
      delta: null,
      elapsed_span_ms: null,
      summary: summarizeSamples([]),
    };
  }
  const size = Math.max(1, Math.min(windowSize, values.length));
  const first = values.slice(0, size).map((item) => item.value);
  const last = values.slice(-size).map((item) => item.value);
  const mean = (list) => list.reduce((sum, value) => sum + value, 0) / list.length;
  const firstMean = mean(first);
  const lastMean = mean(last);
  const elapsed = values.map((item) => item.elapsed_ms).filter(Number.isFinite);
  return {
    sample_count: values.length,
    first_window_mean: firstMean,
    last_window_mean: lastMean,
    delta: lastMean - firstMean,
    elapsed_span_ms:
      elapsed.length >= 2 ? Math.max(...elapsed) - Math.min(...elapsed) : null,
    summary: summarizeSamples(values.map((item) => item.value)),
  };
}

export function createEmptyMetrics() {
  return {
    latency_ms: metric(null, "ms"),
    owd_queue_ms: metric(null, "ms"),
    frame_age_ms: metric(null, "ms"),
    fps: metric(null, "fps"),
    cpu_percent: metric(null, "percent"),
    gpu_percent: metric(null, "percent"),
    rss_mb: metric(null, "MiB"),
    input_latency_ms: metric(null, "ms"),
    frame_age_over_budget_ratio: {
      value: null,
      budget_ms: 50,
      sample_count: 0,
    },
    dropped_frame_ratio: {
      value: null,
      sample_count: 0,
    },
    reconnect_recovery_ms: {
      value: null,
      sample_count: 0,
      p50: null,
      p95: null,
      p99: null,
    },
    quality_invariant: {
      ssim: null,
      threshold: 0.97,
      passed: null,
      sample_count: 0,
    },
  };
}

export function gitProvenance(repoRoot = REPO_ROOT) {
  const run = (args) => {
    try {
      const proc = spawnSync("git", args, {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      });
      return proc.status === 0 ? proc.stdout.trim() : "";
    } catch {
      return "";
    }
  };
  const commit = run(["rev-parse", "HEAD"]);
  const branch = run(["branch", "--show-current"]);
  return {
    commit: SHA_RE.test(commit) ? commit : null,
    branch: branch || null,
    dirty: run(["status", "--porcelain"]).length > 0,
  };
}

export function hardwareFingerprint() {
  const cpus = os.cpus();
  const gpu = probeGpu();
  return {
    os: {
      platform: process.platform,
      release: os.release(),
      version: os.version(),
      arch: os.arch(),
    },
    cpu: cpus[0]?.model ?? null,
    logical_cpus: cpus.length,
    memory_total_mb: Math.round(os.totalmem() / 1024 / 1024),
    gpu,
  };
}

export function probeGpu() {
  try {
    const proc = spawnSync(
      "nvidia-smi",
      ["--query-gpu=name,driver_version,memory.total", "--format=csv,noheader,nounits"],
      { encoding: "utf8", windowsHide: true, timeout: 5000 },
    );
    if (proc.status !== 0) {
      return { name: null, driver: null, memory_mb: null };
    }
    const first = proc.stdout.split(/\r?\n/).find((line) => line.trim().length > 0);
    if (!first) return { name: null, driver: null, memory_mb: null };
    const [name, driver, memory] = first.split(",").map((part) => part.trim());
    return {
      name: name || null,
      driver: driver || null,
      memory_mb: Number.isFinite(Number(memory)) ? Number(memory) : null,
    };
  } catch {
    return { name: null, driver: null, memory_mb: null };
  }
}

export function parseBinaryVersionBanner(banner) {
  if (typeof banner !== "string") {
    return { version: null, sha: null };
  }
  const match = banner.trim().match(/^(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)\s*\(([^)]+)\)$/);
  if (!match) {
    return { version: banner.trim() || null, sha: null };
  }
  const sha = match[2].trim();
  return { version: match[1], sha: SHORT_SHA_RE.test(sha) ? sha : null };
}

export function shortSha(sha) {
  if (typeof sha !== "string") return null;
  return /^[0-9a-f]{40}$/.test(sha) ? sha.slice(0, 7) : sha;
}

export function shaMatchesCommit(binarySha, commitSha) {
  if (typeof binarySha !== "string" || typeof commitSha !== "string") return false;
  if (SHA_RE.test(commitSha)) {
    return SHORT_SHA_RE.test(binarySha) && commitSha.startsWith(binarySha);
  }
  return binarySha === commitSha;
}

export function evaluateReleaseGate(result) {
  const reasons = [];
  if (!result || typeof result !== "object") {
    return { eligible: false, reasons: ["result missing"] };
  }
  const measuredProfile =
    PERFORMANCE_PROFILES.includes(result.profile?.name) && result.profile?.name !== "smoke";
  if (result.status !== "measured") {
    reasons.push(`status must be measured, got ${String(result.status)}`);
  }
  if (!measuredProfile) reasons.push("smoke profile cannot be release-gate evidence");
  if (result.smoke_only === true) reasons.push("smoke_only");
  if (result.smoke_only !== false && result.status === "measured") {
    reasons.push("measured result does not explicitly declare smoke_only=false");
  }
  if (result.evidence?.mock === true) reasons.push("mock evidence");
  if (result.evidence?.loopback_only === true) reasons.push("loopback-only evidence");
  if (result.evidence?.synthetic === true) reasons.push("synthetic evidence");
  if (result.evidence?.hardware_runner !== true) reasons.push("hardware_runner is not true");
  if (result.network?.loopback_only === true) reasons.push("loopback network");
  if (result.environment?.host_isolation !== "isolated") {
    reasons.push("host_isolation must be measured as isolated");
  }
  if (result.provenance?.dirty === true) reasons.push("worktree/build is dirty");
  if (Array.isArray(result.notes) ? result.notes.length > 0 : result.status === "measured") {
    reasons.push("measured result must carry no blocker notes");
  }
  if (!result.measurements || typeof result.measurements !== "object") {
    reasons.push("raw measurement evidence missing");
  }
  if (result.checks?.probe_pass !== true) reasons.push("probe did not pass");
  if (result.checks?.probe_exit_code !== 0) reasons.push("probe exit code is not zero");
  if (Array.isArray(result.checks?.probe_failures) && result.checks.probe_failures.length > 0) {
    reasons.push("probe reported failures");
  }
  if (result.evidence?.binary_git_sha) {
    if (!shaMatchesCommit(result.evidence.binary_git_sha, result.provenance?.commit)) {
      reasons.push("binary git SHA does not match worktree commit");
    }
  } else {
    reasons.push("binary git SHA missing");
  }
  if (!SHA_RE.test(String(result.provenance?.commit ?? ""))) {
    reasons.push("commit SHA is missing or not a 40-hex SHA");
  }
  if (!result.environment?.os || !result.environment?.cpu || !result.environment?.arch) {
    reasons.push("environment fingerprint is incomplete");
  }
  if (!result.codec?.negotiated_codec || !result.codec?.encoder || !result.codec?.decoder) {
    reasons.push("negotiated codec/encoder/decoder path is incomplete");
  }
  if (
    !result.timestamp?.utc ||
    !Number.isInteger(result.timestamp?.monotonic_start_ns) ||
    !Number.isInteger(result.timestamp?.monotonic_end_ns) ||
    result.timestamp.monotonic_end_ns < result.timestamp.monotonic_start_ns
  ) {
    reasons.push("monotonic measurement window missing or invalid");
  }
  const minimum = result.policy?.minimum_measured_samples;
  if (!Number.isInteger(minimum) || minimum <= 0) {
    reasons.push("minimum_measured_samples is not positive");
  } else {
    for (const key of [
      "latency_ms",
      "owd_queue_ms",
      "frame_age_ms",
      "fps",
      "cpu_percent",
      "gpu_percent",
      "rss_mb",
    ]) {
      const m = result.metrics?.[key];
      if (!m || m.sample_count < minimum) {
        reasons.push(`${key} sample_count below minimum`);
      }
      if (
        !m ||
        m.p50 === null ||
        m.p95 === null ||
        m.p99 === null ||
        m.value === null ||
        m.mean === null ||
        m.min === null ||
        m.max === null
      ) {
        reasons.push(`${key} quantiles missing`);
      }
    }
    for (const [key, block] of [
      ["frame_age_over_budget_ratio", result.metrics?.frame_age_over_budget_ratio],
      ["dropped_frame_ratio", result.metrics?.dropped_frame_ratio],
    ]) {
      if (!block || block.value === null || block.sample_count < minimum) {
        reasons.push(`${key} is incomplete`);
      }
    }
    if (result.profile?.inputs?.reconnect) {
      const reconnect = result.metrics?.reconnect_recovery_ms;
      if (
        !reconnect ||
        reconnect.sample_count < 1 ||
        reconnect.value === null ||
        reconnect.p50 === null ||
        reconnect.p95 === null ||
        reconnect.p99 === null
      ) {
        reasons.push("reconnect recovery metric is incomplete");
      }
    }
    if (result.profile?.inputs?.pointer) {
      const input = result.metrics?.input_latency_ms;
      if (
        !input ||
        input.sample_count < minimum ||
        input.value === null ||
        input.p50 === null ||
        input.p95 === null ||
        input.p99 === null
      ) {
        reasons.push("input latency metric is incomplete");
      }
    }
  }
  const quality = result.metrics?.quality_invariant;
  if (
    quality?.passed !== true ||
    quality?.ssim === null ||
    quality?.sample_count < Math.max(1, minimum ?? 1) ||
    quality.ssim < quality.threshold
  ) {
    reasons.push("quality invariant not passed");
  }
  if (result.sample_count < Math.max(1, minimum ?? 1)) {
    reasons.push("overall sample_count below minimum");
  }
  return { eligible: reasons.length === 0, reasons };
}

export function normalizeNetwork(profile, seed, overrides = {}) {
  return {
    ...profile.network,
    loopback_only: profile.runner_mode === "single-machine-smoke",
    seed,
    ...overrides,
  };
}

export function normalizeCodec(profile) {
  return {
    encoder: "auto",
    decoder: "auto",
    negotiated_codec: null,
    chroma: null,
    bit_depth: null,
    target: profile.video.codec,
  };
}

export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export function safeJson(value) {
  return `${JSON.stringify(value, null, 2)}\n`;
}

export function hashText(text) {
  return createHash("sha256").update(text).digest("hex");
}

export function findUnsupportedSchemaKeywords(schema) {
  const supported = new Set(SUPPORTED_SCHEMA_KEYWORDS);
  const found = new Set();
  const visit = (node) => {
    if (!node || typeof node !== "object" || Array.isArray(node)) return;
    for (const [key, value] of Object.entries(node)) {
      if (key === "properties" || key === "$defs") {
        for (const child of Object.values(value ?? {})) visit(child);
        continue;
      }
      found.add(key);
      if ((key === "items" || key === "additionalProperties") && value && typeof value === "object") {
        visit(value);
      }
    }
  };
  visit(schema);
  return [...found].filter((key) => !supported.has(key));
}

export function sanitizeArtifactPath(filePath, repoRoot = REPO_ROOT) {
  if (!filePath) return null;
  const resolvedRoot = path.resolve(repoRoot);
  const resolvedPath = path.resolve(filePath);
  const rel = path.relative(resolvedRoot, resolvedPath);
  if (rel && !rel.startsWith("..") && !path.isAbsolute(rel)) {
    return rel.replace(/\\/g, "/");
  }
  return resolvedPath;
}

export function validateResultContract(result, schema = loadSchema()) {
  const schemaErrors = validateAgainstSchema(result, schema);
  const gate = evaluateReleaseGate(result);
  return {
    schema_valid: schemaErrors.length === 0,
    schema_errors: schemaErrors,
    release_gate_eligible: gate.eligible,
    release_gate_reasons: gate.reasons,
  };
}

function typeMatches(value, type) {
  switch (type) {
    case "null":
      return value === null;
    case "object":
      return typeof value === "object" && value !== null && !Array.isArray(value);
    case "array":
      return Array.isArray(value);
    case "string":
      return typeof value === "string";
    case "boolean":
      return typeof value === "boolean";
    case "number":
      return typeof value === "number" && Number.isFinite(value);
    case "integer":
      return typeof value === "number" && Number.isInteger(value);
    default:
      return true;
  }
}

/**
 * Small dependency-free JSON Schema subset validator for the harness contract.
 * It intentionally supports only the keywords used by schema.json; tests assert
 * that every keyword in schema.json is covered by this function.
 */
export function validateAgainstSchema(value, schema, rootSchema = schema, pathLabel = "$") {
  const errors = [];
  if (schema === true) return errors;
  if (schema === false) return [`${pathLabel}: schema is false`];
  if (schema.$ref) {
    const ref = schema.$ref;
    if (!ref.startsWith("#/$defs/")) return [`${pathLabel}: unsupported $ref ${ref}`];
    const target = rootSchema.$defs?.[ref.slice("#/$defs/".length)];
    if (!target) return [`${pathLabel}: unresolved $ref ${ref}`];
    return validateAgainstSchema(value, target, rootSchema, pathLabel);
  }
  if (Object.hasOwn(schema, "const") && value !== schema.const) {
    errors.push(`${pathLabel}: expected const ${JSON.stringify(schema.const)}`);
  }
  if (Array.isArray(schema.enum) && !schema.enum.includes(value)) {
    errors.push(`${pathLabel}: value is not one of the allowed enum values`);
  }
  if (schema.type !== undefined) {
    const allowed = Array.isArray(schema.type) ? schema.type : [schema.type];
    if (!allowed.some((t) => typeMatches(value, t))) {
      errors.push(`${pathLabel}: expected type ${allowed.join("|")}`);
      return errors;
    }
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    if (schema.minimum !== undefined && value < schema.minimum) {
      errors.push(`${pathLabel}: ${value} < minimum ${schema.minimum}`);
    }
    if (schema.maximum !== undefined && value > schema.maximum) {
      errors.push(`${pathLabel}: ${value} > maximum ${schema.maximum}`);
    }
    if (schema.exclusiveMinimum !== undefined && value <= schema.exclusiveMinimum) {
      errors.push(`${pathLabel}: ${value} <= exclusiveMinimum ${schema.exclusiveMinimum}`);
    }
  }
  if (typeof value === "string") {
    if (schema.pattern !== undefined && !new RegExp(schema.pattern).test(value)) {
      errors.push(`${pathLabel}: string does not match pattern ${schema.pattern}`);
    }
    if (schema.format === "date-time" && !ISO_DATE_TIME_RE.test(value)) {
      errors.push(`${pathLabel}: string is not a valid ISO-8601 date-time`);
    } else if (schema.format === "date-time" && Number.isNaN(Date.parse(value))) {
      errors.push(`${pathLabel}: string is not a parseable date-time`);
    }
  }
  if (Array.isArray(value)) {
    if (schema.minItems !== undefined && value.length < schema.minItems) {
      errors.push(`${pathLabel}: array shorter than minItems ${schema.minItems}`);
    }
    if (schema.items) {
      value.forEach((item, index) => {
        errors.push(...validateAgainstSchema(item, schema.items, rootSchema, `${pathLabel}[${index}]`));
      });
    }
  }
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    for (const key of schema.required ?? []) {
      if (!Object.hasOwn(value, key)) {
        errors.push(`${pathLabel}: missing required property ${key}`);
      }
    }
    const properties = schema.properties ?? {};
    for (const key of Object.keys(value)) {
      if (Object.hasOwn(properties, key)) {
        errors.push(
          ...validateAgainstSchema(value[key], properties[key], rootSchema, `${pathLabel}.${key}`),
        );
      } else if (schema.additionalProperties === false) {
        errors.push(`${pathLabel}: additional property ${key} is not allowed`);
      } else if (typeof schema.additionalProperties === "object") {
        errors.push(
          ...validateAgainstSchema(
            value[key],
            schema.additionalProperties,
            rootSchema,
            `${pathLabel}.${key}`,
          ),
        );
      }
    }
  }
  return errors;
}
