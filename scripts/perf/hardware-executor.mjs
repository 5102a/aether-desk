import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";

import {
  REPO_ROOT,
  evaluateReleaseGate,
  metric,
  missingBinaryStatus,
  sanitizeArtifactPath,
  summarizeSamples,
} from "./lib.mjs";
import { startResourceSampler } from "./resource-sampler.mjs";
import { runSsimComparison } from "./ssim.mjs";

export const TRACE_SCHEMA = "aetherdesk.perf-hardware-trace/v1";
export const INPUT_INJECTOR_CONTRACT = "aetherdesk.perf-input-injector/v1";
export const DEFAULT_SECOND_ENDPOINT_PACKAGE = "com.aetherdesk";

export const DEFAULT_VIEWER = {
  win32: path.join(
    process.env.LOCALAPPDATA ?? path.join(os.homedir(), "AppData", "Local"),
    "Programs",
    "AetherDesk",
    "aether-viewer.exe",
  ),
  darwin: "/Applications/AetherDesk.app/Contents/MacOS/aether-viewer",
  linux: "/usr/local/bin/aether-viewer",
};

export const DEFAULT_HOST = {
  win32: path.join(
    process.env.LOCALAPPDATA ?? path.join(os.homedir(), "AppData", "Local"),
    "Programs",
    "AetherDesk",
    "aether-host.exe",
  ),
  darwin: "/Applications/AetherDesk.app/Contents/MacOS/aether-host",
  linux: "/usr/local/bin/aether-host",
};

const REDACTED = "<redacted>";

export function sanitizedEnv(extra = {}) {
  return {
    ...process.env,
    ...extra,
  };
}

export function runCapture(exe, args, options = {}) {
  const started = performance.now();
  const proc = spawnSync(exe, args, {
    encoding: "utf8",
    windowsHide: true,
    timeout: options.timeoutMs ?? 15_000,
    env: options.env ?? sanitizedEnv(),
    maxBuffer: 20 * 1024 * 1024,
  });
  return {
    status: proc.status,
    stdout: proc.stdout ?? "",
    stderr: proc.stderr ?? "",
    error: proc.error ? String(proc.error.message ?? proc.error) : null,
    elapsed_ms: performance.now() - started,
  };
}

export function resolveBinary(explicit, defaults, envName) {
  const candidate = explicit || process.env[envName] || defaults[process.platform] || null;
  return candidate && existsSync(candidate) ? path.resolve(candidate) : candidate;
}

export function binaryInfo(binary, options = {}) {
  const { args = ["version", "--json"], runCaptureFn = runCapture } = options ?? {};
  if (!binary || !existsSync(binary)) {
    return { path: binary, exists: false, version: null, git_sha: null, raw: null };
  }
  const result = runCaptureFn(binary, args, { timeoutMs: 10_000 });
  let parsed = null;
  try {
    parsed = JSON.parse(result.stdout);
  } catch {
    parsed = null;
  }
  return {
    path: binary,
    exists: true,
    version: parsed?.local?.app_version ?? null,
    git_sha: parsed?.local?.git_sha ?? null,
    raw: parsed,
    exit_code: result.status,
  };
}

export function runViewerProbeAsync(exe, args, options = {}) {
  let viewerPid = null;
  const promise = new Promise((resolve) => {
    const started = performance.now();
    const child = spawn(exe, args, {
      windowsHide: true,
      env: options.env ?? sanitizedEnv(),
      stdio: ["ignore", "pipe", "pipe"],
    });
    viewerPid = child.pid ?? null;
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      try {
        child.kill();
      } catch {
        // The viewer may have already exited.
      }
    }, options.timeoutMs ?? 15_000);
    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
    });
    child.once("error", (error) => {
      clearTimeout(timer);
      resolve({
        status: null,
        stdout,
        stderr,
        error: String(error?.message ?? error),
        elapsed_ms: performance.now() - started,
        timed_out: timedOut,
        pid: viewerPid,
      });
    });
    child.once("close", (code) => {
      clearTimeout(timer);
      resolve({
        status: code,
        stdout,
        stderr,
        error: null,
        elapsed_ms: performance.now() - started,
        timed_out: timedOut,
        pid: viewerPid,
      });
    });
  });
  return {
    promise,
    get pid() {
      return viewerPid;
    },
  };
}

export function redactSecrets(text, secrets = []) {
  let output = String(text ?? "");
  for (const secret of secrets) {
    const value = String(secret ?? "");
    if (value.length >= 4) output = output.split(value).join(REDACTED);
  }
  return output;
}

/**
 * The viewer CLI resolves its AetherDesk config directory from APPDATA / HOME /
 * XDG_CONFIG_HOME (`aether_desk_config_dir()`), never from argv. Hardware runs
 * therefore point those variables at a throwaway directory so the relay token is
 * read from a file instead of being passed on the command line.
 */
export function configEnvFor(root, platform = process.platform) {
  if (platform === "win32") return { APPDATA: root };
  if (platform === "darwin") return { HOME: root };
  return { XDG_CONFIG_HOME: root };
}

