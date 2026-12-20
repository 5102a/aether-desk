import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  statfsSync,
  writeFileSync,
} from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { findAdb, parseAdbDevices, runAdb } from "../e2e/lib/collectors.mjs";
import {
  PERFORMANCE_PROFILES,
  REPO_ROOT,
  evaluateReleaseGate,
  gitProvenance,
  hardwareFingerprint,
  loadProfiles,
  loadSchema,
  summarizeSamples,
  validateAgainstSchema,
} from "./lib.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));

export const PREFLIGHT_SCHEMA = "aetherdesk.perf-preflight/v1";
export const PLAN_SCHEMA = "aetherdesk.perf-plan/v1";
export const CHECKPOINT_SCHEMA = "aetherdesk.perf-checkpoint/v1";
export const SUMMARY_SCHEMA = "aetherdesk.perf-evidence-bundle/v1";
export const MANIFEST_SCHEMA = "aetherdesk.perf-evidence-manifest/v1";
export const HARDWARE_PROFILES = Object.freeze(
  PERFORMANCE_PROFILES.filter((name) => name !== "smoke"),
);
export const DEFAULT_REPEATS = 30;
export const DEFAULT_SOAK_SECONDS = 8 * 60 * 60;
export const DEFAULT_SOAK_SEGMENT_SECONDS = 30 * 60;
export const DEFAULT_MAX_DURATION_SECONDS = 24 * 60 * 60;
export const DEFAULT_MIN_FREE_DISK_MB = 2048;

const VALUE_FLAGS = new Map([
  ["--profile", "profile"],
  ["--output-dir", "outputDir"],
  ["--repeats", "repeats"],
  ["--soak-seconds", "soakSeconds"],
  ["--soak-segment-seconds", "soakSegmentSeconds"],
  ["--second-endpoint-serial", "secondEndpointSerial"],
  ["--adb", "adb"],
  ["--target", "target"],
  ["--direct-addr", "directAddr"],
  ["--key-file", "keyFile"],
  ["--host-isolation", "hostIsolation"],
  ["--connect-timeout-seconds", "connectTimeoutSec"],
  ["--relay-url", "relayUrl"],
  ["--relay-token-env", "relayTokenEnv"],
  ["--network-interface", "networkInterface"],
  ["--seed", "seed"],
  ["--min-free-disk-mb", "minFreeDiskMb"],
  ["--max-duration-seconds", "maxDurationSeconds"],
  ["--verify-bundle", "verifyBundle"],
]);

const BOOLEAN_FLAGS = new Map([
  ["--resume", "resume"],
  ["--preflight-only", "preflightOnly"],
  ["--json", "json"],
  ["--help", "help"],
  ["-h", "help"],
]);

const METRIC_EXTRACTORS = Object.freeze([
  ["latency_ms", (result) => result?.metrics?.latency_ms?.value],
  ["owd_queue_ms", (result) => result?.metrics?.owd_queue_ms?.value],
  ["frame_age_ms", (result) => result?.metrics?.frame_age_ms?.value],
  ["fps", (result) => result?.metrics?.fps?.value],
  ["cpu_percent", (result) => result?.metrics?.cpu_percent?.value],
  ["gpu_percent", (result) => result?.metrics?.gpu_percent?.value],
  ["rss_mb", (result) => result?.metrics?.rss_mb?.value],
  ["input_latency_ms", (result) => result?.metrics?.input_latency_ms?.value],
  ["frame_age_over_budget_ratio", (result) => result?.metrics?.frame_age_over_budget_ratio?.value],
  ["dropped_frame_ratio", (result) => result?.metrics?.dropped_frame_ratio?.value],
  ["reconnect_recovery_ms", (result) => result?.metrics?.reconnect_recovery_ms?.value],
  ["quality_invariant_ssim", (result) => result?.metrics?.quality_invariant?.ssim],
]);

function parseNonNegativeInt(label, raw, { min = 0, max = Number.MAX_SAFE_INTEGER } = {}) {
  if (typeof raw === "number") {
    if (!Number.isInteger(raw) || raw < min || raw > max) {
      throw new Error(`${label} must be an integer between ${min} and ${max}`);
    }
    return raw;
  }
  const text = String(raw ?? "").trim();
  if (!/^\d+$/.test(text)) throw new Error(`${label} must be a non-negative integer`);
  const value = Number(text);
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw new Error(`${label} must be an integer between ${min} and ${max}`);
  }
  return value;
}

export function parseUnattendedArgs(argv = []) {
  const result = {
    profiles: [],
    outputDir: null,
    repeats: DEFAULT_REPEATS,
    soakSeconds: DEFAULT_SOAK_SECONDS,
    soakSegmentSeconds: DEFAULT_SOAK_SEGMENT_SECONDS,
    secondEndpointSerial: null,
    adb: null,
    target: null,
    directAddr: null,
    keyFile: null,
    hostIsolation: "not-established",
    connectTimeoutSec: 30,
    relayUrl: null,
    relayTokenEnv: null,
    networkInterface: null,
    seed: 1,
    minFreeDiskMb: DEFAULT_MIN_FREE_DISK_MB,
    maxDurationSeconds: DEFAULT_MAX_DURATION_SECONDS,
    resume: false,
    preflightOnly: false,
    verifyBundle: null,
    json: false,
    help: false,
  };
  const profileValues = [];
  for (let index = 0; index < argv.length; index += 1) {
    let token = argv[index];
    let inlineValue = null;
    if (token.startsWith("--") && token.includes("=")) {
      const split = token.indexOf("=");
      inlineValue = token.slice(split + 1);
      token = token.slice(0, split);
    }
    if (BOOLEAN_FLAGS.has(token)) {
      if (inlineValue !== null) throw new Error(`${token} does not take a value`);
      result[BOOLEAN_FLAGS.get(token)] = true;
      continue;
    }
    if (VALUE_FLAGS.has(token)) {
      const key = VALUE_FLAGS.get(token);
      const value = inlineValue !== null ? inlineValue : argv[++index];
      if (value === undefined) throw new Error(`${token} requires a value`);
      if (inlineValue === null && String(value).startsWith("--")) {
        throw new Error(`${token} requires a value`);
      }
      if (key === "profile") profileValues.push(value);
      else result[key] = value;
      continue;
    }
    throw new Error(`unknown option: ${token}`);
  }
  if (result.help) return result;

  result.repeats = parseNonNegativeInt("--repeats", result.repeats, { min: 1, max: 1000 });
  result.soakSeconds = parseNonNegativeInt("--soak-seconds", result.soakSeconds, {
    min: 60,
    max: 259200,
  });
  result.soakSegmentSeconds = parseNonNegativeInt(
    "--soak-segment-seconds",
    result.soakSegmentSeconds,
    { min: 60, max: result.soakSeconds },
  );
  result.seed = parseNonNegativeInt("--seed", result.seed, { min: 0, max: 4294967295 });
  result.minFreeDiskMb = parseNonNegativeInt("--min-free-disk-mb", result.minFreeDiskMb, {
    min: 0,
    max: 1048576,
  });
  result.maxDurationSeconds = parseNonNegativeInt(
    "--max-duration-seconds",
    result.maxDurationSeconds,
    { min: 60, max: 2592000 },
  );

  for (const key of [
    "outputDir",
    "secondEndpointSerial",
    "adb",
    "target",
    "directAddr",
    "keyFile",
    "relayUrl",
    "relayTokenEnv",
    "networkInterface",
    "verifyBundle",
  ]) {
    if (result[key] !== null) {
      const trimmed = String(result[key]).trim();
      result[key] = trimmed || null;
    }
  }
  if (result.relayTokenEnv && !/^[A-Za-z_][A-Za-z0-9_]*$/.test(result.relayTokenEnv)) {
    throw new Error("--relay-token-env must be a valid environment variable name");
  }
  const isolationValues = ["isolated", "shared", "not-established", "unavailable"];
  if (!isolationValues.includes(result.hostIsolation)) {
    throw new Error(`--host-isolation must be one of: ${isolationValues.join(", ")}`);
  }
  result.connectTimeoutSec = parseNonNegativeInt(
    "--connect-timeout-seconds",
    result.connectTimeoutSec,
    { min: 3, max: 600 },
  );

  if (!result.verifyBundle) {
    const requested = [];
    for (const raw of profileValues) {
      for (const part of String(raw).split(",")) {
        const name = part.trim();
        if (!name) continue;
        if (name === "all-hardware") {
          for (const profile of HARDWARE_PROFILES) {
            if (!requested.includes(profile)) requested.push(profile);
          }
          continue;
        }
        if (name === "smoke") {
          throw new Error("smoke is diagnostic only; run scripts/perf/run-benchmark.mjs --profile smoke");
        }
        if (!HARDWARE_PROFILES.includes(name)) {
          throw new Error(`unknown hardware profile: ${name}`);
        }
        if (!requested.includes(name)) requested.push(name);
      }
    }
    if (requested.length === 0) {
      throw new Error("--profile is required (use --profile all-hardware or a hardware profile name)");
    }
    result.profiles = requested;
  }
  return result;
}

