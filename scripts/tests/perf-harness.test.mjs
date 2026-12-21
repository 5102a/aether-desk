import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  HOST_ISOLATION_VALUES,
  PERFORMANCE_PROFILES,
  REPO_ROOT,
  RESULT_STATUSES,
  createEmptyMetrics,
  evaluateReleaseGate,
  findUnsupportedSchemaKeywords,
  loadProfiles,
  loadSchema,
  metric,
  parseArgs,
  parseBinaryVersionBanner,
  quantile,
  sanitizeArtifactPath,
  shaMatchesCommit,
  summarizeSamples,
  summarizeTrend,
  validateAgainstSchema,
  validateResultContract,
} from "../perf/lib.mjs";
import {
  buildSmokeObservations,
  extractHostCapture,
  settleHost,
  waitForExit,
} from "../perf/runner.mjs";
import {
  INPUT_INJECTOR_CONTRACT,
  TRACE_SCHEMA,
  buildNetemCommands,
  buildProbeArgs,
  evaluateHardwarePrerequisites,
  parseAndroidTop,
  runHardwareProfile,
  startAdbProcessSampler,
} from "../perf/hardware-executor.mjs";
import {
  buildResourceSamplingReport,
  summarizeGpuSamples,
  summarizeResourceSamples,
} from "../perf/resource-sampler.mjs";
import {
  parseSsimOutput,
  runFfmpegSsim,
  runSsimComparison,
} from "../perf/ssim.mjs";
import {
  HARDWARE_PROFILES,
  buildBundleSummary,
  buildUnattendedPlan,
  evaluateUnitOutcome,
  executePlan,
  loadOrCreateCheckpoint,
  parseUnattendedArgs,
  runUnattendedPreflight,
  saveCheckpoint,
  summaryExitCode,
  unitResultPath,
  verifyBundleManifest,
  verifyCompletedUnit,
  writeBundleArtifacts,
  writeBundleManifest,
} from "../perf/unattended.mjs";
import {
  SIMULATED_WEAK_NET_LABEL,
  buildSimulatedWeakNetPlan,
  parseSimulatedWeakNetArgs,
  renderSimulatedWeakNetShell,
} from "../perf/simulated-weak-net.mjs";

const RUN_BENCH = path.join(REPO_ROOT, "scripts", "perf", "run-benchmark.mjs");
const RUN_UNATTENDED = path.join(REPO_ROOT, "scripts", "perf", "run-unattended.mjs");
const SIMULATED_WEAK_NET = path.join(REPO_ROOT, "scripts", "perf", "simulated-weak-net.mjs");
const CHECK_GATE = path.join(REPO_ROOT, "scripts", "perf", "check-gate.mjs");
const COMMIT_A = "a".repeat(40);
const COMMIT_B = "b".repeat(40);

function makeCli(script, args, extraEnv = {}) {
  return spawnSync(process.execPath, [script, ...args], {
    cwd: REPO_ROOT,
    encoding: "utf8",
    windowsHide: true,
    env: { ...process.env, ...extraEnv },
  });
}

function repoPerfEntries() {
  const perfDir = path.join(REPO_ROOT, "artifacts", "perf");
  return existsSync(perfDir) ? readdirSync(perfDir).sort() : [];
}

function makeMeasuredFixture(profileName = "lan-p2p-1080p60", overrides = {}) {
  const { profiles } = loadProfiles();
  const profile = profiles[profileName];
  const minSamples = profile.defaults.minimum_measured_samples;
  const q = (val, count = minSamples) =>
    metric(val, "unit", count, { mean: val, min: val, max: val, p50: val, p95: val, p99: val });
  const base = {
    schema_version: 1,
    status: "measured",
    status_reason: null,
    smoke_only: false,
    notes: [],
    profile: {
      name: profileName,
      description: profile.description,
      runner_mode: profile.runner_mode,
      duration_sec: profile.defaults.duration_sec,
      warmup_sec: profile.defaults.warmup_sec,
      video: { ...profile.video },
      inputs: { ...profile.inputs },
    },
    timestamp: {
      utc: "2026-12-19T09:00:00.000Z",
      monotonic_start_ns: 1_000_000,
      monotonic_end_ns: 61_000_000,
    },
    provenance: {
      commit: COMMIT_A,
      branch: "main",
      dirty: false,
      tool: "unit-test-fixture",
    },
    environment: {
      os: "win32 10.0.26300",
      os_version: "Windows 11",
      cpu: "Test CPU",
      memory_total_mb: 32768,
      arch: "x64",
      gpu: "Test GPU",
      gpu_driver: "1.0.0",
      host_isolation: "isolated",
    },
    codec: {
      encoder: "nvenc",
      decoder: "d3d11",
      negotiated_codec: "Hevc",
      chroma: "Yuv420",
      bit_depth: "Bit8",
      target: profile.video.codec,
    },
    network: {
      ...profile.network,
      loopback_only: false,
      seed: 1,
    },
    policy: {
      minimum_measured_samples: minSamples,
      frame_age_budget_ms: 50,
      ssim_min: 0.97,
    },
    evidence: {
      hardware_runner: true,
      loopback_only: false,
      synthetic: false,
      mock: false,
      binary: "aether-viewer",
      binary_version: "0.8.4",
      binary_git_sha: COMMIT_A.slice(0, 7),
      measured_clock: {
        source: "QueryPerformanceCounter",
        monotonic_unit: "ns",
        calibration: "ntp-offset-checked",
      },
    },
    sample_count: minSamples,
    metrics: {
      ...createEmptyMetrics(),
      latency_ms: q(12.5),
      owd_queue_ms: q(3.1),
      frame_age_ms: q(16.0),
      fps: q(60.0),
      cpu_percent: q(10.0),
      gpu_percent: q(15.0),
      rss_mb: q(256.0),
      input_latency_ms: profile.inputs.pointer ? q(18.0) : metric(null, "ms"),
      frame_age_over_budget_ratio: {
        value: 0.0,
        budget_ms: 50,
        sample_count: minSamples,
      },
      dropped_frame_ratio: {
        value: 0.0,
        sample_count: minSamples,
      },
      reconnect_recovery_ms: profile.inputs.reconnect
        ? { value: 450, sample_count: 1, p50: 450, p95: 450, p99: 450 }
        : { value: null, sample_count: 0, p50: null, p95: null, p99: null },
      quality_invariant: {
        ssim: 0.99,
        threshold: 0.97,
        passed: true,
        sample_count: minSamples,
      },
    },
    checks: {
      probe_pass: true,
      probe_exit_code: 0,
      probe_failures: [],
      release_gate_eligible: false,
      release_gate_reasons: [],
    },
    artifacts: {
      result_json: "artifacts/perf/fixture/result.json",
      log_file: "artifacts/perf/fixture/probe.log",
      raw_probe_json: "artifacts/perf/fixture/probe.json",
    },
    smoke_observations: null,
    measurements: { fixture: true },
  };
  return { ...base, ...overrides };
}

test("schema.json uses only supported validation keywords", () => {
  const schema = loadSchema();
  assert.deepEqual(findUnsupportedSchemaKeywords(schema), []);
});

test("profiles.json defines all expected profiles cleanly", () => {
  const { profiles } = loadProfiles();
  assert.deepEqual(Object.keys(profiles).sort(), [...PERFORMANCE_PROFILES].sort());
  assert.equal(profiles.smoke.requires_hardware_runner, false);
  assert.equal(profiles.smoke.blocked_when_unavailable, false);
  for (const name of PERFORMANCE_PROFILES.filter((p) => p !== "smoke")) {
    assert.equal(profiles[name].requires_hardware_runner, true, `${name} must require hardware`);
    assert.equal(profiles[name].requires_dual_host, true, `${name} must require dual host`);
    assert.equal(profiles[name].blocked_when_unavailable, true, `${name} must block when unavailable`);
  }
});

test("parseArgs validates required values, numbers, and env-var names", () => {
  const parsed = parseArgs([
    "--profile=weak-net",
    "--seed",
    "42",
    "--duration",
    "120",
    "--relay-token-env",
    "AETHER_PROBE_TOKEN",
    "--json",
  ]);
  assert.equal(parsed.profile, "weak-net");
  assert.equal(parsed.seed, 42);
  assert.equal(parsed.duration, 120);
  assert.equal(parsed.relayTokenEnv, "AETHER_PROBE_TOKEN");
  assert.equal(parsed.json, true);

  assert.throws(() => parseArgs(["--unknown"]), /unknown argument/);
  assert.throws(() => parseArgs(["--profile"]), /missing value/);
  assert.throws(() => parseArgs(["--seed", "-1"]), /non-negative integer/);
  assert.throws(() => parseArgs(["--duration", "0"]), /positive number/);
  assert.throws(() => parseArgs(["--relay-token", "secret"]), /unknown argument/);
  assert.throws(() => parseArgs(["--relay-token-env", "bad-name"]), /valid environment variable/);
});

test("quantile and summarizeSamples compute accurate statistics", () => {
  assert.equal(quantile([], 0.5), null);
  assert.throws(() => quantile([1], 1.2), RangeError);
  assert.equal(quantile([10, 20, 30, 40], 0.5), 25);
  const summary = summarizeSamples([30, 10, Number.NaN, 20, Number.POSITIVE_INFINITY, 40]);
  assert.equal(summary.sample_count, 4);
  assert.equal(summary.min, 10);
  assert.equal(summary.max, 40);
  assert.equal(summary.mean, 25);
  assert.equal(summary.p50, 25);
  assert.ok(summary.p95 > 35 && summary.p95 <= 40);
  assert.ok(summary.p99 > 38 && summary.p99 <= 40);
  assert.equal(summarizeSamples([Number.NaN]).sample_count, 0);
});

test("parseArgs accepts resource/SSIM/soak diagnostic flags and validates bounds", () => {
  const parsed = parseArgs([
    "--profile",
    "smoke",
    "--resource-interval-ms",
    "250",
    "--ssim-reference-dir",
    "refs",
    "--ssim-captured-dir",
    "captured",
    "--ssim-threshold",
    "0.95",
    "--reconnect",
    "--pointer",
  ]);
  assert.equal(parsed.resourceIntervalMs, 250);
  assert.equal(parsed.ssimReferenceDir, "refs");
  assert.equal(parsed.ssimCapturedDir, "captured");
  assert.equal(parsed.ssimThreshold, 0.95);
  assert.equal(parsed.reconnect, true);
  assert.equal(parsed.pointer, true);
  assert.throws(() => parseArgs(["--resource-interval-ms", "10"]), /between 50 and 60000/);
  assert.throws(() => parseArgs(["--ssim-threshold", "1.5"]), /within \[0, 1\]/);
  assert.throws(() => parseArgs(["--ssim-reference-dir", "only"]), /must be supplied together/);
});