export function configFileFor(root, platform = process.platform) {
  if (platform === "win32") return path.join(root, "AetherDesk", "app-config.json");
  if (platform === "darwin") {
    return path.join(root, "Library", "Application Support", "AetherDesk", "app-config.json");
  }
  return path.join(root, "aether-desk", "app-config.json");
}

export function writeIsolatedRelayConfig({ root, platform, relayUrl, relayToken }) {
  const configPath = configFileFor(root, platform);
  mkdirSync(path.dirname(configPath), { recursive: true });
  const body = {
    relay_url: relayUrl,
    backup_relay_urls: [],
    relay_from_invite: false,
    relay_token: relayToken,
    allow_relay_fallback: true,
    allow_relay_media: true,
  };
  writeFileSync(configPath, `${JSON.stringify(body, null, 2)}\n`, { encoding: "utf8", mode: 0o600 });
  return configPath;
}

export function buildProbeArgs({
  profile,
  args,
  target,
  directAddrs = [],
  keyFile = null,
  durationSec,
}) {
  const argv = ["probe", target, "--duration", String(Math.max(2, Math.round(durationSec)))];
  argv.push("--timeout", String(Math.max(20, Number(args.connectTimeoutSec ?? 30))));
  for (const addr of directAddrs) {
    if (addr) argv.push("--direct-addr", addr);
  }
  if (keyFile) argv.push("--key-file", keyFile);
  if (profile?.inputs?.audio) argv.push("--test-audio");
  if (profile?.inputs?.reconnect) argv.push("--test-reconnect");
  if (profile?.inputs?.pointer) argv.push("--test-pointer");
  if (profile?.inputs?.display_switch) argv.push("--test-display-switch");
  argv.push("--json");
  return argv;
}

export function buildNetemCommands({ iface, profile }) {
  const network = profile?.network ?? {};
  const rtt = Number(network.rtt_ms ?? 0);
  const jitter = Number(network.jitter_ms ?? 0);
  const loss = Number(network.loss_pct ?? 0);
  const delayMs = Math.max(0, rtt / 2);
  const apply = ["qdisc", "replace", "dev", iface, "root", "netem", "delay", `${delayMs}ms`];
  if (jitter > 0) apply.push(`${jitter}ms`, "distribution", "normal");
  if (loss > 0) apply.push("loss", `${loss}%`);
  return {
    tool: "tc",
    interface: iface,
    delay_ms: delayMs,
    jitter_ms: jitter,
    loss_pct: loss,
    burst_pct: network.burst_pct ?? null,
    apply_args: apply,
    verify_args: ["qdisc", "show", "dev", iface],
    revert_args: ["qdisc", "del", "dev", iface, "root"],
    note: "burst_pct is recorded only; plain netem loss does not reproduce burst loss",
  };
}

export function parseAndroidTop(output, pid) {
  const lines = String(output ?? "").split(/\r?\n/);
  let header = null;
  for (const line of lines) {
    const tokens = line.trim().split(/\s+/).filter(Boolean);
    if (tokens.length === 0) continue;
    if (tokens[0] === "PID" && tokens.some((token) => /^(?:%CPU|CPU%)$/i.test(token))) {
      header = tokens;
      continue;
    }
    if (!header) continue;
    if (Number(tokens[0]) !== Number(pid)) continue;
    const cpuIndex = header.findIndex((token) => /^(?:%CPU|CPU%)$/i.test(token));
    const resIndex = header.findIndex((token) => /^RES$/i.test(token));
    if (cpuIndex < 0 || resIndex < 0) return null;
    const cpu = Number(String(tokens[cpuIndex] ?? "").replace("%", ""));
    const rss = parseSizeMb(tokens[resIndex]);
    if (!Number.isFinite(cpu) || rss === null) return null;
    return { cpu_percent: cpu, rss_mb: rss };
  }
  return null;
}

function parseSizeMb(token) {
  const match = /^([0-9]*\.?[0-9]+)([KMGT])?$/i.exec(String(token ?? "").trim());
  if (!match) return null;
  const value = Number(match[1]);
  const unit = (match[2] ?? "K").toUpperCase();
  const multiplier = { K: 1 / 1024, M: 1, G: 1024, T: 1024 * 1024 }[unit];
  if (!Number.isFinite(value) || multiplier === undefined) return null;
  return value * multiplier;
}