export function unattendedUsage() {
  return [
    "Usage: node scripts/perf/run-unattended.mjs --profile <name|all-hardware> [options]",
    "",
    "Hardware profiles: " + HARDWARE_PROFILES.join(", "),
    "  smoke is diagnostic only and rejected here.",
    "",
    "Options:",
    `  --output-dir <dir>             evidence bundle directory (default artifacts/perf/unattended-<timestamp>)`,
    `  --repeats <n>                  repeats per non-soak profile (default ${DEFAULT_REPEATS})`,
    `  --soak-seconds <s>             total soak seconds (default ${DEFAULT_SOAK_SECONDS} = 8h)`,
    `  --soak-segment-seconds <s>     checkpointed soak segment size (default ${DEFAULT_SOAK_SEGMENT_SECONDS})`,
    "  --second-endpoint-serial <s>   explicit Pixel adb serial (default: auto-detect online Pixel)",
    "  --adb <path>                   explicit adb executable path",
    "  --target <endpoint-id>         real remote endpoint id (or AETHER_PERF_TARGET) for every unit",
    "  --direct-addr <ip:port>        direct address hint(s) forwarded to the viewer probe",
    "  --key-file <path>              viewer identity key allowed by the remote host",
    "  --host-isolation <value>       isolated|shared|not-established|unavailable (default: not-established)",
    "  --connect-timeout-seconds <s>  viewer connect/handshake timeout (default: 30)",
    "  --relay-url <url>              defaults to AETHER_PROBE_URL",
    "  --relay-token-env <NAME>       defaults to AETHER_PROBE_TOKEN (value is never printed)",
    "  --network-interface <name>     required for weak-net profile",
    "  --seed <n>                     benchmark seed passed to every unit (default 1)",
    `  --min-free-disk-mb <mb>        minimum free disk (default ${DEFAULT_MIN_FREE_DISK_MB})`,
    `  --max-duration-seconds <s>     planned duration budget (default ${DEFAULT_MAX_DURATION_SECONDS})`,
    "  --resume                       resume from output-dir/checkpoint.json",
    "  --preflight-only               run preconditions only (exit 0 ready, 2 blocked)",
    "  --verify-bundle <dir>          verify MANIFEST.json hashes of an evidence bundle",
    "  --json                         print machine-readable JSON",
    "  --help                         show this help",
    "",
    "Exit codes: 0 ready/completed+eligible; 1 ran but failed/incomplete/ineligible;",
    "            2 structured blocked; 64 invalid arguments or configuration.",
  ].join("\n");
}

export function planDurationSeconds(plan) {
  return (plan.units ?? []).reduce(
    (total, unit) => total + Number(unit.duration_sec ?? 0) + Number(unit.warmup_sec ?? 0),
    0,
  );
}

export function estimateEvidenceMb(plan) {
  const repeats = (plan.units ?? []).filter((unit) => unit.kind === "repeat").length;
  const soakSegments = (plan.units ?? []).filter((unit) => unit.kind === "soak-segment").length;
  return 100 + repeats * 20 + soakSegments * 50;
}

export function planFingerprint(plan) {
  const material = {
    profiles: plan.profiles,
    repeats: plan.repeats,
    soak_seconds: plan.soak_seconds,
    soak_segment_seconds: plan.soak_segment_seconds,
    seed: plan.seed,
    units: (plan.units ?? []).map((unit) => ({
      id: unit.id,
      profile: unit.profile,
      kind: unit.kind,
      repeat: unit.repeat,
      segment_index: unit.segment_index,
      duration_sec: unit.duration_sec,
    })),
  };
  return createHash("sha256").update(JSON.stringify(material)).digest("hex");
}

export function buildUnattendedPlan({
  profiles,
  repeats = DEFAULT_REPEATS,
  soakSeconds = DEFAULT_SOAK_SECONDS,
  soakSegmentSeconds = DEFAULT_SOAK_SEGMENT_SECONDS,
  seed = 1,
  profilesSpec = loadProfiles().profiles,
} = {}) {
  if (!Array.isArray(profiles) || profiles.length === 0) {
    throw new Error("at least one hardware profile is required");
  }
  parseNonNegativeInt("--repeats", repeats, { min: 1, max: 1000 });
  const soakTotal = parseNonNegativeInt("--soak-seconds", soakSeconds, { min: 60, max: 259200 });
  const segment = parseNonNegativeInt("--soak-segment-seconds", soakSegmentSeconds, {
    min: 60,
    max: soakTotal,
  });
  parseNonNegativeInt("--seed", seed, { min: 0, max: 4294967295 });

  const units = [];
  for (const profileName of profiles) {
    if (!HARDWARE_PROFILES.includes(profileName)) {
      throw new Error(`profile ${profileName} is not an unattended hardware profile`);
    }
    const profile = profilesSpec[profileName];
    if (!profile) throw new Error(`unknown profile: ${profileName}`);
    if (profileName === "soak") {
      const segmentCount = Math.ceil(soakTotal / segment);
      for (let index = 0; index < segmentCount; index += 1) {
        const duration = Math.min(segment, soakTotal - index * segment);
        units.push({
          id: `soak::segment-${String(index + 1).padStart(3, "0")}`,
          profile: profileName,
          kind: "soak-segment",
          repeat: null,
          segment_index: index + 1,
          duration_sec: duration,
          warmup_sec: profile.defaults.warmup_sec,
        });
      }
    } else {
      for (let repeat = 1; repeat <= repeats; repeat += 1) {
        units.push({
          id: `${profileName}::repeat-${String(repeat).padStart(3, "0")}`,
          profile: profileName,
          kind: "repeat",
          repeat,
          segment_index: null,
          duration_sec: profile.defaults.duration_sec,
          warmup_sec: profile.defaults.warmup_sec,
        });
      }
    }
  }
  const plan = {
    schema: PLAN_SCHEMA,
    profiles: [...profiles],
    repeats,
    soak_seconds: soakTotal,
    soak_segment_seconds: segment,
    seed,
    units,
  };
  plan.expected_seconds = planDurationSeconds(plan);
  plan.estimated_evidence_mb = estimateEvidenceMb(plan);
  plan.fingerprint = planFingerprint(plan);
  return plan;
}

function isPixelModelText(value) {
  return /(?:^|[^a-z])pixel(?:[^a-z]|$)/i.test(String(value || ""));
}

function defaultResolveAdb({ explicitPath, env }) {
  if (explicitPath) {
    return { path: explicitPath, available: existsSync(explicitPath), source: "argument" };
  }
  const candidate = findAdb(env);
  return candidate
    ? { path: candidate, available: true, source: "auto" }
    : { path: null, available: false, source: "auto" };
}