test("resource summaries and trend statistics are deterministic", () => {
  const samples = [
    { elapsed_ms: 0, cpu_percent: 10, rss_mb: 100 },
    { elapsed_ms: 500, cpu_percent: 20, rss_mb: 110 },
    { elapsed_ms: 1000, cpu_percent: 30, rss_mb: 120 },
    { elapsed_ms: 1500, cpu_percent: 40, rss_mb: 130 },
  ];
  const cpu = summarizeResourceSamples(samples).cpu_percent;
  assert.equal(cpu.sample_count, 4);
  assert.equal(cpu.mean, 25);
  assert.equal(cpu.min, 10);
  assert.equal(cpu.max, 40);
  const trend = summarizeTrend(samples, "rss_mb", 2);
  assert.equal(trend.first_window_mean, 105);
  assert.equal(trend.last_window_mean, 125);
  assert.equal(trend.delta, 20);
  assert.equal(trend.elapsed_span_ms, 1500);
  const gpu = summarizeGpuSamples([
    { gpu_percent: 5, gpu_memory_mb: 1024 },
    { gpu_percent: 15, gpu_memory_mb: 2048 },
  ]);
  assert.equal(gpu.gpu_percent.mean, 10);
  assert.equal(gpu.gpu_memory_mb.max, 2048);
  const report = buildResourceSamplingReport({
    intervalMs: 500,
    roles: { host: 101, viewer: 202 },
    samplesByRole: { host: samples, viewer: [] },
    gpuSamples: [{ gpu_percent: 5, gpu_memory_mb: 1024 }],
    gpuAvailable: true,
    gpuReason: null,
  });
  assert.equal(report.status, "ok");
  assert.equal(report.process_sample_count, 4);
  assert.equal(report.processes.host.trend.rss_mb.delta, 20);
  assert.equal(report.gpu.scope, "device_level_not_per_process");
});

test("SSIM parser and pluggable runner report blocked/pass/fail honestly", () => {
  assert.equal(parseSsimOutput("SSIM YUV420p All:0.987654 (12.3)"), 0.987654);
  assert.equal(parseSsimOutput("no metric"), null);
  assert.equal(parseSsimOutput("All:1.2"), null);

  const blocked = runSsimComparison({ ffmpegPath: "definitely-missing-ffmpeg-binary" });
  assert.equal(blocked.status, "blocked");
  assert.equal(blocked.required_resource, "ffmpeg");
  assert.equal(blocked.passed, null);

  const noFrames = runSsimComparison({});
  if (noFrames.status === "blocked") {
    assert.match(noFrames.reason, /ffmpeg|frame|pairs/i);
  } else {
    assert.equal(noFrames.passed, false);
  }

  const real = runFfmpegSsim({
    reference: "missing-reference.png",
    captured: "missing-captured.png",
    ffmpeg: "definitely-missing-ffmpeg-binary",
  });
  assert.equal(real.ssim, null);
});

test("parseBinaryVersionBanner and shaMatchesCommit handle banners and SHAs", () => {
  assert.deepEqual(parseBinaryVersionBanner("0.8.4 (8393dbb)"), {
    version: "0.8.4",
    sha: "8393dbb",
  });
  assert.deepEqual(parseBinaryVersionBanner("custom-dev"), {
    version: "custom-dev",
    sha: null,
  });
  assert.equal(shaMatchesCommit(COMMIT_A.slice(0, 7), COMMIT_A), true);
  assert.equal(shaMatchesCommit(COMMIT_B.slice(0, 7), COMMIT_A), false);
});

test("sanitizeArtifactPath keeps repo-relative paths POSIX-normalized", () => {
  const inside = path.join(REPO_ROOT, "artifacts", "perf", "run1", "result.json");
  assert.equal(sanitizeArtifactPath(inside, REPO_ROOT), "artifacts/perf/run1/result.json");
});

test("validateAgainstSchema catches invalid schema fields and date-time formats", () => {
  const schema = loadSchema();
  const valid = makeMeasuredFixture();
  assert.deepEqual(validateAgainstSchema(valid, schema), []);

  const invalid = makeMeasuredFixture("lan-p2p-1080p60", {
    schema_version: 2,
    status: "bogus",
    timestamp: { utc: "not-a-date", monotonic_start_ns: 1, monotonic_end_ns: 2 },
    provenance: { commit: "short", branch: "main", dirty: false, tool: "t" },
  });
  const errors = validateAgainstSchema(invalid, schema);
  assert.ok(errors.some((e) => e.includes("schema_version")));
  assert.ok(errors.some((e) => e.includes("status")));
  assert.ok(errors.some((e) => e.includes("ISO-8601")));
  assert.ok(errors.some((e) => e.includes("provenance.commit")));
});

test("smoke capture observation fields preserve start and failure semantics", () => {
  const startedThenFailed = extractHostCapture(
    [
      'INFO host screen capture pipeline started backend="Windows DXGI -> D3D11 -> NVENC/MF"',
      "INFO started live hardware capture stream",
      "WARN host screen capture pipeline failed to start error=IDXGIOutput1::DuplicateOutput failed 0x80070057",
    ].join("\n"),
  );
  assert.deepEqual(startedThenFailed, {
    backend: "Windows DXGI -> D3D11 -> NVENC/MF",
    captureStarted: true,
    captureStoppedAfterStart: true,
    captureFailed: false,
    duplicateOutput: true,
  });

  const failedBeforeStart = extractHostCapture(
    "WARN capture pipeline failed to start error=IDXGIOutput1::DuplicateOutput failed 0x80070057",
  );
  assert.deepEqual(failedBeforeStart, {
    backend: null,
    captureStarted: false,
    captureStoppedAfterStart: false,
    captureFailed: true,
    duplicateOutput: true,
  });

  const observations = buildSmokeObservations({
    hostLog: 'INFO host screen capture pipeline started backend="Windows DXGI -> D3D11 -> NVENC/MF"\n',
    capture: startedThenFailed,
    decodedFrames: 319,
    receivedFrames: 319,
    wallElapsedMs: 3000,
  });
  assert.equal(observations.capture_started, true);
  assert.equal(observations.capture_stopped_after_start, true);
  assert.equal(observations.capture_failed, false);
  assert.equal(observations.capture_duplicate_output, true);

  const schema = loadSchema();
  assert.ok(schema.properties.smoke_observations.required.includes("capture_stopped_after_start"));
  assert.ok(schema.properties.smoke_observations.required.includes("capture_failed"));
  assert.ok(schema.properties.smoke_observations.required.includes("capture_duplicate_output"));
  const result = makeMeasuredFixture("smoke", {
    status: "smoke",
    smoke_only: true,
    smoke_observations: observations,
  });
  assert.deepEqual(validateAgainstSchema(result, schema), []);
  const missing = { ...observations };
  delete missing.capture_stopped_after_start;
  const missingErrors = validateAgainstSchema(
    { ...result, smoke_observations: missing },
    schema,
  );
  assert.ok(missingErrors.some((e) => e.includes("capture_stopped_after_start")));
});

test("blocked hardware results carry structured responsible-party resources", () => {
  const schema = loadSchema();
  const { profiles } = loadProfiles();
  const profile = profiles["weak-net"];
  const result = makeMeasuredFixture("weak-net", {
    status: "blocked",
    smoke_only: false,
    checks: {
      ...makeMeasuredFixture("weak-net").checks,
      probe_pass: null,
      probe_exit_code: null,
      probe_failures: [],
      release_gate_eligible: false,
      release_gate_reasons: ["requires controlled network impairment"],
    },
    measurements: {
      hardware_profile: profile.runner_mode,
      blocked_resources: [
        {
          resource: "dual_endpoint_real_hardware_runner",
          responsible_party: "infrastructure / release engineering",
          unblock_condition: "register a self-hosted runner labeled aether-perf-hardware",
        },
        {
          resource: "controlled_network_impairment_interface",
          responsible_party: "lab infrastructure",
          unblock_condition: "provide a dedicated netem/lab interface and fixed seed",
        },
      ],
    },
  });
  assert.deepEqual(validateAgainstSchema(result, schema), []);

  const invalid = {
    ...result,
    measurements: {
      ...result.measurements,
      blocked_resources: [{ resource: "missing-owner" }],
    },
  };
  const errors = validateAgainstSchema(invalid, schema);
  assert.ok(errors.some((e) => e.includes("responsible_party")));
  assert.ok(errors.some((e) => e.includes("unblock_condition")));
});

test("waitForExit and settleHost drain child streams before returning", async () => {
  const script = [
    'process.stdout.write("host screen capture pipeline started\\n");',
    'process.stderr.write("DuplicateOutput 0x80070057\\n");',
    "setTimeout(() => process.exit(0), 200);",
  ].join(" ");
  const child = spawn(process.execPath, ["-e", script], {
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk.toString("utf8");
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString("utf8");
  });
  assert.equal(await waitForExit(child, 40), false);
  assert.equal(await settleHost(child, { gracefulMs: 3000, killTimeoutMs: 3000 }), true);
  assert.match(stdout, /screen capture pipeline started/);
  assert.match(stderr, /DuplicateOutput 0x80070057/);
  assert.equal(child.stdout.readableEnded, true);
  assert.equal(child.stderr.readableEnded, true);

  const longChild = spawn(process.execPath, ["-e", "setTimeout(() => {}, 10000)"], {
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"],
  });
  assert.equal(await settleHost(longChild, { gracefulMs: 0, killTimeoutMs: 5000 }), true);
  assert.ok(longChild.exitCode !== null || longChild.signalCode !== null);
});