export function startAdbProcessSampler({
  adbPath,
  serial,
  packageName = DEFAULT_SECOND_ENDPOINT_PACKAGE,
  intervalMs = 1000,
  runAdbFn,
  setIntervalFn = setInterval,
  clearIntervalFn = clearInterval,
  nowFn = () => performance.now(),
}) {
  const samples = [];
  const blocked = (reason) => ({
    async stop() {
      return {
        status: "blocked",
        reason,
        scope: "second-endpoint-process",
        package: packageName,
        pid: null,
        interval_ms: intervalMs,
        cpu_normalization: "android_top_percent_of_single_core",
        sample_count: 0,
        samples: [],
      };
    },
  });
  if (!adbPath || !serial || typeof runAdbFn !== "function") {
    return blocked("adb path or second-endpoint serial is unavailable");
  }
  const resolve = runAdbFn(adbPath, ["-s", serial, "shell", "pidof", packageName], { timeoutMs: 8000 });
  const pidText = String(resolve?.stdout ?? "").trim().split(/\s+/)[0] ?? "";
  if (!resolve?.ok || !/^\d+$/.test(pidText)) {
    return blocked(`adb pidof ${packageName} did not return a pid`);
  }
  const pid = Number(pidText);
  const startedAt = nowFn();
  const timer = setIntervalFn(() => {
    const result = runAdbFn(
      adbPath,
      ["-s", serial, "shell", "top", "-b", "-n", "1", "-p", String(pid)],
      { timeoutMs: 8000 },
    );
    if (!result?.ok) return;
    const parsed = parseAndroidTop(result.stdout, pid);
    if (!parsed) return;
    samples.push({
      elapsed_ms: Math.round((nowFn() - startedAt) * 1000) / 1000,
      cpu_percent: parsed.cpu_percent,
      rss_mb: parsed.rss_mb,
    });
  }, Math.max(250, intervalMs));
  return {
    async stop() {
      clearIntervalFn(timer);
      return {
        status: samples.length > 0 ? "ok" : "blocked",
        reason: samples.length > 0 ? null : "no adb top samples could be parsed",
        scope: "second-endpoint-process",
        package: packageName,
        pid,
        interval_ms: intervalMs,
        cpu_normalization: "android_top_percent_of_single_core",
        sample_count: samples.length,
        samples,
      };
    },
  };
}

export function runInputInjector({
  injectorPath,
  samples,
  seed,
  durationSec,
  outputPath,
  runCommandFn = spawnSync,
}) {
  const argv = [
    "--samples",
    String(samples),
    "--seed",
    String(seed),
    "--duration",
    String(durationSec),
    "--output",
    outputPath,
  ];
  const proc = runCommandFn(injectorPath, argv, {
    encoding: "utf8",
    windowsHide: true,
    timeout: Math.max(30_000, Math.round(durationSec * 1000) + 30_000),
  });
  if (proc.status !== 0) {
    return {
      ok: false,
      reason: `input injector exited ${String(proc.status)}`,
      contract: INPUT_INJECTOR_CONTRACT,
      samples: [],
      hardware_injection_verified: false,
    };
  }
  let payload = null;
  try {
    payload = JSON.parse(readFileSync(outputPath, "utf8"));
  } catch (error) {
    return {
      ok: false,
      reason: `input injector output is not valid JSON: ${String(error?.message ?? error)}`,
      contract: INPUT_INJECTOR_CONTRACT,
      samples: [],
      hardware_injection_verified: false,
    };
  }
  const rawSamples = Array.isArray(payload?.samples) ? payload.samples : [];
  const latencies = rawSamples
    .map((sample) => Number(sample?.latency_ms))
    .filter((value) => Number.isFinite(value));
  if (payload?.hardware_injection_verified !== true) {
    return {
      ok: false,
      reason: "input injector did not report hardware_injection_verified=true",
      contract: INPUT_INJECTOR_CONTRACT,
      samples: [],
      hardware_injection_verified: false,
    };
  }
  if (latencies.length === 0 || latencies.length !== rawSamples.length) {
    return {
      ok: false,
      reason: "input injector returned no finite latency samples",
      contract: INPUT_INJECTOR_CONTRACT,
      samples: [],
      hardware_injection_verified: false,
    };
  }
  return {
    ok: true,
    reason: null,
    contract: INPUT_INJECTOR_CONTRACT,
    samples: rawSamples,
    latencies,
    hardware_injection_verified: true,
  };
}

export function evaluateHardwarePrerequisites({
  profile,
  args,
  env = process.env,
  platform = process.platform,
  existsFn = existsSync,
  viewerInfo = null,
}) {
  const blockers = [];
  const add = (code, detail) => blockers.push({ code, detail });

  if (!args.hardwareRunner) {
    add("hardware_runner_flag_missing", "--hardware-runner is required for hardware profiles");
  }
  if (args.loopbackOnly) {
    add("loopback_only_requested", "loopback-only results are not eligible for hardware benchmarks");
  }
  if (args.synthetic) {
    add("synthetic_requested", "synthetic results are not eligible for hardware benchmarks");
  }

  const target = String(args.target ?? env.AETHER_PERF_TARGET ?? "").trim();
  if (profile?.requires_dual_host && !target) {
    add(
      "target_endpoint_missing",
      "requires --target <endpoint-id> (or AETHER_PERF_TARGET) naming the real remote endpoint",
    );
  }

  const hostIsolation = String(args.hostIsolation ?? "not-established");
  if (hostIsolation !== "isolated") {
    add(
      "host_isolation_not_declared",
      `--host-isolation must be 'isolated' (got '${hostIsolation}'); the harness never asserts runner isolation implicitly`,
    );
  }

  const tokenEnvName = args.relayTokenEnv || "AETHER_PROBE_TOKEN";
  const relayUrl = String(args.relayUrl ?? env.AETHER_PROBE_URL ?? "").trim();
  if (profile?.requires_relay_probe) {
    if (!relayUrl) {
      add("relay_url_missing", "requires --relay-url (or AETHER_PROBE_URL) for the isolated relay");
    }
    if (!String(env[tokenEnvName] ?? "").trim()) {
      add(
        "relay_token_missing",
        `requires relay token in env var ${tokenEnvName} (the value is never passed in argv)`,
      );
    }
  }

  if (profile?.requires_impairment_controller) {
    if (!args.networkInterface) {
      add(
        "impairment_interface_missing",
        "requires --network-interface naming the isolated controlled impairment interface",
      );
    } else if (platform !== "linux") {
      add(
        "impairment_controller_unavailable",
        `the real tc netem impairment controller is only implemented on Linux (platform ${platform})`,
      );
    }
  }

  const inputInjector = String(env.AETHER_PERF_INPUT_INJECTOR ?? "").trim();
  if (profile?.requires_input_injector) {
    if (!inputInjector) {
      add(
        "input_injector_missing",
        `requires AETHER_PERF_INPUT_INJECTOR pointing at a hardware input injector implementing ${INPUT_INJECTOR_CONTRACT}`,
      );
    } else if (!existsFn(inputInjector)) {
      add(
        "input_injector_unavailable",
        `input injector executable not found: ${path.basename(inputInjector)}`,
      );
    }
  }

  const viewerMissing = Boolean(viewerInfo && viewerInfo.exists === false);
  if (viewerMissing) {
    add("viewer_binary_missing", "aether-viewer binary not found (--viewer / AETHER_PERF_VIEWER)");
  }

  return {
    ready: blockers.length === 0,
    blockers,
    target,
    relayUrl: profile?.requires_relay_probe ? relayUrl : relayUrl || null,
    tokenEnvName,
    inputInjector: inputInjector || null,
    hostIsolation,
    viewerMissing,
  };
}