export function probePixelEndpoint({
  adb,
  env = process.env,
  runAdbFn = runAdb,
  serial = null,
  timeoutMs = 8000,
} = {}) {
  const blockers = [];
  const add = (code, detail) => blockers.push({ code, detail });
  if (!adb || !adb.available || !adb.path) {
    add(
      "adb_not_found",
      adb?.path
        ? `adb not found at ${adb.path}`
        : "adb not found on PATH, ADB_PATH, ANDROID_HOME or ANDROID_SDK_ROOT",
    );
    return { status: "blocked", blockers, device: null, devices: [] };
  }
  const listing = runAdbFn(adb.path, ["devices", "-l"], { timeoutMs, env });
  if (!listing.ok) {
    add("adb_devices_failed", listing.error || "adb devices -l failed");
    return { status: "blocked", blockers, device: null, devices: [] };
  }
  const devices = parseAdbDevices(listing.stdout);
  const scan = devices.map((device) => ({
    serial: device.serial,
    state: device.state,
    model: device.model || null,
    product: device.product || null,
    device: device.device || null,
    transport_id: device.transport_id || null,
  }));

  let selected = null;
  if (serial) {
    selected = devices.find((device) => device.serial === serial) ?? null;
    if (!selected) {
      add("second_endpoint_not_found", `adb serial ${serial} is not listed by adb devices -l`);
    } else if (selected.state !== "device") {
      add(
        selected.state === "unauthorized"
          ? "second_endpoint_unauthorized"
          : "second_endpoint_not_online",
        `adb serial ${serial} state is ${selected.state}; authorize USB debugging and reconnect`,
      );
      selected = null;
    }
  } else {
    const online = devices.filter((device) => device.state === "device");
    selected =
      online.find((device) =>
        isPixelModelText(`${device.model} ${device.product} ${device.device}`),
      ) ?? null;
    if (!selected) {
      const unauthorized = devices.find((device) => device.state === "unauthorized");
      if (unauthorized) {
        add(
          "second_endpoint_unauthorized",
          `device ${unauthorized.serial} is unauthorized; accept the USB debugging prompt on the device`,
        );
      }
      if (online.length === 0) {
        add("no_second_endpoint_online", "no Android device in state 'device'");
      } else {
        add(
          "second_endpoint_model_mismatch",
          `online devices [${online.map((device) => device.model || device.serial).join(", ")}] are not Pixel`,
        );
      }
    }
  }
  if (!selected) return { status: "blocked", blockers, device: null, devices: scan };

  const props = {};
  for (const prop of [
    "ro.product.manufacturer",
    "ro.product.model",
    "ro.product.device",
    "ro.build.version.release",
    "ro.build.version.sdk",
    "ro.serialno",
  ]) {
    const response = runAdbFn(adb.path, ["-s", selected.serial, "shell", "getprop", prop], {
      timeoutMs,
      env,
    });
    if (!response.ok) {
      add(
        "device_properties_unavailable",
        `getprop ${prop} failed on ${selected.serial}: ${response.error || "unknown error"}`,
      );
      return { status: "blocked", blockers, device: null, devices: scan };
    }
    props[prop] = String(response.stdout || "").trim();
  }
  const model = props["ro.product.model"] || selected.model || "";
  const manufacturer = props["ro.product.manufacturer"] || "";
  const sdkText = props["ro.build.version.sdk"] || "";
  const device = {
    kind: "android",
    role: "second_endpoint",
    expected_family: "Pixel",
    online: true,
    serial: selected.serial,
    transport_id: selected.transport_id || null,
    physical_serial: props["ro.serialno"] || null,
    matched_by: serial ? "explicit-serial" : "auto-pixel-model",
    manufacturer: manufacturer || null,
    model: model || null,
    product: selected.product || null,
    device_codename: props["ro.product.device"] || selected.device || null,
    android_release: props["ro.build.version.release"] || null,
    sdk_int: /^\d+$/.test(sdkText) ? Number(sdkText) : null,
  };
  if (!isPixelModelText(model) && !isPixelModelText(selected.model)) {
    add(
      "second_endpoint_model_mismatch",
      `selected device ${selected.serial} model is '${model || "unknown"}' (expected Pixel)`,
    );
    return { status: "blocked", blockers, device, devices: scan };
  }
  return { status: blockers.length ? "blocked" : "ready", blockers, device, devices: scan };
}

export function checkSecondEndpointApp({
  adb,
  serial,
  env = process.env,
  runAdbFn = runAdb,
  packageName = "com.aetherdesk",
  timeoutMs = 8000,
} = {}) {
  if (!adb?.path || !serial) {
    return {
      status: "unavailable",
      package: packageName,
      installed: null,
      reason: "second endpoint serial is unavailable",
    };
  }
  const result = runAdbFn(adb.path, ["-s", serial, "shell", "pm", "list", "packages", packageName], {
    timeoutMs,
    env,
  });
  if (!result.ok) {
    return {
      status: "unavailable",
      package: packageName,
      installed: null,
      reason: result.error || "adb pm list packages failed",
    };
  }
  const installed = String(result.stdout || "")
    .split(/\r?\n/)
    .some((line) => line.trim() === `package:${packageName}`);
  return {
    status: installed ? "ok" : "missing",
    package: packageName,
    installed,
    reason: installed ? null : `package ${packageName} is not installed on ${serial}`,
  };
}

export function checkHostSampler({
  platform = process.platform,
  env = process.env,
  existsFn = existsSync,
  runCommandFn = spawnSync,
  perfDir = HERE,
} = {}) {
  if (platform === "win32") {
    const systemRoot = env.SystemRoot || env.SYSTEMROOT || "C:\\Windows";
    const powershellPath = path.join(
      systemRoot,
      "System32",
      "WindowsPowerShell",
      "v1.0",
      "powershell.exe",
    );
    const scriptPath = path.join(perfDir, "windows-resource-sampler.ps1");
    const powershellExists = existsFn(powershellPath);
    const scriptExists = existsFn(scriptPath);
    const ok = powershellExists && scriptExists;
    return {
      status: ok ? "ok" : "unavailable",
      platform,
      sampler: "powershell-windows-resource-sampler",
      powershell_path: powershellPath,
      powershell_exists: powershellExists,
      script_path: scriptPath,
      script_exists: scriptExists,
      gpu_sampler: "optional:nvidia-smi",
      reason: ok ? null : "PowerShell or windows-resource-sampler.ps1 is missing",
    };
  }
  const proc = runCommandFn("ps", ["-o", "pid="], {
    encoding: "utf8",
    windowsHide: true,
    timeout: 3000,
    env,
  });
  const ok = proc.status === 0;
  return {
    status: ok ? "ok" : "unavailable",
    platform,
    sampler: "ps",
    gpu_sampler: "optional:nvidia-smi",
    reason: ok ? null : proc.error?.message || `ps exited ${proc.status}`,
  };
}