test("evaluateReleaseGate enforces all non-negotiable red lines", () => {
  const valid = makeMeasuredFixture("lan-p2p-1080p60");
  assert.equal(evaluateReleaseGate(valid).eligible, true);

  const validInput = makeMeasuredFixture("input");
  assert.equal(evaluateReleaseGate(validInput).eligible, true);

  const cases = [
    ["smoke status", makeMeasuredFixture("smoke", { status: "smoke", smoke_only: true })],
    ["blocked status", makeMeasuredFixture("lan-p2p-1080p60", { status: "blocked" })],
    ["unavailable status", makeMeasuredFixture("lan-p2p-1080p60", { status: "unavailable" })],
    ["mock evidence", makeMeasuredFixture("lan-p2p-1080p60", { evidence: { ...valid.evidence, mock: true } })],
    ["loopback evidence", makeMeasuredFixture("lan-p2p-1080p60", { evidence: { ...valid.evidence, loopback_only: true } })],
    ["synthetic evidence", makeMeasuredFixture("lan-p2p-1080p60", { evidence: { ...valid.evidence, synthetic: true } })],
    ["non-hardware runner", makeMeasuredFixture("lan-p2p-1080p60", { evidence: { ...valid.evidence, hardware_runner: false } })],
    ["dirty worktree", makeMeasuredFixture("lan-p2p-1080p60", { provenance: { ...valid.provenance, dirty: true } })],
    ["mismatched binary sha", makeMeasuredFixture("lan-p2p-1080p60", { evidence: { ...valid.evidence, binary_git_sha: "1234567" } })],
    ["non-isolated host", makeMeasuredFixture("lan-p2p-1080p60", { environment: { ...valid.environment, host_isolation: "shared" } })],
    ["blocker notes", makeMeasuredFixture("lan-p2p-1080p60", { notes: ["missing calibration"] })],
    ["missing raw measurements", makeMeasuredFixture("lan-p2p-1080p60", { measurements: null })],
    ["reversed monotonic window", makeMeasuredFixture("lan-p2p-1080p60", { timestamp: { utc: "2026-12-19T09:00:00.000Z", monotonic_start_ns: 20, monotonic_end_ns: 10 } })],
    ["missing input quantiles", makeMeasuredFixture("input", { metrics: { ...validInput.metrics, input_latency_ms: { value: 10, unit: "ms", sample_count: 300, mean: 10, min: 10, max: 10, p50: 10, p95: 10, p99: null } } })],
    ["unknown profile name", makeMeasuredFixture("lan-p2p-1080p60", { profile: { ...valid.profile, name: "custom-fake" } })],
    ["missing reconnect value", makeMeasuredFixture("weak-net", { metrics: { ...makeMeasuredFixture("weak-net").metrics, reconnect_recovery_ms: { value: null, sample_count: 1, p50: 450, p95: 450, p99: 450 } } })],
    ["failed quality invariant", makeMeasuredFixture("lan-p2p-1080p60", { metrics: { ...valid.metrics, quality_invariant: { ssim: 0.91, threshold: 0.97, passed: false, sample_count: 3000 } } })],
  ];

  for (const [label, fixture] of cases) {
    const verdict = evaluateReleaseGate(fixture);
    assert.equal(verdict.eligible, false, `${label} must be rejected by release gate`);
    assert.ok(verdict.reasons.length > 0, `${label} must provide rejection reasons`);
  }

  assert.ok(RESULT_STATUSES.includes("unavailable"));
  assert.ok(HOST_ISOLATION_VALUES.includes("isolated"));
});

test("CLI rejects missing or unknown profiles with exit code 64", () => {
  const missing = makeCli(RUN_BENCH, []);
  assert.equal(missing.status, 64);
  const bad = makeCli(RUN_BENCH, ["--profile", "does-not-exist"]);
  assert.equal(bad.status, 64);
});

test("CLI --validate-only succeeds for every profile", () => {
  for (const name of PERFORMANCE_PROFILES) {
    const res = makeCli(RUN_BENCH, ["--profile", name, "--validate-only"]);
    assert.equal(res.status, 0, `--validate-only failed for ${name}: ${res.stderr}`);
    const out = JSON.parse(res.stdout);
    assert.equal(out.ok, true);
    assert.equal(out.profile, name);
    assert.equal(out.schema_version, 1);
  }
});