export function blockedResourcesFor(profile, blockers = []) {
  const resources = [];
  const has = (code) => blockers.some((blocker) => blocker.code === code);
  if (has("target_endpoint_missing") || has("hardware_runner_flag_missing")) {
    resources.push({
      resource: "dual_endpoint_real_hardware_runner",
      responsible_party: "infrastructure / release engineering",
      unblock_condition:
        "register a self-hosted runner labeled aether-perf-hardware with two isolated physical endpoints and pass --target",
    });
  }
  if (has("relay_url_missing") || has("relay_token_missing")) {
    resources.push({
      resource: "isolated_token_authenticated_relay",
      responsible_party: "release engineering / infrastructure",
      unblock_condition: "provide AETHER_PROBE_URL and AETHER_PROBE_TOKEN for an isolated relay",
    });
  }
  if (
    has("impairment_interface_missing") ||
    has("impairment_controller_unavailable") ||
    profile?.requires_impairment_controller
  ) {
    resources.push({
      resource: "controlled_network_impairment_interface",
      responsible_party: "lab infrastructure",
      unblock_condition: "provide a dedicated Linux netem interface and fixed seed",
    });
  }
  if (has("input_injector_missing") || has("input_injector_unavailable")) {
    resources.push({
      resource: "hardware_input_injector_and_frame_id_photon_capture",
      responsible_party: "device lab / QA",
      unblock_condition: `attach a hardware input injector implementing ${INPUT_INJECTOR_CONTRACT}`,
    });
  }
  if (has("viewer_binary_missing")) {
    resources.push({
      resource: "aether_viewer_binary",
      responsible_party: "release engineering",
      unblock_condition: "build or install an aether-viewer binary matching the measured commit",
    });
  }
  if (has("host_isolation_not_declared")) {
    resources.push({
      resource: "isolated_runner_declaration",
      responsible_party: "release engineering",
      unblock_condition: "run on an isolated runner and pass --host-isolation isolated",
    });
  }
  return resources;
}

function metricFromSummary(value, unit, summary) {
  return metric(value, unit, summary.sample_count, summary);
}