function resolveExistingAncestor(target, existsFn) {
  let current = path.resolve(target);
  while (!existsFn(current)) {
    const parent = path.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return current;
}

export function checkDiskBudget({
  outputDir,
  minFreeDiskMb,
  estimatedMb,
  statfsFn = statfsSync,
  existsFn = existsSync,
} = {}) {
  const requiredMb = Math.max(Number(minFreeDiskMb) || 0, Number(estimatedMb) || 0);
  try {
    const ancestor = resolveExistingAncestor(outputDir, existsFn);
    const stats = statfsFn(ancestor);
    const bsize = Number(stats.bsize ?? 0);
    const bavail = Number(stats.bavail ?? stats.bfree ?? 0);
    const freeMb = Math.floor((bsize * bavail) / (1024 * 1024));
    return {
      status: freeMb >= requiredMb ? "ok" : "insufficient",
      path: outputDir,
      statfs_path: ancestor,
      free_mb: freeMb,
      required_mb: requiredMb,
      min_free_disk_mb: minFreeDiskMb,
      estimated_evidence_mb: estimatedMb,
    };
  } catch (error) {
    return {
      status: "unavailable",
      path: outputDir,
      free_mb: null,
      required_mb: requiredMb,
      min_free_disk_mb: minFreeDiskMb,
      estimated_evidence_mb: estimatedMb,
      error: String(error?.message ?? error),
    };
  }
}

export function tcpReachable({ host, port, timeoutMs = 3000 }) {
  return new Promise((resolve) => {
    let settled = false;
    const socket = net.createConnection({ host, port });
    const finish = (ok) => {
      if (settled) return;
      settled = true;
      socket.destroy();
      resolve(ok);
    };
    socket.setTimeout(timeoutMs);
    socket.once("connect", () => finish(true));
    socket.once("timeout", () => finish(false));
    socket.once("error", () => finish(false));
  });
}

async function checkRelayConfig({
  relayUrl,
  relayTokenEnv,
  env,
  required,
  tcpReachableFn = tcpReachable,
}) {
  const tokenEnvName = relayTokenEnv || "AETHER_PROBE_TOKEN";
  const tokenPresent = Boolean(String(env[tokenEnvName] || "").trim());
  const urlText = String(relayUrl || env.AETHER_PROBE_URL || "").trim();
  const blockers = [];
  if (required) {
    if (!urlText) {
      blockers.push({
        code: "probe_url_missing",
        detail: "AETHER_PROBE_URL or --relay-url is required for relay profiles",
      });
    }
    if (!tokenPresent) {
      blockers.push({
        code: "probe_token_missing",
        detail: `environment variable ${tokenEnvName} is required for relay profiles (value is never printed)`,
      });
    }
  }
  let parsed = null;
  if (urlText) {
    try {
      const url = new URL(urlText);
      if (url.protocol !== "http:" && url.protocol !== "https:") {
        throw new Error("protocol must be http or https");
      }
      const port = url.port ? Number(url.port) : url.protocol === "https:" ? 443 : 80;
      parsed = { protocol: url.protocol, host: url.hostname, port };
    } catch (error) {
      blockers.push({
        code: "probe_url_invalid",
        detail: `relay probe URL is invalid (${String(error?.message ?? error)})`,
      });
    }
  }
  let reachable = null;
  if (parsed && (required || Boolean(relayUrl))) {
    reachable = await tcpReachableFn({ host: parsed.host, port: parsed.port, timeoutMs: 3000 });
    if (!reachable && required) {
      blockers.push({
        code: "relay_unreachable",
        detail: `TCP connect to ${parsed.host}:${parsed.port} failed`,
      });
    }
  }
  let status;
  if (blockers.length > 0) status = "blocked";
  else if (reachable === false) status = "unreachable-not-required";
  else if (required || reachable === true) status = "ok";
  else if (urlText) status = "configured-not-required";
  else status = "not-required";
  return {
    status,
    required,
    token_env: tokenEnvName,
    token_present: tokenPresent,
    url_present: Boolean(urlText),
    url: parsed,
    reachable,
    blockers,
  };
}

export async function runUnattendedPreflight({
  args,
  plan,
  profilesSpec = loadProfiles().profiles,
  env = process.env,
  deps = {},
} = {}) {
  const now = deps.now ?? (() => new Date());
  const platform = deps.platform ?? process.platform;
  const blockers = [];
  const addBlocker = (code, detail) => blockers.push({ code, detail });

  const fingerprintFn = deps.hardwareFingerprintFn ?? hardwareFingerprint;
  const provenanceFn = deps.gitProvenanceFn ?? gitProvenance;
  let hostFingerprint = null;
  try {
    hostFingerprint = fingerprintFn();
  } catch (error) {
    addBlocker("hardware_fingerprint_failed", String(error?.message ?? error));
  }
  let provenance = null;
  try {
    provenance = provenanceFn();
  } catch (error) {
    addBlocker("git_provenance_failed", String(error?.message ?? error));
  }
  if (provenance && provenance.dirty) {
    addBlocker(
      "worktree_dirty",
      "release-gate evidence requires a clean worktree; commit or stash changes first",
    );
  }

  const resolveAdbFn = deps.resolveAdbFn ?? defaultResolveAdb;
  const adb = resolveAdbFn({ explicitPath: args.adb ?? null, env });
  const deviceScan = probePixelEndpoint({
    adb,
    env,
    runAdbFn: deps.runAdbFn ?? runAdb,
    serial: args.secondEndpointSerial ?? null,
    timeoutMs: deps.adbTimeoutMs ?? 8000,
  });
  for (const blocker of deviceScan.blockers) blockers.push(blocker);

  const secondEndpointApp = checkSecondEndpointApp({
    adb,
    serial: deviceScan.device?.serial ?? args.secondEndpointSerial ?? null,
    env,
    runAdbFn: deps.runAdbFn ?? runAdb,
    packageName: deps.secondEndpointPackage ?? "com.aetherdesk",
  });
  if (secondEndpointApp.status !== "ok") {
    addBlocker(
      "second_endpoint_app_not_installed",
      secondEndpointApp.reason || "AetherDesk is not installed on the second endpoint",
    );
  }

  const requiresDualHost = plan.profiles.some(
    (name) => profilesSpec[name]?.requires_dual_host === true,
  );
  const target = String(args.target ?? env.AETHER_PERF_TARGET ?? "").trim();
  if (requiresDualHost && !target) {
    addBlocker(
      "target_endpoint_missing",
      "pass --target <endpoint-id> (or AETHER_PERF_TARGET) naming the real remote endpoint",
    );
  }

  const hostIsolation = String(args.hostIsolation ?? "not-established");
  if (hostIsolation !== "isolated") {
    addBlocker(
      "host_isolation_not_declared",
      `pass --host-isolation isolated when the runner is isolated (got '${hostIsolation}')`,
    );
  }

  const hostSamplerFn = deps.hostSamplerFn ?? ((options) => checkHostSampler(options));
  const sampler = hostSamplerFn({
    platform,
    env,
    existsFn: deps.existsSyncFn ?? existsSync,
    runCommandFn: deps.runCommandFn ?? spawnSync,
    perfDir: deps.perfDir ?? HERE,
  });
  if (sampler.status !== "ok") {
    addBlocker("host_sampler_unavailable", sampler.reason || "host resource sampler is unavailable");
  }

  const networkInterfacesFn = deps.networkInterfacesFn ?? os.networkInterfaces;
  let interfaces = {};
  try {
    interfaces = networkInterfacesFn() ?? {};
  } catch {
    interfaces = {};
  }
  const externalAddresses = [];
  for (const [name, entries] of Object.entries(interfaces)) {
    for (const entry of entries || []) {
      const family = entry.family;
      if (!entry.internal && (family === "IPv4" || family === "IPv6" || family === 4 || family === 6)) {
        externalAddresses.push({ name, family, address: entry.address });
      }
    }
  }
  if (externalAddresses.length === 0) {
    addBlocker("no_network_interface", "no non-internal IPv4/IPv6 network interface is available");
  }

  const requiresRelay = plan.profiles.some(
    (name) => profilesSpec[name]?.requires_relay_probe === true,
  );
  const relayCheck = await checkRelayConfig({
    relayUrl: args.relayUrl ?? null,
    relayTokenEnv: args.relayTokenEnv ?? null,
    env,
    required: requiresRelay,
    tcpReachableFn: deps.tcpReachableFn ?? tcpReachable,
  });
  for (const blocker of relayCheck.blockers) blockers.push(blocker);

  const requiresImpairment = plan.profiles.some(
    (name) => profilesSpec[name]?.requires_impairment_controller === true,
  );
  if (requiresImpairment && !args.networkInterface) {
    addBlocker(
      "network_impairment_interface_missing",
      "weak-net requires --network-interface naming the isolated controlled impairment interface",
    );
  }

  const duration = {
    expected_seconds: plan.expected_seconds,
    max_duration_seconds: args.maxDurationSeconds,
    ok: plan.expected_seconds <= args.maxDurationSeconds,
  };
  if (!duration.ok) {
    addBlocker(
      "duration_budget_exceeded",
      `planned ${plan.expected_seconds}s exceeds --max-duration-seconds ${args.maxDurationSeconds}s`,
    );
  }

  const diskOutputDir = args.outputDir
    ? path.resolve(args.outputDir)
    : path.join(REPO_ROOT, "artifacts", "perf");
  const disk = checkDiskBudget({
    outputDir: diskOutputDir,
    minFreeDiskMb: args.minFreeDiskMb,
    estimatedMb: plan.estimated_evidence_mb,
    statfsFn: deps.statfsFn ?? statfsSync,
    existsFn: deps.existsSyncFn ?? existsSync,
  });
  if (disk.status === "unavailable") {
    addBlocker("disk_probe_failed", disk.error || "statfs failed");
  } else if (disk.status === "insufficient") {
    addBlocker("disk_budget_insufficient", `free ${disk.free_mb}MB < required ${disk.required_mb}MB`);
  }

  const status = blockers.length > 0 ? "blocked" : "ready";
  return {
    schema: PREFLIGHT_SCHEMA,
    generated_at: now().toISOString(),
    label: "real-hardware unattended preflight",
    simulated: false,
    evidence_class: "real-hardware",
    status,
    blockers,
    device: deviceScan.device ?? null,
    device_scan: {
      adb: { path: adb.path ?? null, available: Boolean(adb.available), source: adb.source ?? null },
      devices: deviceScan.devices ?? [],
    },
    checks: {
      device: { status: deviceScan.status, blockers: deviceScan.blockers },
      second_endpoint_app: secondEndpointApp,
      target: {
        required: requiresDualHost,
        present: Boolean(target),
        source: args.target ? "argument" : target ? "environment" : null,
      },
      host_isolation: { declared: hostIsolation, required: "isolated" },
      host_sampler: sampler,
      relay: relayCheck,
      network_interfaces: {
        status: externalAddresses.length > 0 ? "ok" : "unavailable",
        external_count: externalAddresses.length,
        names: [...new Set(externalAddresses.map((entry) => entry.name))],
      },
      impairment_controller: {
        required: requiresImpairment,
        network_interface: args.networkInterface ?? null,
        status: requiresImpairment
          ? args.networkInterface
            ? "configured"
            : "missing"
          : "not-required",
      },
      duration_budget: duration,
      disk,
      provenance,
      worktree_clean: provenance ? provenance.dirty === false : null,
    },
    host: {
      platform,
      arch: process.arch,
      node: process.version,
      logical_cpus: os.cpus()?.length ?? null,
      memory_total_mb: Math.round(os.totalmem() / (1024 * 1024)),
      hardware_fingerprint: hostFingerprint,
    },
  };
}

export function createPendingCheckpoint({ plan, now = () => new Date() }) {
  const timestamp = now().toISOString();
  return {
    schema: CHECKPOINT_SCHEMA,
    bundle_id: `bundle-${timestamp.replace(/[:.]/g, "-")}`,
    created_at: timestamp,
    updated_at: timestamp,
    plan_fingerprint: plan.fingerprint,
    plan: {
      profiles: plan.profiles,
      repeats: plan.repeats,
      soak_seconds: plan.soak_seconds,
      soak_segment_seconds: plan.soak_segment_seconds,
      seed: plan.seed,
    },
    status: "pending",
    halt: null,
    units: plan.units.map((unit) => ({
      ...unit,
      state: "pending",
      attempts: [],
      current_attempt: null,
      interrupted: 0,
    })),
  };
}

export function saveCheckpoint(outputDir, checkpoint) {
  mkdirSync(outputDir, { recursive: true });
  const target = path.join(outputDir, "checkpoint.json");
  const temporary = `${target}.tmp-${process.pid}`;
  writeFileSync(temporary, `${JSON.stringify(checkpoint, null, 2)}\n`, "utf8");
  renameSync(temporary, target);
  return target;
}

export function loadOrCreateCheckpoint({
  outputDir,
  plan,
  resume = false,
  now = () => new Date(),
} = {}) {
  mkdirSync(outputDir, { recursive: true });
  const checkpointPath = path.join(outputDir, "checkpoint.json");
  if (existsSync(checkpointPath)) {
    if (!resume) {
      throw new Error(
        "checkpoint.json already exists in output directory; pass --resume or choose a new --output-dir",
      );
    }
    const checkpoint = JSON.parse(readFileSync(checkpointPath, "utf8"));
    if (checkpoint.schema !== CHECKPOINT_SCHEMA) {
      throw new Error(`unsupported checkpoint schema: ${String(checkpoint.schema)}`);
    }
    if (checkpoint.plan_fingerprint !== plan.fingerprint) {
      throw new Error(
        "existing checkpoint plan does not match current arguments; use the original options or a new --output-dir",
      );
    }
    const timestamp = now().toISOString();
    for (const unit of checkpoint.units) {
      if (unit.state === "running") {
        if (unit.current_attempt) {
          unit.attempts.push({
            attempt: unit.current_attempt.attempt,
            started_at: unit.current_attempt.started_at,
            ended_at: timestamp,
            exit_code: null,
            signal: null,
            timed_out: false,
            error: "orchestrator stopped before recording a result",
            runner_error: null,
            parse_error: null,
            result_path: null,
            result_sha256: null,
            result_status: null,
            schema_valid: false,
            schema_errors: [],
            release_gate_eligible: false,
            release_gate_reasons: [],
            state: "failed",
            status: "interrupted",
          });
        }
        unit.state = "pending";
        unit.current_attempt = null;
        unit.interrupted = (unit.interrupted ?? 0) + 1;
      }
    }
    checkpoint.status = "running";
    checkpoint.halt = null;
    checkpoint.updated_at = timestamp;
    saveCheckpoint(outputDir, checkpoint);
    return checkpoint;
  }
  const checkpoint = createPendingCheckpoint({ plan, now });
  saveCheckpoint(outputDir, checkpoint);
  return checkpoint;
}

export function unitDirectory(outputDir, unit) {
  const sub =
    unit.kind === "soak-segment"
      ? path.join("runs", "soak", `segment-${String(unit.segment_index).padStart(3, "0")}`)
      : path.join(
          "runs",
          unit.profile,
          `repeat-${String(unit.repeat).padStart(3, "0")}`,
        );
  return path.join(outputDir, sub);
}

export function unitResultPath(outputDir, unit) {
  return path.join(unitDirectory(outputDir, unit), "result.json");
}

function toBundlePath(outputDir, target) {
  return path.relative(path.resolve(outputDir), path.resolve(target)).split(path.sep).join("/");
}

export function evaluateUnitOutcome({
  unit,
  runResult,
  outputDir,
  schema = loadSchema(),
}) {
  const resultPath = runResult.resultPath ?? null;
  let resultJson = null;
  let parseError = null;
  let sha256 = null;
  let sizeBytes = null;
  if (resultPath && existsSync(resultPath)) {
    try {
      const raw = readFileSync(resultPath);
      sha256 = createHash("sha256").update(raw).digest("hex");
      sizeBytes = raw.length;
      resultJson = JSON.parse(raw.toString("utf8"));
    } catch (error) {
      parseError = String(error?.message ?? error);
    }
  }
  const schemaErrors = resultJson
    ? validateAgainstSchema(resultJson, schema)
    : [];
  const gate = resultJson ? evaluateReleaseGate(resultJson) : null;
  let state;
  let status;
  if (runResult.timedOut) {
    state = "timeout";
    status = "timeout";
  } else if (runResult.error) {
    state = "failed";
    status = "runner-error";
  } else if (!resultJson) {
    state = "failed";
    status = parseError ? "invalid-json" : "missing-result";
  } else if (schemaErrors.length > 0) {
    state = "failed";
    status = "invalid-schema";
  } else if (resultJson.status === "measured" && runResult.exitCode === 0) {
    state = "completed";
    status = "measured";
  } else if (
    (resultJson.status === "blocked" || resultJson.status === "unavailable") &&
    runResult.exitCode === 2
  ) {
    state = "blocked";
    status = resultJson.status;
  } else if (resultJson.status === "smoke") {
    state = "failed";
    status = "unexpected-smoke";
  } else {
    state = "failed";
    status = `unexpected-${String(resultJson.status)}-exit-${String(runResult.exitCode)}`;
  }
  const attempt = {
    attempt: (unit?.attempts?.length ?? 0) + 1,
    started_at: runResult.startedAt ?? null,
    ended_at: runResult.endedAt ?? new Date().toISOString(),
    exit_code: runResult.exitCode ?? null,
    signal: runResult.signal ?? null,
    timed_out: Boolean(runResult.timedOut),
    error: runResult.error ?? parseError ?? null,
    runner_error: runResult.error ?? null,
    parse_error: parseError,
    result_path:
      resultPath && existsSync(resultPath) ? toBundlePath(outputDir, resultPath) : null,
    result_sha256: sha256,
    result_size_bytes: sizeBytes,
    result_status: resultJson?.status ?? null,
    schema_valid: resultJson ? schemaErrors.length === 0 : false,
    schema_errors: schemaErrors,
    release_gate_eligible: gate?.eligible === true,
    release_gate_reasons: gate?.reasons ?? [],
    state,
    status,
  };
  return { state, status, attempt };
}

export function createRunBenchmarkUnitRunner({
  repoRoot = REPO_ROOT,
  nodePath = process.execPath,
  env = process.env,
  spawnSyncFn = spawnSync,
  scriptPath = path.join(repoRoot, "scripts", "perf", "run-benchmark.mjs"),
  profilesSpec = loadProfiles().profiles,
} = {}) {
  return async function runUnit(unit, { args, outputDir }) {
    const directory = unitDirectory(outputDir, unit);
    mkdirSync(directory, { recursive: true });
    const resultPath = path.join(directory, "result.json");
    const argv = [
      scriptPath,
      "--profile",
      unit.profile,
      "--hardware-runner",
      "--output",
      resultPath,
      "--seed",
      String(args.seed),
    ];
    const profile = profilesSpec[unit.profile] ?? {};
    const target = args.target || env.AETHER_PERF_TARGET || "";
    if (target) argv.push("--target", target);
    if (args.directAddr) argv.push("--direct-addr", args.directAddr);
    if (args.keyFile) argv.push("--key-file", args.keyFile);
    argv.push("--host-isolation", args.hostIsolation || "not-established");
    if (args.connectTimeoutSec) {
      argv.push("--connect-timeout-seconds", String(args.connectTimeoutSec));
    }
    if (args.adb) argv.push("--adb", args.adb);
    if (args.secondEndpointSerial) {
      argv.push("--second-endpoint-serial", args.secondEndpointSerial);
    }
    let relayUrl = "";
    if (profile.requires_relay_probe) {
      relayUrl = args.relayUrl || env.AETHER_PROBE_URL || "";
      if (relayUrl) argv.push("--relay-url", relayUrl);
      argv.push("--relay-token-env", args.relayTokenEnv || "AETHER_PROBE_TOKEN");
    }
    if (profile.requires_impairment_controller && args.networkInterface) {
      argv.push("--network-interface", args.networkInterface);
    }
    if (unit.kind === "soak-segment") {
      argv.push("--duration", String(unit.duration_sec));
    }
    const timeoutMs = Math.max(
      60_000,
      Math.round((unit.duration_sec + (unit.warmup_sec ?? 0) + 120) * 1000),
    );
    const startedAt = new Date().toISOString();
    const proc = spawnSyncFn(nodePath, argv, {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
      timeout: timeoutMs,
      maxBuffer: 20 * 1024 * 1024,
      env,
    });
    const endedAt = new Date().toISOString();
    const timedOut = Boolean(proc.error && proc.error.code === "ETIMEDOUT");
    const loggedArgv = argv.map((value) =>
      relayUrl && value === relayUrl ? "<relay-url>" : value,
    );
    const log = [
      `# unit: ${unit.id}`,
      `# command: ${[nodePath, ...loggedArgv].join(" ")}`,
      `# exit_code: ${proc.status ?? "null"}`,
      `# signal: ${proc.signal ?? "null"}`,
      `# timed_out: ${timedOut}`,
      ...(proc.error ? [`# spawn_error: ${proc.error.message}`] : []),
      "",
      "## stdout",
      proc.stdout ?? "",
      "",
      "## stderr",
      proc.stderr ?? "",
      "",
    ].join("\n");
    writeFileSync(path.join(directory, "runner.log"), log, "utf8");
    return {
      exitCode: proc.status ?? null,
      signal: proc.signal ?? null,
      timedOut,
      error: proc.error ? String(proc.error.message ?? proc.error) : null,
      startedAt,
      endedAt,
      resultPath,
    };
  };
}

export async function executePlan({
  plan,
  checkpoint,
  outputDir,
  args,
  preflight,
  runUnit,
  schema = loadSchema(),
  now = () => new Date(),
  onProgress = null,
} = {}) {
  mkdirSync(outputDir, { recursive: true });

  // A checkpointed "completed" unit is never trusted on resume: re-verify its
  // recorded result before skipping it, otherwise fall back to a fresh run.
  for (const unit of checkpoint.units) {
    if (unit.state !== "completed") continue;
    const verdict = verifyCompletedUnit({ outputDir, unit, schema });
    if (verdict.ok) continue;
    const previous = latestAttempt(unit);
    unit.attempts.push({
      attempt: unit.attempts.length + 1,
      started_at: null,
      ended_at: now().toISOString(),
      exit_code: null,
      signal: null,
      timed_out: false,
      error: `completed unit failed result verification: ${verdict.errors.join("; ")}`,
      runner_error: null,
      parse_error: null,
      result_path: previous?.result_path ?? null,
      result_sha256: null,
      result_size_bytes: null,
      result_status: previous?.result_status ?? null,
      schema_valid: false,
      schema_errors: [],
      release_gate_eligible: false,
      release_gate_reasons: verdict.errors,
      state: "failed",
      status: "result-unverified",
    });
    unit.state = "pending";
    unit.current_attempt = null;
    unit.interrupted = (unit.interrupted ?? 0) + 1;
  }

  checkpoint.status = "running";
  checkpoint.halt = null;
  checkpoint.updated_at = now().toISOString();
  saveCheckpoint(outputDir, checkpoint);

  for (const unit of checkpoint.units) {
    if (unit.state === "completed") continue;
    unit.state = "running";
    unit.current_attempt = {
      attempt: unit.attempts.length + 1,
      started_at: now().toISOString(),
    };
    checkpoint.status = "running";
    checkpoint.updated_at = unit.current_attempt.started_at;
    saveCheckpoint(outputDir, checkpoint);

    let runResult;
    try {
      runResult = await runUnit(unit, {
        outputDir,
        args,
        resultPath: unitResultPath(outputDir, unit),
      });
      if (!runResult || typeof runResult !== "object") {
        throw new Error("runner returned no outcome");
      }
    } catch (error) {
      runResult = {
        exitCode: null,
        signal: null,
        timedOut: false,
        error: String(error?.message ?? error),
        startedAt: unit.current_attempt.started_at,
        endedAt: now().toISOString(),
        resultPath: unitResultPath(outputDir, unit),
      };
    }

    const outcome = evaluateUnitOutcome({ unit, runResult, outputDir, schema });
    unit.attempts.push(outcome.attempt);
    unit.state = outcome.state;
    unit.current_attempt = null;
    checkpoint.updated_at = outcome.attempt.ended_at;

    if (outcome.state !== "completed") {
      checkpoint.status = outcome.state === "blocked" ? "blocked" : "failed";
      checkpoint.halt = {
        unit_id: unit.id,
        state: outcome.state,
        status: outcome.status,
        detail: outcome.attempt.error || outcome.attempt.status,
      };
      saveCheckpoint(outputDir, checkpoint);
      if (onProgress) onProgress({ unit, outcome, checkpoint });
      break;
    }
    checkpoint.status = "running";
    saveCheckpoint(outputDir, checkpoint);
    if (onProgress) onProgress({ unit, outcome, checkpoint });
  }

  if (checkpoint.units.every((unit) => unit.state === "completed")) {
    checkpoint.status = "completed";
    checkpoint.halt = null;
  }
  checkpoint.updated_at = now().toISOString();
  saveCheckpoint(outputDir, checkpoint);
  return checkpoint;
}

function latestAttempt(unit) {
  return unit?.attempts?.length ? unit.attempts[unit.attempts.length - 1] : null;
}

function isMeasuredCompleted(unit) {
  const attempt = latestAttempt(unit);
  return (
    unit.state === "completed" &&
    attempt?.schema_valid === true &&
    attempt?.result_status === "measured" &&
    attempt?.exit_code === 0
  );
}

/**
 * Fail-closed verification of a completed unit: the recorded result file must
 * exist inside the bundle, match its recorded sha256, parse as JSON, satisfy the
 * result schema and independently pass evaluateReleaseGate(). A checkpoint that
 * claims release_gate_eligible=true is never trusted on its own.
 */
export function verifyCompletedUnit({
  outputDir,
  unit,
  schema = loadSchema(),
  existsFn = existsSync,
  readFileFn = readFileSync,
} = {}) {
  const errors = [];
  const attempt = latestAttempt(unit);
  if (unit?.state !== "completed") {
    errors.push(`unit state is ${String(unit?.state)}, expected completed`);
  }
  if (!attempt) {
    return { ok: false, errors: [...errors, "unit has no recorded attempt"], result: null };
  }

  const root = path.resolve(outputDir);
  const rel = attempt.result_path;
  let raw = null;
  if (typeof rel !== "string" || rel.trim() === "") {
    errors.push("result_path is missing");
  } else if (path.isAbsolute(rel) || rel.split("/").includes("..")) {
    errors.push(`result_path escapes the bundle: ${rel}`);
  } else {
    const target = path.resolve(root, rel);
    if (target === root || !target.startsWith(`${root}${path.sep}`)) {
      errors.push(`result_path resolves outside the bundle: ${rel}`);
    } else if (!existsFn(target)) {
      errors.push(`result file is missing: ${rel}`);
    } else {
      try {
        raw = readFileFn(target);
      } catch (error) {
        errors.push(`result file is unreadable: ${rel} (${String(error?.message ?? error)})`);
      }
    }
  }

  const sha = attempt.result_sha256;
  if (typeof sha !== "string" || !/^[0-9a-f]{64}$/.test(sha)) {
    errors.push("result_sha256 is missing or not a 64-hex digest");
  } else if (raw) {
    const digest = createHash("sha256").update(raw).digest("hex");
    if (digest !== sha) errors.push("result_sha256 does not match the result file");
  }

  let result = null;
  if (raw) {
    try {
      result = JSON.parse(raw.toString("utf8"));
    } catch {
      errors.push("result file is not valid JSON");
    }
  }

  if (result) {
    for (const error of validateAgainstSchema(result, schema)) errors.push(`schema: ${error}`);
    const gate = evaluateReleaseGate(result);
    if (!gate.eligible) {
      for (const reason of gate.reasons) errors.push(`release gate: ${reason}`);
      if (attempt.release_gate_eligible === true) {
        errors.push(
          "checkpoint claims release_gate_eligible=true but the recomputed gate rejects the result",
        );
      }
    }
    if (result.status !== "measured") {
      errors.push(`result status is ${String(result.status)}, expected measured`);
    }
    if (attempt.exit_code !== 0) {
      errors.push(`recorded exit_code is ${String(attempt.exit_code)}, expected 0`);
    }
  }

  return { ok: errors.length === 0, errors, result };
}

function countStates(units) {
  const counts = {};
  for (const unit of units) {
    counts[unit.state] = (counts[unit.state] ?? 0) + 1;
  }
  return counts;
}

export function buildBundleSummary({
  plan,
  preflight,
  checkpoint,
  outputDir,
  schema = loadSchema(),
  now = () => new Date(),
} = {}) {
  const units = checkpoint?.units ?? [];
  const preflightBlocked = !preflight || preflight.status !== "ready";
  const preflightBlockers = preflight?.blockers ?? [];

  const verifications = new Map();
  for (const unit of units) {
    if (unit.state === "completed") {
      verifications.set(unit.id, verifyCompletedUnit({ outputDir, unit, schema }));
    }
  }
  const unverifiedUnits = units.filter((unit) => verifications.get(unit.id)?.ok !== true);

  const allCompleted = units.length > 0 && unverifiedUnits.length === 0;
  const blockedUnity = units.find((unit) => unit.state === "blocked") ?? null;
  const failedUnity =
    units.find((unit) => unit.state === "failed" || unit.state === "timeout") ?? null;

  const blockers = [...preflightBlockers];
  for (const unit of units) {
    const attempt = latestAttempt(unit);
    if (unit.state === "blocked") {
      blockers.push({
        code: "unit_blocked",
        unit_id: unit.id,
        detail:
          (attempt?.release_gate_reasons ?? []).join("; ") ||
          `run-benchmark exited ${String(attempt?.exit_code)} with status ${String(attempt?.result_status)}`,
      });
    }
  }
  for (const unit of unverifiedUnits) {
    blockers.push({
      code: "unit_result_unverified",
      unit_id: unit.id,
      detail: (verifications.get(unit.id)?.errors ?? ["result verification failed"]).join("; "),
    });
  }

  const perProfile = {};
  for (const profileName of plan?.profiles ?? []) {
    const profileUnits = units.filter((unit) => unit.profile === profileName);
    const attempts = profileUnits.map((unit) => latestAttempt(unit)).filter(Boolean);
    const measuredUnits = profileUnits.filter(
      (unit) => verifications.get(unit.id)?.ok === true && isMeasuredCompleted(unit),
    );
    const measuredResults = measuredUnits
      .map((unit) => verifications.get(unit.id)?.result ?? null)
      .filter(Boolean);
    const metricsQuantiles = {};
    for (const [key, extract] of METRIC_EXTRACTORS) {
      const values = measuredResults.map(extract);
      metricsQuantiles[key] = summarizeSamples(values);
    }
    const attemptStatuses = {};
    for (const attempt of attempts) {
      attemptStatuses[attempt.status] = (attemptStatuses[attempt.status] ?? 0) + 1;
    }
    const releaseGateReasons = [
      ...new Set(attempts.flatMap((attempt) => attempt.release_gate_reasons ?? [])),
    ];
    perProfile[profileName] = {
      planned_units: profileUnits.length,
      completed_units: profileUnits.filter((unit) => unit.state === "completed").length,
      measured_units: measuredUnits.length,
      states: countStates(profileUnits),
      exit_codes: profileUnits.map((unit) => latestAttempt(unit)?.exit_code ?? null),
      attempt_statuses: attemptStatuses,
      metrics_quantiles: metricsQuantiles,
      quantile_aggregation:
        "one metrics.<key>.value per measured repeat/segment; quantiles across measured units",
      release_gate_eligible:
        profileUnits.length > 0 &&
        profileUnits.every(
          (unit) =>
            unit.state === "completed" &&
            verifications.get(unit.id)?.ok === true &&
            latestAttempt(unit)?.release_gate_eligible === true,
        ),
      release_gate_reasons: releaseGateReasons,
    };
  }

  let soak = null;
  if ((plan?.profiles ?? []).includes("soak")) {
    const soakUnits = units
      .filter((unit) => unit.profile === "soak")
      .sort((left, right) => left.segment_index - right.segment_index);
    const soakCompleted = soakUnits.filter(
      (unit) => verifications.get(unit.id)?.ok === true && isMeasuredCompleted(unit),
    );
    const plannedSeconds = Number(plan?.soak_seconds ?? 0);
    const coveredSeconds = soakCompleted.reduce(
      (total, unit) => total + Number(unit.duration_sec ?? 0),
      0,
    );
    const gapsMs = [];
    for (let index = 1; index < soakCompleted.length; index += 1) {
      const previousEnd = Date.parse(latestAttempt(soakCompleted[index - 1])?.ended_at ?? "");
      const currentStart = Date.parse(latestAttempt(soakCompleted[index])?.started_at ?? "");
      if (Number.isFinite(previousEnd) && Number.isFinite(currentStart)) {
        gapsMs.push(Math.max(0, currentStart - previousEnd));
      }
    }
    const complete =
      soakUnits.length > 0 &&
      soakCompleted.length === soakUnits.length &&
      coveredSeconds >= plannedSeconds;
    soak = {
      planned_seconds: plannedSeconds,
      segment_seconds: plan?.soak_segment_seconds ?? null,
      segments_planned: soakUnits.length,
      segments_completed: soakCompleted.length,
      covered_seconds: coveredSeconds,
      remaining_seconds: Math.max(0, plannedSeconds - coveredSeconds),
      complete,
      segmented: soakUnits.length > 1,
      single_continuous_session: soakUnits.length === 1 && complete,
      continuous_claim:
        soakUnits.length === 1 && complete
          ? "single uninterrupted process session covering the full soak duration"
          : "segmented checkpointed soak; not a single uninterrupted process session",
      inter_segment_gaps_ms: gapsMs,
      max_inter_segment_gap_ms: gapsMs.length > 0 ? Math.max(...gapsMs) : null,
      note:
        soakUnits.length === 1 && complete
          ? "One continuous run of the configured soak duration."
          : "Soak is split into checkpointed segments so a crash can resume; record any inter-segment gap.",
    };
  }

  let status;
  let statusReason;
  if (preflightBlocked) {
    status = "blocked";
    statusReason = `preflight blocked: ${preflightBlockers
      .map((blocker) => `${blocker.code}: ${blocker.detail}`)
      .join("; ")}`;
  } else if (blockedUnity) {
    status = "blocked";
    const attempt = latestAttempt(blockedUnity);
    statusReason = `unit ${blockedUnity.id} blocked: ${
      (attempt?.release_gate_reasons ?? []).join("; ") || attempt?.status || "blocked"
    }`;
  } else if (failedUnity) {
    status = "failed";
    const attempt = latestAttempt(failedUnity);
    statusReason = `unit ${failedUnity.id} ${failedUnity.state}: ${attempt?.status || "failed"}`;
  } else if (unverifiedUnits.length > 0) {
    status = "failed";
    const first = unverifiedUnits[0];
    statusReason = `unit ${first.id} result failed verification: ${(
      verifications.get(first.id)?.errors ?? []
    ).join("; ")}`;
  } else if (!allCompleted) {
    const remaining = units.filter((unit) => unit.state !== "completed").length;
    status = "incomplete";
    statusReason = `${remaining} of ${units.length} planned units are not completed`;
  } else {
    status = "completed";
    statusReason = "all planned units completed with measured results";
  }

  const releaseGateReasons = new Set();
  if (preflightBlocked) releaseGateReasons.add("preflight is not ready");
  if (blockedUnity) releaseGateReasons.add(`unit ${blockedUnity.id} is blocked`);
  if (failedUnity) releaseGateReasons.add(`unit ${failedUnity.id} is ${failedUnity.state}`);
  if (!allCompleted) {
    releaseGateReasons.add(
      `${units.filter((unit) => unit.state === "completed").length}/${units.length} units completed`,
    );
  }
  if (soak && !soak.complete) releaseGateReasons.add("8h soak is incomplete");
  for (const unit of unverifiedUnits) {
    releaseGateReasons.add(`unit ${unit.id} result failed verification`);
  }
  for (const unit of units) {
    const attempt = latestAttempt(unit);
    if (!attempt) continue;
    if (unit.state === "completed" && attempt.release_gate_eligible !== true) {
      for (const reason of attempt.release_gate_reasons ?? []) {
        releaseGateReasons.add(`${unit.id}: ${reason}`);
      }
      if ((attempt.release_gate_reasons ?? []).length === 0) {
        releaseGateReasons.add(`${unit.id}: release_gate_eligible=false`);
      }
    }
  }
  const releaseGateEligible =
    !preflightBlocked &&
    allCompleted &&
    unverifiedUnits.length === 0 &&
    units.every((unit) => latestAttempt(unit)?.release_gate_eligible === true) &&
    (!soak || soak.complete);

  const unitSummaries = units.map((unit) => {
    const attempt = latestAttempt(unit);
    const verdict = verifications.get(unit.id) ?? null;
    return {
      id: unit.id,
      profile: unit.profile,
      kind: unit.kind,
      repeat: unit.repeat,
      segment_index: unit.segment_index,
      duration_sec: unit.duration_sec,
      state: unit.state,
      attempts: unit.attempts.length,
      interrupted: unit.interrupted ?? 0,
      exit_code: attempt?.exit_code ?? null,
      result_path: attempt?.result_path ?? null,
      result_sha256: attempt?.result_sha256 ?? null,
      schema_valid: attempt?.schema_valid ?? null,
      result_verified: verdict ? verdict.ok : false,
      result_verification_errors: verdict?.errors ?? [],
      release_gate_eligible: attempt?.release_gate_eligible ?? false,
      started_at: attempt?.started_at ?? null,
      ended_at: attempt?.ended_at ?? null,
      error: attempt?.error ?? null,
      attempt_history: unit.attempts.map((entry) => ({
        attempt: entry.attempt,
        status: entry.status,
        state: entry.state,
        exit_code: entry.exit_code,
        result_path: entry.result_path,
        result_sha256: entry.result_sha256,
        started_at: entry.started_at,
        ended_at: entry.ended_at,
      })),
    };
  });

  const summary = {
    schema: SUMMARY_SCHEMA,
    label: "real-hardware unattended evidence bundle (simulated weak net excluded)",
    simulated: false,
    evidence_class: "real-hardware",
    generated_at: now().toISOString(),
    bundle_id: checkpoint?.bundle_id ?? null,
    status,
    status_reason: statusReason,
    exit_code: status === "blocked" ? 2 : status === "completed" && releaseGateEligible ? 0 : 1,
    release_gate_eligible: releaseGateEligible,
    release_gate_reasons: [...releaseGateReasons],
    blockers,
    plan: {
      profiles: plan?.profiles ?? [],
      repeats: plan?.repeats ?? null,
      soak_seconds: plan?.soak_seconds ?? null,
      soak_segment_seconds: plan?.soak_segment_seconds ?? null,
      seed: plan?.seed ?? null,
      expected_seconds: plan?.expected_seconds ?? null,
      estimated_evidence_mb: plan?.estimated_evidence_mb ?? null,
      fingerprint: plan?.fingerprint ?? null,
    },
    device: preflight?.device ?? null,
    environment: preflight?.host ?? null,
    provenance: preflight?.checks?.provenance ?? null,
    preflight: "preflight.json",
    checkpoint: existsSync(path.join(outputDir, "checkpoint.json")) ? "checkpoint.json" : null,
    per_profile: perProfile,
    soak,
    units: unitSummaries,
    exit_codes: {
      overall: status === "blocked" ? 2 : status === "completed" && releaseGateEligible ? 0 : 1,
      per_unit: unitSummaries.map((unit) => ({ id: unit.id, exit_code: unit.exit_code })),
    },
    notes: [
      "Quantiles aggregate one metrics.<key>.value per measured repeat/segment of the same profile.",
      "A bundle is only release-gate eligible when every planned unit is measured, schema-valid and release_gate_eligible=true.",
      "Simulated weak-net evidence must stay in a separate record and is never counted in this bundle or the 8h soak conclusion.",
    ],
  };
  return summary;
}

function walkBundleFiles(rootDir, relative = "") {
  const directory = relative ? path.join(rootDir, ...relative.split("/")) : rootDir;
  const entries = readdirSync(directory, { withFileTypes: true });
  const files = [];
  for (const entry of entries) {
    const rel = relative ? `${relative}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      files.push(...walkBundleFiles(rootDir, rel));
    } else if (entry.isFile() && rel !== "MANIFEST.json") {
      files.push(rel);
    }
  }
  return files;
}

export function writeBundleManifest(outputDir, { now = () => new Date() } = {}) {
  const root = path.resolve(outputDir);
  const files = walkBundleFiles(root).sort();
  const entries = files.map((rel) => {
    const raw = readFileSync(path.join(root, ...rel.split("/")));
    return {
      path: rel,
      size_bytes: raw.length,
      sha256: createHash("sha256").update(raw).digest("hex"),
    };
  });
  const manifest = {
    schema: MANIFEST_SCHEMA,
    generated_at: now().toISOString(),
    file_count: entries.length,
    files: entries,
  };
  writeFileSync(path.join(root, "MANIFEST.json"), `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  return manifest;
}

export function verifyBundleManifest(outputDir) {
  const root = path.resolve(outputDir);
  let manifest = null;
  const errors = [];
  try {
    manifest = JSON.parse(readFileSync(path.join(root, "MANIFEST.json"), "utf8"));
  } catch (error) {
    return {
      valid: false,
      errors: [`MANIFEST.json unreadable: ${String(error?.message ?? error)}`],
      manifest: null,
    };
  }
  if (manifest.schema !== MANIFEST_SCHEMA) {
    errors.push(`unexpected manifest schema: ${String(manifest.schema)}`);
  }
  const listed = new Set();
  for (const entry of manifest.files ?? []) {
    const rel = entry?.path;
    if (
      typeof rel !== "string" ||
      rel.length === 0 ||
      path.isAbsolute(rel) ||
      rel.split("/").includes("..")
    ) {
      errors.push(`invalid manifest path: ${String(rel)}`);
      continue;
    }
    listed.add(rel);
    const target = path.join(root, ...rel.split("/"));
    try {
      const raw = readFileSync(target);
      if (raw.length !== entry.size_bytes) errors.push(`size mismatch: ${rel}`);
      const digest = createHash("sha256").update(raw).digest("hex");
      if (digest !== entry.sha256) errors.push(`sha256 mismatch: ${rel}`);
    } catch {
      errors.push(`missing file: ${rel}`);
    }
  }
  for (const rel of walkBundleFiles(root)) {
    if (!listed.has(rel)) errors.push(`unlisted file: ${rel}`);
  }
  errors.push(...verifyBundleUnits(root));
  return { valid: errors.length === 0, errors, manifest };
}

function verifyBundleUnits(root) {
  const errors = [];
  const checkpointPath = path.join(root, "checkpoint.json");
  if (!existsSync(checkpointPath)) return errors;
  let checkpoint = null;
  try {
    checkpoint = JSON.parse(readFileSync(checkpointPath, "utf8"));
  } catch (error) {
    return [`checkpoint.json unreadable: ${String(error?.message ?? error)}`];
  }
  const schema = loadSchema();
  const failedUnitIds = [];
  for (const unit of checkpoint?.units ?? []) {
    if (unit?.state !== "completed") continue;
    const verdict = verifyCompletedUnit({ outputDir: root, unit, schema });
    if (verdict.ok) continue;
    failedUnitIds.push(unit.id);
    for (const error of verdict.errors) errors.push(`unit ${unit.id}: ${error}`);
  }
  const summaryPath = path.join(root, "summary.json");
  if (failedUnitIds.length > 0 && existsSync(summaryPath)) {
    try {
      const summary = JSON.parse(readFileSync(summaryPath, "utf8"));
      if (summary?.status === "completed") {
        errors.push("summary claims status=completed while unit result verification failed");
      }
      if (summary?.release_gate_eligible === true) {
        errors.push(
          "summary claims release_gate_eligible=true while unit result verification failed",
        );
      }
    } catch (error) {
      errors.push(`summary.json unreadable: ${String(error?.message ?? error)}`);
    }
  }
  return errors;
}

export function summaryExitCode(summary) {
  if (summary.status === "blocked") return 2;
  if (summary.status === "completed" && summary.release_gate_eligible) return 0;
  return 1;
}

export function loadCheckpointForSummary({ outputDir, plan, now = () => new Date() }) {
  const checkpointPath = path.join(outputDir, "checkpoint.json");
  if (existsSync(checkpointPath)) {
    try {
      return JSON.parse(readFileSync(checkpointPath, "utf8"));
    } catch {
      // fall through to an in-memory pending checkpoint
    }
  }
  return createPendingCheckpoint({ plan, now });
}

export function writeBundleArtifacts({
  outputDir,
  plan,
  preflight,
  checkpoint,
  now = () => new Date(),
} = {}) {
  mkdirSync(outputDir, { recursive: true });
  writeFileSync(
    path.join(outputDir, "preflight.json"),
    `${JSON.stringify(preflight, null, 2)}\n`,
    "utf8",
  );
  const summary = buildBundleSummary({ plan, preflight, checkpoint, outputDir, now });
  writeFileSync(
    path.join(outputDir, "summary.json"),
    `${JSON.stringify(summary, null, 2)}\n`,
    "utf8",
  );
  const manifest = writeBundleManifest(outputDir, { now });
  return { summary, manifest };
}