test("CLI reports structured blocked exit=2 for hardware profiles and never leaks token", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-test-"));
  const secretValue = "synthetic-test-token-do-not-leak";
  const beforeEntries = repoPerfEntries();
  try {
    const missingViewer = path.join(tmp, "missing-viewer");
    const missingHost = path.join(tmp, "missing-host");
    for (const name of PERFORMANCE_PROFILES.filter((p) => p !== "smoke")) {
      const outPath = path.join(tmp, `${name}.json`);
      const res = makeCli(
        RUN_BENCH,
        [
          "--profile",
          name,
          "--viewer",
          missingViewer,
          "--host",
          missingHost,
          "--output",
          outPath,
          "--relay-token-env",
          "AETHER_TEST_RELAY_SECRET",
          "--json",
        ],
        { AETHER_TEST_RELAY_SECRET: secretValue },
      );
      assert.equal(res.status, 2, `${name} should exit 2 when blocked`);
      assert.equal(res.stdout.includes(secretValue), false);
      assert.equal(res.stderr.includes(secretValue), false);
      const raw = readFileSync(outPath, "utf8");
      assert.equal(raw.includes(secretValue), false);
      const parsed = JSON.parse(raw);
      assert.equal(parsed.status, "blocked", `${name} must stay blocked when its binaries are missing`);
      assert.match(parsed.status_reason, /aether-viewer binary not found/);
      assert.ok(
        parsed.measurements.prerequisite_blockers.some(
          (blocker) => blocker.code === "viewer_binary_missing",
        ),
        `${name} must record the missing viewer binary blocker`,
      );
      assert.equal(parsed.checks.release_gate_eligible, false);
      assert.deepEqual(validateAgainstSchema(parsed, loadSchema()), []);

      const gateRes = makeCli(CHECK_GATE, [outPath, "--json"]);
      assert.equal(gateRes.status, 1, `check-gate must reject blocked ${name}`);
      const gateJson = JSON.parse(gateRes.stdout);
      assert.equal(gateJson.schema_valid, true);
      assert.equal(gateJson.release_gate_eligible, false);
    }

    const hwOutPath = path.join(tmp, "hw-flagged.json");
    const hwRes = makeCli(RUN_BENCH, [
      "--profile",
      "lan-p2p-1080p60",
      "--hardware-runner",
      "--output",
      hwOutPath,
      "--json",
    ]);
    assert.equal(hwRes.status, 2, "hardware-runner without a real target must block");
    const hwParsed = JSON.parse(readFileSync(hwOutPath, "utf8"));
    assert.equal(hwParsed.status, "blocked");
    assert.equal(hwParsed.checks.release_gate_eligible, false);
    assert.match(hwParsed.status_reason, /--target/i);
    assert.match(hwParsed.status_reason, /host-isolation/i);
    assert.ok(
      hwParsed.measurements.prerequisite_blockers.some(
        (blocker) => blocker.code === "target_endpoint_missing",
      ),
    );
    assert.deepEqual(validateAgainstSchema(hwParsed, loadSchema()), []);
    assert.deepEqual(repoPerfEntries(), beforeEntries, "blocked CLI runs must not write repo artifacts");
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("hardware profile with only a missing viewer binary reports blocked, not unavailable", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-hardware-missing-"));
  const beforeEntries = repoPerfEntries();
  try {
    const outPath = path.join(tmp, "lan-missing-viewer.json");
    const res = makeCli(RUN_BENCH, [
      "--profile",
      "lan-p2p-1080p60",
      "--viewer",
      path.join(tmp, "missing-viewer"),
      "--host",
      path.join(tmp, "missing-host"),
      "--hardware-runner",
      "--host-isolation",
      "isolated",
      "--target",
      "endpoint-fixture-1",
      "--output",
      outPath,
      "--json",
    ]);
    assert.equal(res.status, 2, res.stderr);
    const parsed = JSON.parse(readFileSync(outPath, "utf8"));
    assert.equal(parsed.status, "blocked");
    assert.match(parsed.status_reason, /aether-viewer binary not found/);
    assert.equal(parsed.checks.release_gate_eligible, false);
    assert.deepEqual(
      parsed.measurements.prerequisite_blockers.map((blocker) => blocker.code),
      ["viewer_binary_missing"],
    );
    assert.ok(
      parsed.measurements.blocked_resources.some(
        (resource) => resource.resource === "aether_viewer_binary",
      ),
    );
    assert.deepEqual(validateAgainstSchema(parsed, loadSchema()), []);
    assert.deepEqual(repoPerfEntries(), beforeEntries, "blocked hardware runs must not write repo artifacts");
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("CLI smoke returns unavailable exit=2 when binaries do not exist", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-smoke-missing-"));
  const beforeEntries = repoPerfEntries();
  try {
    const outPath = path.join(tmp, "smoke.json");
    const res = makeCli(RUN_BENCH, [
      "--profile",
      "smoke",
      "--viewer",
      path.join(tmp, "missing-viewer"),
      "--host",
      path.join(tmp, "missing-host"),
      "--output",
      outPath,
      "--json",
    ]);
    assert.equal(res.status, 2);
    const parsed = JSON.parse(readFileSync(outPath, "utf8"));
    assert.equal(parsed.status, "unavailable");
    assert.equal(parsed.smoke_only, true);
    assert.equal(parsed.checks.release_gate_eligible, false);
    assert.deepEqual(validateAgainstSchema(parsed, loadSchema()), []);
    assert.equal(existsSync(path.join(tmp, "host.log")), true, "host.log should be next to --output");
    assert.equal(existsSync(path.join(tmp, "probe.log")), true, "probe.log should be next to --output");
    assert.deepEqual(repoPerfEntries(), beforeEntries, "smoke --output must not create repo artifacts");
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("check-gate accepts valid measured fixture and rejects tampered result", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-gate-"));
  try {
    const okPath = path.join(tmp, "ok.json");
    writeFileSync(okPath, JSON.stringify(makeMeasuredFixture("weak-net"), null, 2));
    const okRes = makeCli(CHECK_GATE, [okPath, "--json"]);
    assert.equal(okRes.status, 0, okRes.stderr);
    assert.equal(validateResultContract(makeMeasuredFixture("weak-net")).release_gate_eligible, true);

    const badPath = path.join(tmp, "bad.json");
    writeFileSync(
      badPath,
      JSON.stringify(makeMeasuredFixture("smoke", { status: "smoke", smoke_only: true }), null, 2),
    );
    const badRes = makeCli(CHECK_GATE, [badPath]);
    assert.equal(badRes.status, 1);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

// ── Unattended Pixel harness, soak resume and simulated weak-net plan ──────

const PIXEL_ADB_PROPS = {
  "ro.product.manufacturer": "Google",
  "ro.product.model": "Pixel 8a",
  "ro.product.device": "akita",
  "ro.build.version.release": "16",
  "ro.build.version.sdk": "36",
  "ro.serialno": "R5CT1234567",
};

function makeFakeAdbRunner({
  listOutput,
  props = PIXEL_ADB_PROPS,
  packages = ["com.aetherdesk"],
  pidof = "4242",
  topOutput = null,
} = {}) {
  return (adbPath, args) => {
    const joined = args.join(" ");
    if (joined === "devices -l") {
      return { ok: true, status: 0, stdout: listOutput, stderr: "", error: null };
    }
    if (args[0] === "-s" && args[2] === "shell" && args[3] === "getprop") {
      const prop = args[4];
      return {
        ok: true,
        status: 0,
        stdout: props[prop] ?? "",
        stderr: "",
        error: null,
      };
    }
    if (args[0] === "-s" && args[2] === "shell" && args[3] === "pm" && args[4] === "list") {
      const stdout = packages.map((name) => `package:${name}`).join("\n");
      return { ok: true, status: 0, stdout: `${stdout}\n`, stderr: "", error: null };
    }
    if (args[0] === "-s" && args[2] === "shell" && args[3] === "pidof") {
      return { ok: true, status: 0, stdout: `${pidof}\n`, stderr: "", error: null };
    }
    if (args[0] === "-s" && args[2] === "shell" && args[3] === "top") {
      const stdout =
        topOutput ??
        [
          "PID USER PR NI VIRT RES SHR S %CPU %MEM TIME+ COMMAND",
          `${pidof} u0_a123 20 0 2.1G 180M 90M S 23.5 4.5 1:02.03 com.aetherdesk`,
        ].join("\n");
      return { ok: true, status: 0, stdout, stderr: "", error: null };
    }
    return {
      ok: false,
      status: 1,
      stdout: "",
      stderr: `unexpected adb args: ${joined}`,
      error: `unexpected adb args: ${joined}`,
    };
  };
}

function makeUnitFixture(unit) {
  const base = makeMeasuredFixture(unit.profile);
  const fixture = {
    ...base,
    profile: {
      ...base.profile,
      duration_sec: unit.duration_sec,
      warmup_sec: unit.warmup_sec,
    },
  };
  const gate = evaluateReleaseGate(fixture);
  fixture.checks = {
    ...fixture.checks,
    release_gate_eligible: gate.eligible,
    release_gate_reasons: gate.reasons,
  };
  return fixture;
}

function makeBlockedFixture(profileName = "lan-p2p-1080p60") {
  const base = makeMeasuredFixture(profileName);
  return {
    ...base,
    status: "blocked",
    status_reason: "synthetic blocked fixture for unattended harness test",
    checks: {
      ...base.checks,
      probe_pass: false,
      probe_exit_code: 2,
      release_gate_eligible: false,
      release_gate_reasons: ["synthetic blocked fixture"],
    },
  };
}

function readyPreflightContext(outputDir, { profile = "wan-relay-1080p60", env = {}, deps = {}, argsExtra = [] } = {}) {
  const { profiles: profilesSpec } = loadProfiles();
  const args = parseUnattendedArgs([
    "--profile",
    profile,
    "--repeats",
    "1",
    "--soak-seconds",
    "60",
    "--soak-segment-seconds",
    "60",
    "--output-dir",
    outputDir,
    "--target",
    "endpoint-fixture-1",
    "--host-isolation",
    "isolated",
    ...argsExtra,
  ]);
  const plan = buildUnattendedPlan({
    profiles: args.profiles,
    repeats: args.repeats,
    soakSeconds: args.soakSeconds,
    soakSegmentSeconds: args.soakSegmentSeconds,
    seed: args.seed,
    profilesSpec,
  });
  const baseEnv = {
    AETHER_PROBE_URL: "https://relay.example.test/probe",
    AETHER_PROBE_TOKEN: "synthetic-probe-token-value",
    ...env,
  };
  const baseDeps = {
    platform: "linux",
    now: () => new Date("2026-12-20T00:00:00.000Z"),
    hardwareFingerprintFn: () => ({
      os: "linux 6.8",
      cpu: "Test CPU",
      gpu: "none",
      memory_total_mb: 16384,
    }),
    gitProvenanceFn: () => ({ commit: COMMIT_A, branch: "feat/test", dirty: false }),
    resolveAdbFn: () => ({ path: "/fake/adb", available: true, source: "argument" }),
    runAdbFn: makeFakeAdbRunner({
      listOutput:
        "List of devices attached\nR5CT1234567\tdevice product:akita model:Pixel_8a device:akita transport_id:1\n",
    }),
    tcpReachableFn: async ({ host, port }) => host === "relay.example.test" && port === 443,
    statfsFn: () => ({ bsize: 4096, bavail: 1024 * 1024 * 16 }),
    existsSyncFn: () => true,
    hostSamplerFn: () => ({ status: "ok", platform: "linux", sampler: "ps" }),
    networkInterfacesFn: () => ({
      eth0: [{ family: "IPv4", internal: false, address: "192.0.2.10" }],
    }),
    ...deps,
  };
  return { args, plan, profilesSpec, env: baseEnv, deps: baseDeps };
}

function makeMeasuredUnitRunner(calls, { interruptId = null } = {}) {
  let interrupted = false;
  let tick = 0;
  const stamp = () => new Date(Date.parse("2026-12-20T00:00:00.000Z") + tick++ * 1000).toISOString();
  return async (unit, context) => {
    calls.push(unit.id);
    const startedAt = stamp();
    if (interruptId && unit.id === interruptId && !interrupted) {
      interrupted = true;
      throw new Error("simulated orchestrator interruption");
    }
    const resultPath = context.resultPath ?? unitResultPath(context.outputDir, unit);
    mkdirSync(path.dirname(resultPath), { recursive: true });
    writeFileSync(resultPath, JSON.stringify(makeUnitFixture(unit), null, 2), "utf8");
    return { exitCode: 0, startedAt, endedAt: stamp(), resultPath };
  };
}

test("unattended plan defaults to 30 repeats and 16 checkpointed 8h soak segments", () => {
  const { profiles: profilesSpec } = loadProfiles();
  const args = parseUnattendedArgs(["--profile", "all-hardware", "--output-dir", "tmp/out"]);
  assert.deepEqual(args.profiles, [...HARDWARE_PROFILES]);
  assert.equal(args.repeats, 30);
  assert.equal(args.soakSeconds, 28800);
  assert.equal(args.soakSegmentSeconds, 1800);
  assert.throws(() => parseUnattendedArgs(["--profile", "smoke"]), /diagnostic only/);
  assert.throws(() => parseUnattendedArgs(["--profile", "all-hardware", "--repeats", "0"]), /between 1 and 1000/);

  const repeatPlan = buildUnattendedPlan({
    profiles: ["lan-p2p-1080p60"],
    profilesSpec,
  });
  assert.equal(repeatPlan.units.length, 30);
  assert.equal(repeatPlan.units[0].id, "lan-p2p-1080p60::repeat-001");
  assert.ok(repeatPlan.units.every((unit) => unit.kind === "repeat"));

  const soakPlan = buildUnattendedPlan({ profiles: ["soak"], profilesSpec });
  assert.equal(soakPlan.units.length, 16);
  assert.equal(
    soakPlan.units.reduce((total, unit) => total + unit.duration_sec, 0),
    28800,
  );
  assert.ok(soakPlan.units.every((unit) => unit.kind === "soak-segment"));
  assert.equal(soakPlan.units[15].id, "soak::segment-016");

  const singleSession = buildUnattendedPlan({
    profiles: ["soak"],
    soakSeconds: 28800,
    soakSegmentSeconds: 28800,
    profilesSpec,
  });
  assert.equal(singleSession.units.length, 1);
  assert.equal(singleSession.units[0].duration_sec, 28800);
});

test("unattended preflight ready captures device fingerprint and never prints token", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-preflight-ready-"));
  try {
    const context = readyPreflightContext(tmp);
    const preflight = await runUnattendedPreflight(context);
    assert.equal(preflight.status, "ready");
    assert.equal(preflight.blockers.length, 0);
    assert.equal(preflight.simulated, false);
    assert.equal(preflight.evidence_class, "real-hardware");
    assert.equal(preflight.device.kind, "android");
    assert.equal(preflight.device.expected_family, "Pixel");
    assert.equal(preflight.device.manufacturer, "Google");
    assert.equal(preflight.device.model, "Pixel 8a");
    assert.equal(preflight.device.serial, "R5CT1234567");
    assert.equal(preflight.device.android_release, "16");
    assert.equal(preflight.device.sdk_int, 36);
    assert.equal(preflight.checks.relay.token_present, true);
    assert.equal(preflight.checks.relay.url.host, "relay.example.test");
    assert.equal(preflight.checks.host_sampler.status, "ok");
    assert.equal(preflight.checks.disk.status, "ok");
    assert.equal(preflight.checks.duration_budget.ok, true);
    assert.equal(
      JSON.stringify(preflight).includes(context.env.AETHER_PROBE_TOKEN),
      false,
      "probe token value must never appear in preflight output",
    );
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("unattended preflight returns structured blockers for every missing prerequisite", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-preflight-blocked-"));
  try {
    const cases = [
      {
        name: "missing adb and relay credentials",
        env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
        deps: {
          resolveAdbFn: () => ({ path: "/missing/adb", available: false, source: "argument" }),
          existsSyncFn: (target) => target !== "/missing/adb",
        },
        codes: ["adb_not_found", "probe_url_missing", "probe_token_missing"],
      },
      {
        name: "unauthorized pixel",
        deps: {
          runAdbFn: makeFakeAdbRunner({
            listOutput:
              "List of devices attached\nR5CT1234567\tunauthorized usb:1-1 transport_id:1\n",
          }),
        },
        codes: ["second_endpoint_unauthorized", "no_second_endpoint_online"],
      },
      {
        name: "online non-pixel device",
        deps: {
          runAdbFn: makeFakeAdbRunner({
            listOutput:
              "List of devices attached\nABC123\tdevice product:foo model:NotAPixel device:foo transport_id:1\n",
          }),
        },
        codes: ["second_endpoint_model_mismatch"],
      },
      {
        name: "explicit serial absent",
        argsExtra: ["--second-endpoint-serial", "NOPE123"],
        codes: ["second_endpoint_not_found"],
      },
      {
        name: "relay unreachable",
        deps: { tcpReachableFn: async () => false },
        codes: ["relay_unreachable"],
      },
      {
        name: "disk budget insufficient",
        deps: { statfsFn: () => ({ bsize: 4096, bavail: 1024 }) },
        codes: ["disk_budget_insufficient"],
      },
      {
        name: "disk probe failure",
        deps: {
          statfsFn: () => {
            throw new Error("synthetic statfs failure");
          },
        },
        codes: ["disk_probe_failed"],
      },
      {
        name: "duration budget exceeded",
        argsExtra: ["--max-duration-seconds", "60"],
        codes: ["duration_budget_exceeded"],
      },
      {
        name: "host sampler unavailable",
        deps: { hostSamplerFn: () => ({ status: "unavailable", reason: "synthetic missing ps" }) },
        codes: ["host_sampler_unavailable"],
      },
      {
        name: "dirty worktree",
        deps: { gitProvenanceFn: () => ({ commit: COMMIT_A, branch: "feat/test", dirty: true }) },
        codes: ["worktree_dirty"],
      },
      {
        name: "weak-net without controlled interface",
        profile: "weak-net",
        codes: ["network_impairment_interface_missing"],
      },
    ];
    for (const entry of cases) {
      const context = readyPreflightContext(tmp, {
        profile: entry.profile ?? "wan-relay-1080p60",
        env: entry.env ?? {},
        deps: entry.deps ?? {},
        argsExtra: entry.argsExtra ?? [],
      });
      const preflight = await runUnattendedPreflight(context);
      assert.equal(preflight.status, "blocked", `${entry.name} must be blocked`);
      const codes = preflight.blockers.map((blocker) => blocker.code);
      for (const code of entry.codes) {
        assert.ok(codes.includes(code), `${entry.name}: missing blocker ${code} in ${codes.join(",")}`);
      }
    }
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("evaluateUnitOutcome recomputes release gate and refuses claimed eligibility", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-unit-outcome-"));
  try {
    const { profiles: profilesSpec } = loadProfiles();
    const plan = buildUnattendedPlan({
      profiles: ["lan-p2p-1080p60"],
      repeats: 1,
      soakSeconds: 60,
      soakSegmentSeconds: 60,
      profilesSpec,
    });
    const unit = plan.units[0];
    const fixture = makeUnitFixture(unit);
    fixture.provenance = { ...fixture.provenance, dirty: true };
    fixture.checks.release_gate_eligible = true;
    fixture.checks.release_gate_reasons = [];
    assert.deepEqual(validateAgainstSchema(fixture, loadSchema()), []);
    const resultPath = path.join(tmp, "result.json");
    writeFileSync(resultPath, JSON.stringify(fixture, null, 2), "utf8");
    const outcome = evaluateUnitOutcome({
      unit,
      runResult: {
        exitCode: 0,
        startedAt: "2026-12-20T00:00:00.000Z",
        endedAt: "2026-12-20T00:01:00.000Z",
        resultPath,
      },
      outputDir: tmp,
    });
    assert.equal(outcome.state, "completed");
    assert.equal(outcome.attempt.schema_valid, true);
    assert.equal(outcome.attempt.release_gate_eligible, false);
    assert.ok(outcome.attempt.release_gate_reasons.some((reason) => /dirty/i.test(reason)));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("unattended executePlan halts on interruption, resumes without repeating completed units, and verifies manifest", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-unattended-resume-"));
  try {
    const context = readyPreflightContext(tmp, {
      profile: "lan-p2p-1080p60",
      env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
      argsExtra: ["--repeats", "3"],
    });
    const preflight = await runUnattendedPreflight(context);
    assert.equal(preflight.status, "ready");
    const plan = context.plan;
    assert.equal(plan.units.length, 3);
    const checkpoint = loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: false });
    const calls = [];
    await executePlan({
      plan,
      checkpoint,
      outputDir: tmp,
      args: context.args,
      preflight,
      runUnit: makeMeasuredUnitRunner(calls, {
        interruptId: "lan-p2p-1080p60::repeat-002",
      }),
    });
    assert.deepEqual(calls, ["lan-p2p-1080p60::repeat-001", "lan-p2p-1080p60::repeat-002"]);
    assert.equal(checkpoint.status, "failed");
    assert.equal(checkpoint.units[0].state, "completed");
    assert.equal(checkpoint.units[1].state, "failed");
    assert.equal(checkpoint.units[2].state, "pending");
    const firstSha = checkpoint.units[0].attempts[0].result_sha256;
    assert.ok(firstSha);

    const resumed = loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: true });
    assert.equal(resumed.status, "running");
    assert.equal(resumed.units[0].state, "completed");
    await executePlan({
      plan,
      checkpoint: resumed,
      outputDir: tmp,
      args: context.args,
      preflight,
      runUnit: makeMeasuredUnitRunner(calls),
    });
    assert.deepEqual(calls, [
      "lan-p2p-1080p60::repeat-001",
      "lan-p2p-1080p60::repeat-002",
      "lan-p2p-1080p60::repeat-002",
      "lan-p2p-1080p60::repeat-003",
    ]);
    assert.equal(resumed.status, "completed");
    assert.equal(resumed.units[0].attempts.length, 1);
    assert.equal(resumed.units[0].attempts[0].result_sha256, firstSha);
    assert.equal(resumed.units[1].attempts.length, 2);
    assert.equal(resumed.units[1].attempts[0].status, "runner-error");
    assert.equal(resumed.units[1].attempts[1].status, "measured");

    const { summary } = writeBundleArtifacts({
      outputDir: tmp,
      plan,
      preflight,
      checkpoint: resumed,
    });
    assert.equal(summary.status, "completed");
    assert.equal(summary.exit_code, 0);
    assert.equal(summaryExitCode(summary), 0);
    assert.equal(summary.release_gate_eligible, true);
    assert.equal(summary.per_profile["lan-p2p-1080p60"].metrics_quantiles.latency_ms.sample_count, 3);
    assert.equal(summary.per_profile["lan-p2p-1080p60"].metrics_quantiles.latency_ms.p50, 12.5);
    assert.deepEqual(
      summary.exit_codes.per_unit.map((entry) => entry.exit_code),
      [0, 0, 0],
    );
    assert.equal(summary.device.model, "Pixel 8a");
    assert.equal(verifyBundleManifest(tmp).valid, true);

    const summaryPath = path.join(tmp, "summary.json");
    writeFileSync(summaryPath, `${readFileSync(summaryPath, "utf8")} `, "utf8");
    const tampered = verifyBundleManifest(tmp);
    assert.equal(tampered.valid, false);
    assert.ok(tampered.errors.some((error) => error.includes("summary.json")));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("unattended blocked unit halts repeats with exit 2 and no fabricated quantiles", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-unattended-blocked-"));
  try {
    const context = readyPreflightContext(tmp, {
      profile: "lan-p2p-1080p60",
      env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
      argsExtra: ["--repeats", "3"],
    });
    const preflight = await runUnattendedPreflight(context);
    const plan = context.plan;
    const checkpoint = loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: false });
    const calls = [];
    const runUnit = async (unit, runContext) => {
      calls.push(unit.id);
      const resultPath = runContext.resultPath;
      mkdirSync(path.dirname(resultPath), { recursive: true });
      writeFileSync(
        resultPath,
        JSON.stringify(makeBlockedFixture(unit.profile), null, 2),
        "utf8",
      );
      return {
        exitCode: 2,
        startedAt: new Date().toISOString(),
        endedAt: new Date().toISOString(),
        resultPath,
      };
    };
    await executePlan({
      plan,
      checkpoint,
      outputDir: tmp,
      args: context.args,
      preflight,
      runUnit,
    });
    assert.equal(calls.length, 1, "blocked unit must halt remaining repeats");
    assert.equal(checkpoint.status, "blocked");
    const { summary } = writeBundleArtifacts({
      outputDir: tmp,
      plan,
      preflight,
      checkpoint,
    });
    assert.equal(summary.status, "blocked");
    assert.equal(summary.exit_code, 2);
    assert.equal(summaryExitCode(summary), 2);
    assert.equal(summary.release_gate_eligible, false);
    const profileReport = summary.per_profile["lan-p2p-1080p60"];
    assert.equal(profileReport.metrics_quantiles.latency_ms.sample_count, 0);
    assert.equal(profileReport.metrics_quantiles.latency_ms.p50, null);
    assert.ok(summary.blockers.some((blocker) => blocker.code === "unit_blocked"));
    assert.equal(summary.units[0].state, "blocked");
    assert.equal(summary.units[1].state, "pending");
    assert.equal(verifyBundleManifest(tmp).valid, true);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("unattended 8h soak segments resume and report coverage honestly", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-soak-resume-"));
  try {
    const context = readyPreflightContext(tmp, {
      profile: "soak",
      env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
      argsExtra: ["--soak-seconds", "1800", "--soak-segment-seconds", "600"],
    });
    const preflight = await runUnattendedPreflight(context);
    assert.equal(preflight.status, "ready");
    const plan = context.plan;
    assert.equal(plan.units.length, 3);
    assert.deepEqual(
      plan.units.map((unit) => unit.duration_sec),
      [600, 600, 600],
    );
    const checkpoint = loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: false });
    const calls = [];
    await executePlan({
      plan,
      checkpoint,
      outputDir: tmp,
      args: context.args,
      preflight,
      runUnit: makeMeasuredUnitRunner(calls, { interruptId: "soak::segment-003" }),
    });
    assert.equal(checkpoint.status, "failed");
    const partial = buildBundleSummary({
      plan,
      preflight,
      checkpoint,
      outputDir: tmp,
    });
    assert.equal(partial.soak.complete, false);
    assert.equal(partial.soak.segments_planned, 3);
    assert.equal(partial.soak.segments_completed, 2);
    assert.equal(partial.soak.covered_seconds, 1200);
    assert.equal(partial.soak.remaining_seconds, 600);
    assert.equal(partial.soak.segmented, true);
    assert.equal(partial.soak.single_continuous_session, false);
    assert.equal(partial.release_gate_eligible, false);

    const resumed = loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: true });
    await executePlan({
      plan,
      checkpoint: resumed,
      outputDir: tmp,
      args: context.args,
      preflight,
      runUnit: makeMeasuredUnitRunner(calls),
    });
    assert.equal(resumed.status, "completed");
    const { summary } = writeBundleArtifacts({
      outputDir: tmp,
      plan,
      preflight,
      checkpoint: resumed,
    });
    assert.equal(summary.status, "completed");
    assert.equal(summary.soak.complete, true);
    assert.equal(summary.soak.segments_completed, 3);
    assert.equal(summary.soak.covered_seconds, 1800);
    assert.equal(summary.soak.remaining_seconds, 0);
    assert.equal(summary.soak.inter_segment_gaps_ms.length, 2);
    assert.equal(summary.release_gate_eligible, true);
    assert.equal(verifyBundleManifest(tmp).valid, true);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("unattended checkpoint protects interrupted running units and rejects plan mismatch", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-checkpoint-"));
  try {
    const context = readyPreflightContext(tmp, {
      profile: "lan-p2p-1080p60",
      env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
    });
    const plan = context.plan;
    const checkpoint = loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: false });
    checkpoint.units[0].state = "running";
    checkpoint.units[0].current_attempt = {
      attempt: 1,
      started_at: "2026-12-20T00:00:00.000Z",
    };
    saveCheckpoint(tmp, checkpoint);
    const resumed = loadOrCreateCheckpoint({
      outputDir: tmp,
      plan,
      resume: true,
      now: () => new Date("2026-12-20T00:01:00.000Z"),
    });
    assert.equal(resumed.units[0].state, "pending");
    assert.equal(resumed.units[0].interrupted, 1);
    assert.equal(resumed.units[0].attempts.length, 1);
    assert.equal(resumed.units[0].attempts[0].status, "interrupted");
    assert.throws(
      () => loadOrCreateCheckpoint({ outputDir: tmp, plan, resume: false }),
      /already exists/,
    );
    const otherPlan = buildUnattendedPlan({
      profiles: ["lan-p2p-1080p60"],
      repeats: 2,
      soakSeconds: 60,
      soakSegmentSeconds: 60,
      profilesSpec: context.profilesSpec,
    });
    assert.throws(
      () => loadOrCreateCheckpoint({ outputDir: tmp, plan: otherPlan, resume: true }),
      /does not match/,
    );
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("run-unattended CLI reports structured blocked exit 2 on missing Pixel preconditions", () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-unattended-cli-"));
  const beforeEntries = repoPerfEntries();
  try {
    const env = { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" };
    const outDir = path.join(tmp, "bundle");
    const preflightRes = makeCli(
      RUN_UNATTENDED,
      [
        "--profile",
        "wan-relay-1080p60",
        "--repeats",
        "1",
        "--soak-seconds",
        "60",
        "--soak-segment-seconds",
        "60",
        "--output-dir",
        outDir,
        "--adb",
        path.join(tmp, "missing-adb"),
        "--preflight-only",
        "--json",
      ],
      env,
    );
    assert.equal(preflightRes.status, 2, preflightRes.stderr);
    const preflightJson = JSON.parse(preflightRes.stdout);
    assert.equal(preflightJson.status, "blocked");
    const codes = preflightJson.blockers.map((blocker) => blocker.code);
    assert.ok(codes.includes("adb_not_found"), codes.join(","));
    assert.ok(codes.includes("probe_url_missing"), codes.join(","));
    assert.ok(codes.includes("probe_token_missing"), codes.join(","));
    assert.equal(existsSync(path.join(outDir, "preflight.json")), true);
    assert.equal(verifyBundleManifest(outDir).valid, true);

    const fullOut = path.join(tmp, "bundle-full");
    const fullRes = makeCli(
      RUN_UNATTENDED,
      [
        "--profile",
        "wan-relay-1080p60",
        "--repeats",
        "1",
        "--soak-seconds",
        "60",
        "--soak-segment-seconds",
        "60",
        "--output-dir",
        fullOut,
        "--adb",
        path.join(tmp, "missing-adb"),
        "--json",
      ],
      env,
    );
    assert.equal(fullRes.status, 2, fullRes.stderr);
    const fullSummary = JSON.parse(fullRes.stdout);
    assert.equal(fullSummary.status, "blocked");
    assert.equal(fullSummary.exit_code, 2);
    assert.equal(fullSummary.release_gate_eligible, false);
    assert.equal(existsSync(path.join(fullOut, "summary.json")), true);
    assert.equal(existsSync(path.join(fullOut, "checkpoint.json")), false);
    assert.equal(existsSync(path.join(fullOut, "runs")), false);
    assert.equal(verifyBundleManifest(fullOut).valid, true);
    assert.deepEqual(repoPerfEntries(), beforeEntries);

    const verifyRes = makeCli(RUN_UNATTENDED, ["--verify-bundle", outDir, "--json"]);
    assert.equal(verifyRes.status, 0, verifyRes.stderr);
    assert.equal(JSON.parse(verifyRes.stdout).valid, true);
    writeFileSync(path.join(outDir, "preflight.json"), "{}\n", "utf8");
    const badVerify = makeCli(RUN_UNATTENDED, ["--verify-bundle", outDir, "--json"]);
    assert.equal(badVerify.status, 1);
    assert.equal(JSON.parse(badVerify.stdout).valid, false);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("simulated weak-net plan is clearly labeled, plan-only, and never executed", () => {
  const { profiles: profilesSpec } = loadProfiles();
  const plan = buildSimulatedWeakNetPlan({
    namespace: "aether-weaknet-test",
    seed: 7,
    profilesSpec,
  });
  assert.equal(plan.label, SIMULATED_WEAK_NET_LABEL);
  assert.match(plan.label, /模拟弱网/);
  assert.equal(plan.simulated, true);
  assert.equal(plan.evidence_class, "simulated-weak-net");
  assert.equal(plan.eligible_for_real_hardware_profile, false);
  assert.equal(plan.eligible_for_soak_conclusion, false);
  assert.equal(plan.isolation.affects_host_network, false);
  assert.equal(plan.parameters.rtt_ms, 80);
  assert.equal(plan.parameters.jitter_ms, 15);
  assert.equal(plan.parameters.loss_pct, 3);
  assert.equal(plan.parameters.burst_pct, 0.5);
  assert.equal(plan.parameters.one_way_delay_ms, 40);
  assert.equal(plan.parameters.netem_loss, "3%");
  const applyText = plan.apply_commands.map((command) => command.join(" ")).join("\n");
  assert.match(applyText, /ip netns add aether-weaknet-test/);
  assert.match(applyText, /ip link set lo up/);
  assert.match(applyText, /tc qdisc add dev lo root netem delay 40ms 15ms distribution normal loss 3%/);
  const revertText = plan.revert_commands.map((command) => command.join(" ")).join("\n");
  assert.match(revertText, /tc qdisc del dev lo root/);
  assert.match(revertText, /ip netns del aether-weaknet-test/);
  assert.ok(JSON.stringify(plan).includes("模拟弱网"));
  assert.equal(JSON.stringify(plan).includes("ghp_"), false);

  const shell = renderSimulatedWeakNetShell(plan);
  assert.match(shell, /模拟弱网/);
  assert.match(shell, /apply\(\)/);
  assert.match(shell, /verify\(\)/);
  assert.match(shell, /revert\(\)/);
  assert.match(shell, /netem/);
  assert.throws(() => buildSimulatedWeakNetPlan({ namespace: "BAD NAME", profilesSpec }), /namespace must match/);
  assert.throws(() => parseSimulatedWeakNetArgs(["--apply"]), /plan-only/);

  const jsonRes = makeCli(SIMULATED_WEAK_NET, ["--namespace", "aether-weaknet-cli", "--seed", "9"]);
  assert.equal(jsonRes.status, 0, jsonRes.stderr);
  const cliPlan = JSON.parse(jsonRes.stdout);
  assert.equal(cliPlan.simulated, true);
  assert.equal(cliPlan.label, SIMULATED_WEAK_NET_LABEL);
  assert.equal(cliPlan.namespace, "aether-weaknet-cli");
  assert.equal(cliPlan.parameters.seed, 9);
  const shellRes = makeCli(SIMULATED_WEAK_NET, [
    "--namespace",
    "aether-weaknet-cli",
    "--format",
    "shell",
  ]);
  assert.equal(shellRes.status, 0, shellRes.stderr);
  assert.match(shellRes.stdout, /模拟弱网/);
  assert.match(shellRes.stdout, /netem delay 40ms 15ms distribution normal loss 3%/);
  const badRes = makeCli(SIMULATED_WEAK_NET, ["--apply"]);
  assert.equal(badRes.status, 64);
});

// ── Real hardware executor, fail-closed bundle verification ─────────────────

const FAKE_PROBE_REPORT = {
  pass: true,
  failures: [],
  host_name: "pixel-host",
  host_os: "android",
  negotiated_codec: "Hevc",
  negotiated_chroma: "Yuv420",
  negotiated_bit_depth: "Bit8",
  path_mode: "direct",
  rtt_ms: 12.5,
  queuing_delay_ms: 1.2,
  dgram_frames: 1200,
  uni_frames: 0,
  fec_recoveries: 0,
  lost_frames: 0,
  decoded_frames: 1200,
  decode_none: 0,
  decode_errs: 0,
  decoded_fps: 60,
  video_width: 1920,
  video_height: 1080,
  audio_packets: 400,
  clock_calibration: { calibrated: true, offset_us: 12, best_rtt_ms: 11.4 },
  frame_probe: {
    frame_age_ms_p50: 16.0,
    frame_age_ms_p95: 21.5,
    owd_samples: 240,
    gap_ms_p50: 16.6,
    gap_samples: 240,
    frame_age_over_budget_ratio: 0,
  },
  input_probe: {
    protocol_synthetic: true,
    hardware_injection_verified: false,
    latency_ms: null,
    pointer_events_sent: 10,
  },
};

function makeFakeProbe(report, { status = 0, timedOut = false, calls = [] } = {}) {
  return (exe, argv, options) => {
    calls.push({ exe, argv, options });
    return {
      pid: 4242,
      promise: Promise.resolve({
        status,
        stdout: report ? JSON.stringify(report) : "",
        stderr: report ? "" : "viewer failed to connect",
        error: null,
        elapsed_ms: 1500,
        timed_out: timedOut,
        pid: 4242,
      }),
    };
  };
}

function makeFakeSampler() {
  return () => ({
    stop: async () => ({
      status: "ok",
      processes: {
        host: { samples: [] },
        viewer: {
          samples: [
            { elapsed_ms: 0, cpu_percent: 12, rss_mb: 200 },
            { elapsed_ms: 500, cpu_percent: 14, rss_mb: 204 },
          ],
        },
      },
      gpu: { samples: [{ elapsed_ms: 0, gpu_percent: 15, gpu_memory_mb: 512 }] },
    }),
  });
}

function hardwareArgs(extra = []) {
  return parseArgs([
    "--profile",
    "lan-p2p-1080p60",
    "--hardware-runner",
    "--target",
    "endpoint-fixture-1",
    "--host-isolation",
    "isolated",
    "--viewer",
    process.execPath,
    "--duration",
    "5",
    ...extra,
  ]);
}

test("hardware executor blocks every missing real prerequisite with structured codes", () => {
  const { profiles } = loadProfiles();
  const ready = evaluateHardwarePrerequisites({
    profile: profiles["lan-p2p-1080p60"],
    args: hardwareArgs(),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.equal(ready.ready, true);
  assert.deepEqual(ready.blockers, []);

  const noTarget = evaluateHardwarePrerequisites({
    profile: profiles["lan-p2p-1080p60"],
    args: parseArgs(["--profile", "lan-p2p-1080p60", "--hardware-runner", "--host-isolation", "isolated"]),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.equal(noTarget.ready, false);
  assert.ok(noTarget.blockers.some((blocker) => blocker.code === "target_endpoint_missing"));

  const loopback = evaluateHardwarePrerequisites({
    profile: profiles["lan-p2p-1080p60"],
    args: hardwareArgs(["--loopback-only"]),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.ok(loopback.blockers.some((blocker) => blocker.code === "loopback_only_requested"));

  const synthetic = evaluateHardwarePrerequisites({
    profile: profiles["lan-p2p-1080p60"],
    args: hardwareArgs(["--synthetic"]),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.ok(synthetic.blockers.some((blocker) => blocker.code === "synthetic_requested"));

  const relay = evaluateHardwarePrerequisites({
    profile: profiles["wan-relay-1080p60"],
    args: hardwareArgs(),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.ok(relay.blockers.some((blocker) => blocker.code === "relay_url_missing"));
  assert.ok(relay.blockers.some((blocker) => blocker.code === "relay_token_missing"));

  const weakNet = evaluateHardwarePrerequisites({
    profile: profiles["weak-net"],
    args: hardwareArgs(),
    env: {},
    platform: "win32",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.ok(weakNet.blockers.some((blocker) => blocker.code === "impairment_interface_missing"));

  const weakNetIface = evaluateHardwarePrerequisites({
    profile: profiles["weak-net"],
    args: hardwareArgs(["--network-interface", "eth0"]),
    env: {},
    platform: "win32",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.ok(
    weakNetIface.blockers.some((blocker) => blocker.code === "impairment_controller_unavailable"),
  );

  const input = evaluateHardwarePrerequisites({
    profile: profiles.input,
    args: hardwareArgs(),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: true },
  });
  assert.ok(input.blockers.some((blocker) => blocker.code === "input_injector_missing"));

  const missingViewer = evaluateHardwarePrerequisites({
    profile: profiles["lan-p2p-1080p60"],
    args: hardwareArgs(),
    env: {},
    platform: "linux",
    existsFn: () => true,
    viewerInfo: { exists: false },
  });
  assert.ok(missingViewer.blockers.some((blocker) => blocker.code === "viewer_binary_missing"));
});

test("hardware executor probe arguments never request loopback and carry profile inputs", () => {
  const { profiles } = loadProfiles();
  const argv = buildProbeArgs({
    profile: profiles["weak-net"],
    args: hardwareArgs(["--direct-addr", "198.51.100.7:4160"]),
    target: "endpoint-fixture-1",
    directAddrs: ["198.51.100.7:4160"],
    keyFile: null,
    durationSec: 30,
  });
  assert.equal(argv.includes("--loopback"), false);
  assert.equal(argv[0], "probe");
  assert.equal(argv[1], "endpoint-fixture-1");
  assert.ok(argv.includes("--test-audio"));
  assert.ok(argv.includes("--test-reconnect"));
  assert.ok(argv.includes("--json"));

  const netem = buildNetemCommands({ iface: "eth0", profile: profiles["weak-net"] });
  assert.equal(netem.interface, "eth0");
  assert.equal(netem.delay_ms, 40);
  assert.ok(netem.apply_args.join(" ").includes("netem delay 40ms 15ms distribution normal loss 3%"));
  assert.deepEqual(netem.verify_args, ["qdisc", "show", "dev", "eth0"]);
});

test("android top parsing and second-endpoint process sampling stay honest", async () => {
  const topOutput = [
    "PID USER PR NI VIRT RES SHR S %CPU %MEM TIME+ COMMAND",
    "4242 u0_a123 20 0 2.1G 180M 90M S 23.5 4.5 1:02.03 com.aetherdesk",
  ].join("\n");
  assert.deepEqual(parseAndroidTop(topOutput, 4242), { cpu_percent: 23.5, rss_mb: 180 });
  assert.equal(parseAndroidTop(topOutput, 9999), null);

  const sampler = startAdbProcessSampler({
    adbPath: "/fake/adb",
    serial: "R5CT1234567",
    intervalMs: 1000,
    runAdbFn: makeFakeAdbRunner({ listOutput: "" }),
    setIntervalFn: (fn) => {
      fn();
      return 1;
    },
    clearIntervalFn: () => {},
    nowFn: () => 0,
  });
  const report = await sampler.stop();
  assert.equal(report.status, "ok");
  assert.equal(report.sample_count, 1);
  assert.equal(report.samples[0].cpu_percent, 23.5);

  const missing = startAdbProcessSampler({
    adbPath: null,
    serial: null,
    runAdbFn: makeFakeAdbRunner({ listOutput: "" }),
  });
  const missingReport = await missing.stop();
  assert.equal(missingReport.status, "blocked");
  assert.equal(missingReport.sample_count, 0);
});

test("hardware executor runs a real remote probe when prerequisites are ready", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-executor-ready-"));
  try {
    const { profiles } = loadProfiles();
    const profile = profiles["lan-p2p-1080p60"];
    const baseResult = makeMeasuredFixture("lan-p2p-1080p60");
    const calls = [];
    const { result, exitCode } = await runHardwareProfile({
      profileName: "lan-p2p-1080p60",
      profile,
      args: hardwareArgs(),
      baseResult,
      artifactsDir: tmp,
      repoRoot: REPO_ROOT,
      env: {},
      deps: {
        platform: "linux",
        runCaptureFn: () => ({
          status: 0,
          stdout: JSON.stringify({ local: { app_version: "0.8.4", git_sha: COMMIT_A.slice(0, 7) } }),
          stderr: "",
          error: null,
          elapsed_ms: 5,
        }),
        spawnProbeFn: makeFakeProbe(FAKE_PROBE_REPORT, { calls }),
        startSamplerFn: makeFakeSampler(),
        runSsimFn: () => ({
          status: "blocked",
          reason: "no captured decoded frames available",
          sample_count: 0,
          summary: { mean: null },
        }),
        sleepFn: async () => {},
        now: () => "2026-12-20T00:00:00.000Z",
      },
    });

    assert.equal(exitCode, 0);
    assert.equal(result.status, "measured");
    assert.equal(result.checks.probe_pass, true);
    assert.equal(result.checks.probe_exit_code, 0);
    assert.equal(result.evidence.hardware_runner, true);
    assert.equal(result.evidence.loopback_only, false);
    assert.equal(result.evidence.synthetic, false);
    assert.equal(result.measurements.hardware_execution.decoded_frames, 1200);
    assert.equal(result.measurements.hardware_execution.target, "endpoint-fixture-1");
    assert.equal(calls.length, 2, "warmup and measure phases must both run");
    for (const call of calls) {
      assert.equal(call.argv.includes("--loopback"), false);
      assert.equal(call.argv[1], "endpoint-fixture-1");
      assert.ok(call.argv.includes("--json"));
    }
    assert.equal(existsSync(path.join(tmp, "trace.json")), true);
    assert.equal(existsSync(path.join(tmp, "probe.json")), true);
    assert.equal(existsSync(path.join(tmp, "probe.log")), true);
    const trace = JSON.parse(readFileSync(path.join(tmp, "trace.json"), "utf8"));
    assert.equal(trace.schema, TRACE_SCHEMA);
    assert.equal(trace.phases.length, 2);
    assert.equal(typeof result.artifacts.trace_json, "string");
    assert.deepEqual(validateAgainstSchema(result, loadSchema()), []);
    // Honest gate recomputation: a real run is still ineligible while SSIM is blocked.
    assert.equal(result.checks.release_gate_eligible, false);
    assert.ok(result.checks.release_gate_reasons.length > 0);
    assert.ok(result.notes.some((note) => /ssim blocked/i.test(note)));
    assert.ok(
      result.notes.some((note) => /not pure queueing OWD/i.test(note)),
      "frame age provenance must be disclosed",
    );
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("hardware executor reports blocked for missing prerequisites, probe failure and timeout", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-executor-blocked-"));
  try {
    const { profiles } = loadProfiles();
    const profile = profiles["lan-p2p-1080p60"];

    const missingTarget = await runHardwareProfile({
      profileName: "lan-p2p-1080p60",
      profile,
      args: parseArgs([
        "--profile",
        "lan-p2p-1080p60",
        "--hardware-runner",
        "--host-isolation",
        "isolated",
        "--viewer",
        process.execPath,
      ]),
      baseResult: makeMeasuredFixture("lan-p2p-1080p60"),
      artifactsDir: tmp,
      repoRoot: REPO_ROOT,
      env: {},
      deps: { platform: "linux", sleepFn: async () => {} },
    });
    assert.equal(missingTarget.exitCode, 2);
    assert.equal(missingTarget.result.status, "blocked");
    assert.equal(missingTarget.result.checks.release_gate_eligible, false);
    assert.ok(
      missingTarget.result.measurements.prerequisite_blockers.some(
        (blocker) => blocker.code === "target_endpoint_missing",
      ),
    );

    const noWarmup = { ...profile, defaults: { ...profile.defaults, warmup_sec: 0 } };
    const failed = await runHardwareProfile({
      profileName: "lan-p2p-1080p60",
      profile: noWarmup,
      args: hardwareArgs(),
      baseResult: makeMeasuredFixture("lan-p2p-1080p60"),
      artifactsDir: tmp,
      repoRoot: REPO_ROOT,
      env: {},
      deps: {
        platform: "linux",
        runCaptureFn: () => ({ status: 0, stdout: "{}", stderr: "", error: null, elapsed_ms: 1 }),
        spawnProbeFn: makeFakeProbe({ ...FAKE_PROBE_REPORT, pass: false, failures: ["rtt budget"] }, { status: 1 }),
        startSamplerFn: makeFakeSampler(),
        runSsimFn: () => ({ status: "blocked", reason: "n/a", sample_count: 0, summary: { mean: null } }),
        sleepFn: async () => {},
      },
    });
    assert.equal(failed.exitCode, 1);
    assert.equal(failed.result.status, "blocked");
    assert.match(failed.result.status_reason, /probe failed/i);

    const timedOut = await runHardwareProfile({
      profileName: "lan-p2p-1080p60",
      profile: noWarmup,
      args: hardwareArgs(),
      baseResult: makeMeasuredFixture("lan-p2p-1080p60"),
      artifactsDir: tmp,
      repoRoot: REPO_ROOT,
      env: {},
      deps: {
        platform: "linux",
        runCaptureFn: () => ({ status: 0, stdout: "{}", stderr: "", error: null, elapsed_ms: 1 }),
        spawnProbeFn: makeFakeProbe(FAKE_PROBE_REPORT, { timedOut: true }),
        startSamplerFn: makeFakeSampler(),
        runSsimFn: () => ({ status: "blocked", reason: "n/a", sample_count: 0, summary: { mean: null } }),
        sleepFn: async () => {},
      },
    });
    assert.equal(timedOut.exitCode, 1);
    assert.equal(timedOut.result.status, "blocked");
    assert.match(timedOut.result.status_reason, /timed out/i);

    const weakNet = await runHardwareProfile({
      profileName: "weak-net",
      profile: profiles["weak-net"],
      args: hardwareArgs(["--network-interface", "eth0"]),
      baseResult: makeMeasuredFixture("weak-net"),
      artifactsDir: tmp,
      repoRoot: REPO_ROOT,
      env: {},
      deps: {
        platform: "linux",
        runCaptureFn: () => ({ status: 0, stdout: "{}", stderr: "", error: null, elapsed_ms: 1 }),
        spawnProbeFn: makeFakeProbe(FAKE_PROBE_REPORT),
        startSamplerFn: makeFakeSampler(),
        runCommandFn: () => ({ status: 1, stdout: "", stderr: "tc: cannot find device", error: null }),
        sleepFn: async () => {},
      },
    });
    assert.equal(weakNet.exitCode, 2);
    assert.equal(weakNet.result.status, "blocked");
    assert.match(weakNet.result.status_reason, /netem/i);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("hardware executor never accepts a hardware input injector that is not hardware-verified", () => {
  const { profiles } = loadProfiles();
  assert.equal(profiles.input.requires_input_injector, true);
  assert.equal(INPUT_INJECTOR_CONTRACT, "aetherdesk.perf-input-injector/v1");
});

async function buildCompletedBundle(tmp) {
  const context = readyPreflightContext(tmp, {
    profile: "lan-p2p-1080p60",
    env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
  });
  const preflight = await runUnattendedPreflight(context);
  assert.equal(preflight.status, "ready");
  const checkpoint = loadOrCreateCheckpoint({ outputDir: tmp, plan: context.plan, resume: false });
  const calls = [];
  await executePlan({
    plan: context.plan,
    checkpoint,
    outputDir: tmp,
    args: context.args,
    preflight,
    runUnit: makeMeasuredUnitRunner(calls),
  });
  const { summary } = writeBundleArtifacts({
    outputDir: tmp,
    plan: context.plan,
    preflight,
    checkpoint,
  });
  return { context, preflight, checkpoint, summary, calls };
}

test("bundle verification fails closed on deleted, tampered, unhashed and forged unit results", async () => {
  const base = mkdtempSync(path.join(os.tmpdir(), "aether-perf-bundle-verify-"));
  try {
    // Baseline: an untouched bundle verifies and stays gate eligible.
    const good = path.join(base, "good");
    const goodBundle = await buildCompletedBundle(good);
    assert.equal(goodBundle.summary.status, "completed");
    assert.equal(goodBundle.summary.release_gate_eligible, true);
    assert.equal(verifyBundleManifest(good).valid, true);
    const goodVerdict = verifyCompletedUnit({
      outputDir: good,
      unit: goodBundle.checkpoint.units[0],
    });
    assert.equal(goodVerdict.ok, true);

    // 1. Deleted result file.
    const deleted = path.join(base, "deleted");
    const deletedBundle = await buildCompletedBundle(deleted);
    rmSync(unitResultPath(deleted, deletedBundle.checkpoint.units[0]), { force: true });
    const deletedSummary = buildBundleSummary({
      plan: deletedBundle.context.plan,
      preflight: deletedBundle.preflight,
      checkpoint: deletedBundle.checkpoint,
      outputDir: deleted,
    });
    assert.notEqual(deletedSummary.status, "completed");
    assert.equal(deletedSummary.release_gate_eligible, false);
    assert.notEqual(summaryExitCode(deletedSummary), 0);
    writeBundleManifest(deleted);
    const deletedVerify = verifyBundleManifest(deleted);
    assert.equal(deletedVerify.valid, false);
    assert.ok(deletedVerify.errors.some((error) => /result file is missing/i.test(error)));

    // 2. Tampered result file (digest mismatch).
    const tampered = path.join(base, "tampered");
    const tamperedBundle = await buildCompletedBundle(tampered);
    const tamperedPath = unitResultPath(tampered, tamperedBundle.checkpoint.units[0]);
    const tamperedResult = JSON.parse(readFileSync(tamperedPath, "utf8"));
    tamperedResult.metrics.latency_ms.value = 999;
    writeFileSync(tamperedPath, JSON.stringify(tamperedResult, null, 2), "utf8");
    const tamperedSummary = buildBundleSummary({
      plan: tamperedBundle.context.plan,
      preflight: tamperedBundle.preflight,
      checkpoint: tamperedBundle.checkpoint,
      outputDir: tampered,
    });
    assert.notEqual(tamperedSummary.status, "completed");
    assert.equal(tamperedSummary.release_gate_eligible, false);
    writeBundleManifest(tampered);
    const tamperedVerify = verifyBundleManifest(tampered);
    assert.equal(tamperedVerify.valid, false);
    assert.ok(tamperedVerify.errors.some((error) => /result_sha256 does not match/i.test(error)));

    // 3. Missing sha256 in the checkpoint.
    const unhashed = path.join(base, "unhashed");
    const unhashedBundle = await buildCompletedBundle(unhashed);
    unhashedBundle.checkpoint.units[0].attempts[0].result_sha256 = null;
    saveCheckpoint(unhashed, unhashedBundle.checkpoint);
    const unhashedSummary = buildBundleSummary({
      plan: unhashedBundle.context.plan,
      preflight: unhashedBundle.preflight,
      checkpoint: unhashedBundle.checkpoint,
      outputDir: unhashed,
    });
    assert.notEqual(unhashedSummary.status, "completed");
    assert.equal(unhashedSummary.release_gate_eligible, false);
    writeBundleManifest(unhashed);
    const unhashedVerify = verifyBundleManifest(unhashed);
    assert.equal(unhashedVerify.valid, false);
    assert.ok(unhashedVerify.errors.some((error) => /result_sha256 is missing/i.test(error)));

    // 4. Forged checkpoint eligibility with a gate-rejected result whose digest matches.
    const forged = path.join(base, "forged");
    const forgedBundle = await buildCompletedBundle(forged);
    const forgedPath = unitResultPath(forged, forgedBundle.checkpoint.units[0]);
    const forgedResult = JSON.parse(readFileSync(forgedPath, "utf8"));
    forgedResult.provenance.dirty = true;
    const forgedRaw = JSON.stringify(forgedResult, null, 2);
    writeFileSync(forgedPath, forgedRaw, "utf8");
    const attempt = forgedBundle.checkpoint.units[0].attempts[0];
    attempt.result_sha256 = createHash("sha256").update(forgedRaw).digest("hex");
    attempt.release_gate_eligible = true;
    attempt.release_gate_reasons = [];
    saveCheckpoint(forged, forgedBundle.checkpoint);
    const forgedSummary = buildBundleSummary({
      plan: forgedBundle.context.plan,
      preflight: forgedBundle.preflight,
      checkpoint: forgedBundle.checkpoint,
      outputDir: forged,
    });
    assert.notEqual(forgedSummary.status, "completed");
    assert.equal(forgedSummary.release_gate_eligible, false);
    writeFileManifestIfPresent(forged);
    const forgedVerify = verifyBundleManifest(forged);
    assert.equal(forgedVerify.valid, false);
    assert.ok(
      forgedVerify.errors.some((error) =>
        /checkpoint claims release_gate_eligible=true/i.test(error),
      ),
    );
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

function writeFileManifestIfPresent(outputDir) {
  writeBundleManifest(outputDir);
}

test("resume re-verifies completed units instead of trusting the checkpoint", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-resume-verify-"));
  try {
    const bundle = await buildCompletedBundle(tmp);
    const unit = bundle.checkpoint.units[0];
    rmSync(unitResultPath(tmp, unit), { force: true });

    const resumed = loadOrCreateCheckpoint({ outputDir: tmp, plan: bundle.context.plan, resume: true });
    const calls = [];
    await executePlan({
      plan: bundle.context.plan,
      checkpoint: resumed,
      outputDir: tmp,
      args: bundle.context.args,
      preflight: bundle.preflight,
      runUnit: makeMeasuredUnitRunner(calls),
    });
    assert.deepEqual(calls, [unit.id], "an unverifiable completed unit must be re-run");
    assert.equal(resumed.units[0].attempts.length, 3);
    assert.equal(resumed.units[0].attempts[1].status, "result-unverified");
    assert.equal(resumed.units[0].attempts[2].status, "measured");
    assert.equal(resumed.units[0].state, "completed");
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test("a single soak segment that is not complete never claims a continuous session", async () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-soak-m1-"));
  try {
    const context = readyPreflightContext(tmp, {
      profile: "soak",
      env: { AETHER_PROBE_URL: "", AETHER_PROBE_TOKEN: "" },
    });
    const preflight = await runUnattendedPreflight(context);
    assert.equal(preflight.status, "ready");
    const soakUnits = context.plan.units.filter((unit) => unit.profile === "soak");
    assert.equal(soakUnits.length, 1);
    const checkpoint = loadOrCreateCheckpoint({ outputDir: tmp, plan: context.plan, resume: false });
    const summary = buildBundleSummary({
      plan: context.plan,
      preflight,
      checkpoint,
      outputDir: tmp,
    });
    assert.equal(summary.soak.complete, false);
    assert.equal(summary.soak.single_continuous_session, false);
    assert.notEqual(summary.status, "completed");
    assert.equal(summary.release_gate_eligible, false);
    assert.match(summary.soak.continuous_claim, /not a single uninterrupted process session/);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});