function applyProbeMetrics(baseResult, report, { profile, resourceSampling, hostSampling }) {
  const frameProbe = report?.frame_probe ?? null;
  if (Number.isFinite(report?.rtt_ms)) {
    const summary = summarizeSamples([report.rtt_ms]);
    baseResult.metrics.latency_ms = metricFromSummary(report.rtt_ms, "ms", summary);
  }
  if (Number.isFinite(report?.decoded_fps)) {
    const summary = summarizeSamples([report.decoded_fps]);
    baseResult.metrics.fps = metricFromSummary(report.decoded_fps, "fps", summary);
  }
  if (Number.isFinite(frameProbe?.frame_age_ms_p50) && Number(frameProbe?.owd_samples ?? 0) > 0) {
    const values = [frameProbe.frame_age_ms_p50, frameProbe.frame_age_ms_p95].filter(Number.isFinite);
    const summary = summarizeSamples(values);
    baseResult.metrics.frame_age_ms = metric(frameProbe.frame_age_ms_p50, "ms", frameProbe.owd_samples, {
      mean: summary.mean,
      min: summary.min,
      max: summary.max,
      p50: frameProbe.frame_age_ms_p50,
      p95: frameProbe.frame_age_ms_p95 ?? null,
      p99: frameProbe.frame_age_ms_p95 ?? null,
    });
  }
  if (Number.isFinite(frameProbe?.frame_age_over_budget_ratio)) {
    baseResult.metrics.frame_age_over_budget_ratio = {
      value: frameProbe.frame_age_over_budget_ratio,
      budget_ms: 50,
      sample_count: Number(frameProbe.owd_samples ?? 0),
    };
  }
  if (Number.isFinite(frameProbe?.gap_ms_p50) && Number(frameProbe?.gap_samples ?? 0) > 0) {
    const expectedGapMs = 1000 / Math.max(1, profile?.video?.target_fps ?? 60);
    baseResult.metrics.dropped_frame_ratio = {
      value: Math.max(0, Math.min(1, 1 - expectedGapMs / Math.max(frameProbe.gap_ms_p50, 0.001))),
      sample_count: Number(frameProbe.gap_samples ?? 0),
    };
  }
  if (Number.isFinite(report?.reconnect?.reconnect_ms)) {
    const reconnectMs = report.reconnect.reconnect_ms;
    baseResult.metrics.reconnect_recovery_ms = {
      value: reconnectMs,
      sample_count: 1,
      p50: reconnectMs,
      p95: reconnectMs,
      p99: reconnectMs,
    };
  }
  const cpuSamples = [
    ...(resourceSampling?.processes?.host?.samples ?? []).map((sample) => sample.cpu_percent),
    ...(resourceSampling?.processes?.viewer?.samples ?? []).map((sample) => sample.cpu_percent),
    ...(hostSampling?.samples ?? []).map((sample) => sample.cpu_percent),
  ];
  const rssSamples = [
    ...(resourceSampling?.processes?.host?.samples ?? []).map((sample) => sample.rss_mb),
    ...(resourceSampling?.processes?.viewer?.samples ?? []).map((sample) => sample.rss_mb),
    ...(hostSampling?.samples ?? []).map((sample) => sample.rss_mb),
  ];
  const gpuSamples = (resourceSampling?.gpu?.samples ?? []).map((sample) => sample.gpu_percent);
  const cpuSummary = summarizeSamples(cpuSamples);
  if (cpuSummary.sample_count > 0) {
    baseResult.metrics.cpu_percent = metricFromSummary(cpuSummary.mean, "percent", cpuSummary);
  }
  const rssSummary = summarizeSamples(rssSamples);
  if (rssSummary.sample_count > 0) {
    baseResult.metrics.rss_mb = metricFromSummary(rssSummary.mean, "MiB", rssSummary);
  }
  const gpuSummary = summarizeSamples(gpuSamples);
  if (gpuSummary.sample_count > 0) {
    baseResult.metrics.gpu_percent = metricFromSummary(gpuSummary.mean, "percent", gpuSummary);
  }
}

