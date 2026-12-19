import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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
  buildResourceSamplingReport,
  summarizeGpuSamples,
  summarizeResourceSamples,
} from "../perf/resource-sampler.mjs";
import {
  parseSsimOutput,
  runFfmpegSsim,
  runSsimComparison,
} from "../perf/ssim.mjs";

const RUN_BENCH = path.join(REPO_ROOT, "scripts", "perf", "run-benchmark.mjs");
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
    for (const name of PERFORMANCE_PROFILES.filter((p) => p !== "smoke")) {
      const outPath = path.join(tmp, `${name}.json`);
      const res = makeCli(
        RUN_BENCH,
        [
          "--profile",
          name,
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
      assert.equal(parsed.status, "blocked");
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
    assert.equal(hwRes.status, 2, "hardware-runner flag must still block until dual-endpoint executor exists");
    const hwParsed = JSON.parse(readFileSync(hwOutPath, "utf8"));
    assert.equal(hwParsed.status, "blocked");
    assert.equal(hwParsed.checks.release_gate_eligible, false);
    assert.match(hwParsed.status_reason, /not yet provisioned/i);
    assert.deepEqual(validateAgainstSchema(hwParsed, loadSchema()), []);
    assert.deepEqual(repoPerfEntries(), beforeEntries, "blocked CLI runs must not write repo artifacts");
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