export async function runHardwareProfile({
  profileName,
  profile,
  args,
  baseResult,
  artifactsDir,
  repoRoot = REPO_ROOT,
  env = process.env,
  deps = {},
}) {
  const existsFn = deps.existsFn ?? existsSync;
  const platform = deps.platform ?? process.platform;
  const runCaptureFn = deps.runCaptureFn ?? runCapture;
  const spawnProbeFn = deps.spawnProbeFn ?? runViewerProbeAsync;
  const startSamplerFn = deps.startSamplerFn ?? startResourceSampler;
  const startHostSamplerFn = deps.startHostSamplerFn ?? startAdbProcessSampler;
  const runSsimFn = deps.runSsimFn ?? runSsimComparison;
  const runCommandFn = deps.runCommandFn ?? spawnSync;
  const runInjectorFn = deps.runInjectorFn ?? runInputInjector;
  const runAdbFn = deps.runAdbFn ?? null;
  const nowIso = deps.now ?? (() => new Date().toISOString());
  const mkdtempFn = deps.mkdtempFn ?? mkdtempSync;
  const rmFn = deps.rmFn ?? rmSync;
  const sleepFn = deps.sleepFn ?? ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));

  const wallStart = performance.now();
  const startedUtc = baseResult.timestamp.utc;
  const viewerPath = resolveBinary(args.viewer, DEFAULT_VIEWER, "AETHER_PERF_VIEWER");
  const viewerInfo = binaryInfo(viewerPath, { runCaptureFn });
  baseResult.evidence.binary = viewerInfo.path;
  baseResult.evidence.binary_version = viewerInfo.version;
  baseResult.evidence.binary_git_sha = viewerInfo.git_sha;

  const prereq = evaluateHardwarePrerequisites({
    profile,
    args,
    env,
    platform,
    existsFn,
    viewerInfo,
  });
  baseResult.environment.host_isolation = prereq.hostIsolation;

  const finalize = (exitCode) => {
    baseResult.timestamp.utc = startedUtc;
    baseResult.timestamp.monotonic_start_ns = Math.round(wallStart * 1_000_000);
    baseResult.timestamp.monotonic_end_ns = Math.round(performance.now() * 1_000_000);
    const gate = evaluateReleaseGate(baseResult);
    baseResult.checks.release_gate_eligible = gate.eligible;
    baseResult.checks.release_gate_reasons = gate.reasons;
    return { result: baseResult, exitCode, artifactsDir };
  };

  if (!prereq.ready) {
    const reasons = prereq.blockers.map((blocker) => blocker.detail);
    baseResult.status = prereq.viewerMissing ? missingBinaryStatus(profile) : "blocked";
    baseResult.status_reason = reasons.join("; ");
    baseResult.checks.release_gate_reasons = reasons;
    baseResult.measurements = {
      blocked_resources: blockedResourcesFor(profile, prereq.blockers),
      hardware_profile: profile.runner_mode,
      prerequisite_blockers: prereq.blockers,
    };
    baseResult.artifacts.result_json = args.output ?? path.join(artifactsDir, "result.json");
    baseResult.artifacts.log_file = null;
    baseResult.artifacts.raw_probe_json = null;
    return finalize(2);
  }

  mkdirSync(artifactsDir, { recursive: true });
  const probeLogPath = path.join(artifactsDir, "probe.log");
  const rawProbePath = path.join(artifactsDir, "probe.json");
  const warmupProbePath = path.join(artifactsDir, "warmup-probe.json");
  const tracePath = path.join(artifactsDir, "trace.json");
  const injectorOutputPath = path.join(artifactsDir, "input-injector.json");

  const durationSec = Math.max(2, Math.round(args.duration ?? profile.defaults.duration_sec));
  const warmupSec = Math.max(0, Math.round(profile.defaults.warmup_sec ?? 0));
  const directAddrs = String(args.directAddr ?? "")
    .split(",")
    .map((value) => value.trim())
    .filter(Boolean);
  const keyFile = args.keyFile ?? null;

  const secrets = [];
  let configRoot = null;
  let childEnv = sanitizedEnv();
  let relayConfigPath = null;
  if (prereq.relayUrl) {
    const token = String(env[prereq.tokenEnvName] ?? "").trim();
    secrets.push(token);
    configRoot = mkdtempFn(path.join(os.tmpdir(), "aether-perf-cfg-"));
    relayConfigPath = writeIsolatedRelayConfig({
      root: configRoot,
      platform,
      relayUrl: prereq.relayUrl,
      relayToken: token,
    });
    childEnv = sanitizedEnv(configEnvFor(configRoot, platform));
  }

  let impairment = null;
  const trace = {
    schema: TRACE_SCHEMA,
    profile: profileName,
    runner_mode: profile.runner_mode,
    target: prereq.target,
    relay_url_present: Boolean(prereq.relayUrl),
    relay_config: relayConfigPath ? "isolated-temp-config" : "operator-config",
    viewer_identity: keyFile ? "explicit-key-file" : "auto-or-ephemeral",
    direct_addrs: directAddrs,
    phases: [],
    impairment: null,
    notes: [],
  };

  try {
    if (profile.requires_impairment_controller) {
      const plan = buildNetemCommands({ iface: args.networkInterface, profile });
      const apply = runCommandFn("tc", plan.apply_args, {
        encoding: "utf8",
        windowsHide: true,
        timeout: 10_000,
      });
      const applyOk = apply.status === 0;
      const verify = applyOk
        ? runCommandFn("tc", plan.verify_args, {
            encoding: "utf8",
            windowsHide: true,
            timeout: 10_000,
          })
        : null;
      const verified = Boolean(verify && verify.status === 0 && /netem/i.test(verify.stdout ?? ""));
      impairment = {
        applied: applyOk && verified,
        plan,
        apply_exit_code: apply.status ?? null,
        apply_error: apply.error ? String(apply.error.message ?? apply.error) : null,
        verify_exit_code: verify?.status ?? null,
        verify_output: redactSecrets(String(verify?.stdout ?? ""), secrets).slice(0, 2000),
      };
      trace.impairment = impairment;
      if (!impairment.applied) {
        const revert = runCommandFn("tc", plan.revert_args, {
          encoding: "utf8",
          windowsHide: true,
          timeout: 10_000,
        });
        impairment.revert_exit_code = revert.status ?? null;
        const reason = `netem impairment could not be applied and verified on ${args.networkInterface}`;
        baseResult.status = "blocked";
        baseResult.status_reason = reason;
        baseResult.checks.release_gate_reasons = [reason];
        baseResult.measurements = {
          blocked_resources: blockedResourcesFor(profile, [
            { code: "impairment_controller_unavailable", detail: reason },
          ]),
          hardware_profile: profile.runner_mode,
          hardware_execution: { impairment },
        };
        baseResult.artifacts.result_json = args.output ?? path.join(artifactsDir, "result.json");
        writeFileSync(tracePath, `${JSON.stringify(trace, null, 2)}\n`, "utf8");
        baseResult.artifacts.trace_json = sanitizeArtifactPath(tracePath, repoRoot);
        return finalize(2);
      }
    }

    const runPhase = async (phase, phaseDurationSec) => {
      const argv = buildProbeArgs({
        profile,
        args,
        target: prereq.target,
        directAddrs,
        keyFile,
        durationSec: phaseDurationSec,
      });
      const startedAt = nowIso();
      const task = spawnProbeFn(viewerInfo.path, argv, {
        timeoutMs: Math.max(30_000, (phaseDurationSec + 60) * 1000),
        env: childEnv,
      });
      await sleepFn(50);
      const sampler = startSamplerFn({
        hostPid: null,
        viewerPid: task.pid ?? null,
        intervalMs: args.resourceIntervalMs,
      });
      const hostSampler =
        phase === "measure" && args.adb && args.secondEndpointSerial && runAdbFn
          ? startHostSamplerFn({
              adbPath: args.adb,
              serial: args.secondEndpointSerial,
              intervalMs: Math.max(1000, args.resourceIntervalMs),
              runAdbFn,
            })
          : null;
      const outcome = await task.promise;
      const resourceSampling = await sampler.stop();
      const hostSampling = hostSampler ? await hostSampler.stop() : null;
      const endedAt = nowIso();
      trace.phases.push({
        phase,
        duration_sec: phaseDurationSec,
        command: [path.basename(viewerInfo.path ?? "aether-viewer"), ...argv],
        exit_code: outcome.status ?? null,
        timed_out: Boolean(outcome.timed_out),
        error: outcome.error ?? null,
        started_at: startedAt,
        ended_at: endedAt,
        elapsed_ms: Math.round(outcome.elapsed_ms ?? 0),
      });
      return { argv, outcome, resourceSampling, hostSampling };
    };

    let warmup = null;
    if (warmupSec > 0) {
      warmup = await runPhase("warmup", Math.max(2, warmupSec));
      writeFileSync(
        warmupProbePath,
        redactSecrets(warmup.outcome.stdout ?? "", secrets),
        "utf8",
      );
      const warmupReport = safeParseJson(warmup.outcome.stdout);
      if (!warmupReport || warmup.outcome.status !== 0 || warmup.outcome.timed_out) {
        const reason = warmup.outcome.timed_out
          ? "warmup probe timed out"
          : `warmup probe did not pass (exit ${String(warmup.outcome.status)})`;
        writeFileSync(
          probeLogPath,
          redactSecrets(
            `# phase: warmup\n# exit_code: ${String(warmup.outcome.status)}\n${warmup.outcome.stdout ?? ""}${warmup.outcome.stderr ?? ""}`,
            secrets,
          ),
          "utf8",
        );
        writeFileSync(tracePath, `${JSON.stringify(trace, null, 2)}\n`, "utf8");
        baseResult.status = "blocked";
        baseResult.status_reason = reason;
        baseResult.checks.probe_exit_code = warmup.outcome.status ?? null;
        baseResult.checks.probe_pass = false;
        baseResult.checks.release_gate_reasons = [reason];
        baseResult.measurements = {
          blocked_resources: [],
          hardware_profile: profile.runner_mode,
          hardware_execution: { warmup_failed: true },
        };
        baseResult.artifacts = {
          result_json: args.output ?? path.join(artifactsDir, "result.json"),
          log_file: sanitizeArtifactPath(probeLogPath, repoRoot),
          raw_probe_json: sanitizeArtifactPath(warmupProbePath, repoRoot),
          trace_json: sanitizeArtifactPath(tracePath, repoRoot),
        };
        return finalize(1);
      }
    }

    const measured = await runPhase("measure", durationSec);
    const probe = measured.outcome;
    const report = safeParseJson(probe.stdout);
    writeFileSync(rawProbePath, redactSecrets(probe.stdout ?? "", secrets), "utf8");
    writeFileSync(
      probeLogPath,
      redactSecrets(
        `# phase: measure\n# command: ${[path.basename(viewerInfo.path ?? "aether-viewer"), ...measured.argv].join(" ")}\n# exit_code: ${String(probe.status)}\n# timed_out: ${String(Boolean(probe.timed_out))}\n${probe.stdout ?? ""}${probe.stderr ?? ""}`,
        secrets,
      ),
      "utf8",
    );

    const decodedFrames = Number(report?.decoded_frames ?? 0);
    const receivedFrames = Number(report?.dgram_frames ?? 0) + Number(report?.uni_frames ?? 0);
    applyProbeMetrics(baseResult, report, {
      profile,
      resourceSampling: measured.resourceSampling,
      hostSampling: measured.hostSampling,
    });

    const ssim = runSsimFn({
      referenceDir: args.ssimReferenceDir ?? null,
      capturedDir: args.ssimCapturedDir ?? null,
      threshold: args.ssimThreshold,
    });
    if (ssim.status === "passed") {
      baseResult.metrics.quality_invariant = {
        ssim: ssim.summary.mean,
        threshold: args.ssimThreshold,
        passed: true,
        sample_count: ssim.sample_count,
      };
    } else if (ssim.sample_count > 0) {
      baseResult.metrics.quality_invariant = {
        ssim: ssim.summary.mean,
        threshold: args.ssimThreshold,
        passed: false,
        sample_count: ssim.sample_count,
      };
    }

    let injector = null;
    if (prereq.inputInjector) {
      injector = runInjectorFn({
        injectorPath: prereq.inputInjector,
        samples: profile.defaults.minimum_measured_samples,
        seed: args.seed ?? 1,
        durationSec,
        outputPath: injectorOutputPath,
        runCommandFn,
      });
      if (injector.ok) {
        const summary = summarizeSamples(injector.latencies);
        baseResult.metrics.input_latency_ms = metricFromSummary(summary.mean, "ms", summary);
      }
    }

    const notes = [];
    if (ssim.status === "blocked") notes.push(`ssim blocked: ${ssim.reason}`);
    if (report?.input_probe?.protocol_synthetic) {
      notes.push("pointer probe is protocol-level only; hardware input latency was not measured");
    }
    if (injector && !injector.ok) notes.push(`input injector rejected: ${injector.reason}`);
    if (report?.frame_probe?.owd_samples > 0) {
      notes.push(
        "frame_age_ms is host encode timestamp to viewer decode timestamp via ping offset; it is not pure queueing OWD or capture-to-photon latency",
      );
    }
    if (!measured.hostSampling || measured.hostSampling.status !== "ok") {
      notes.push("second-endpoint process sampling was not collected");
    }
    if (warmupSec > 0) notes.push("warmup ran as a separate probe phase and is excluded from metrics");
    trace.notes = notes;

    writeFileSync(tracePath, `${JSON.stringify(trace, null, 2)}\n`, "utf8");

    baseResult.sample_count = decodedFrames;
    baseResult.codec = {
      encoder: "remote-host",
      decoder: "aether-viewer hardware decoder",
      negotiated_codec: report?.negotiated_codec ?? null,
      chroma: report?.negotiated_chroma ?? null,
      bit_depth: report?.negotiated_bit_depth ?? null,
      target: profile.video.codec,
    };
    baseResult.evidence.hardware_runner = true;
    baseResult.evidence.loopback_only = false;
    baseResult.evidence.synthetic = false;
    baseResult.evidence.mock = false;
    baseResult.evidence.measured_clock = {
      source: "viewer-ping-probe",
      monotonic_unit: "ns",
      calibration: report?.clock_calibration?.calibrated ? "min-rtt-midpoint-offset" : "uncalibrated",
      offset_us: report?.clock_calibration?.offset_us ?? null,
      best_rtt_ms: report?.clock_calibration?.best_rtt_ms ?? null,
    };
    baseResult.checks.probe_pass = report ? Boolean(report.pass) : null;
    baseResult.checks.probe_exit_code = probe.status ?? null;
    baseResult.checks.probe_failures = Array.isArray(report?.failures) ? report.failures : [];
    baseResult.measurements = {
      blocked_resources: [],
      hardware_profile: profile.runner_mode,
      resources: measured.resourceSampling,
      second_endpoint_resources: measured.hostSampling,
      clock_calibration: report?.clock_calibration ?? null,
      frame_probe: report?.frame_probe ?? null,
      input_probe: injector?.ok
        ? {
            ...(report?.input_probe ?? {}),
            hardware_injection_verified: true,
            contract: INPUT_INJECTOR_CONTRACT,
            sample_count: injector.latencies.length,
          }
        : (report?.input_probe ?? null),
      ssim,
      hardware_execution: {
        target: prereq.target,
        relay_url_present: Boolean(prereq.relayUrl),
        relay_config: relayConfigPath ? "isolated-temp-config" : "operator-config",
        viewer_identity: keyFile ? "explicit-key-file" : "auto-or-ephemeral",
        direct_addrs: directAddrs,
        warmup_sec: warmupSec,
        duration_sec: durationSec,
        phases: trace.phases,
        impairment,
        decoded_frames: decodedFrames,
        received_frames: receivedFrames,
        probe_timed_out: Boolean(probe.timed_out),
      },
    };
    if (notes.length > 0) baseResult.notes = notes;
    baseResult.artifacts = {
      result_json: args.output ?? path.join(artifactsDir, "result.json"),
      log_file: sanitizeArtifactPath(probeLogPath, repoRoot),
      raw_probe_json: sanitizeArtifactPath(rawProbePath, repoRoot),
      trace_json: sanitizeArtifactPath(tracePath, repoRoot),
      warmup_probe_json: warmup ? sanitizeArtifactPath(warmupProbePath, repoRoot) : null,
    };

    const probeOk =
      report?.pass === true &&
      decodedFrames > 0 &&
      probe.status === 0 &&
      !probe.timed_out;
    if (probeOk) {
      baseResult.status = "measured";
      baseResult.status_reason = null;
      return finalize(0);
    }
    const reason = probe.timed_out
      ? "measurement probe timed out"
      : report
        ? `real remote probe failed: ${(report.failures ?? []).join("; ") || "unknown failure"}`
        : `viewer probe did not return JSON (exit ${String(probe.status)})`;
    baseResult.status = "blocked";
    baseResult.status_reason = reason;
    baseResult.checks.release_gate_reasons = [reason];
    return finalize(1);
  } finally {
    if (impairment?.applied) {
      const revert = runCommandFn("tc", impairment.plan.revert_args, {
        encoding: "utf8",
        windowsHide: true,
        timeout: 10_000,
      });
      trace.impairment = {
        ...impairment,
        reverted: revert.status === 0,
        revert_exit_code: revert.status ?? null,
      };
      try {
        writeFileSync(tracePath, `${JSON.stringify(trace, null, 2)}\n`, "utf8");
      } catch {
        // The trace is best-effort after the measurement phase completed.
      }
    }
    if (configRoot) {
      rmFn(configRoot, { recursive: true, force: true });
    }
  }
}

function safeParseJson(text) {
  try {
    return JSON.parse(String(text ?? ""));
  } catch {
    return null;
  }
}
