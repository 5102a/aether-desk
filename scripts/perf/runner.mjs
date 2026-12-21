import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { runAdb } from "../e2e/lib/collectors.mjs";
import {
  DEFAULT_HOST,
  DEFAULT_VIEWER,
  binaryInfo,
  resolveBinary,
  runCapture,
  runHardwareProfile,
  runViewerProbeAsync,
  sanitizedEnv,
} from "./hardware-executor.mjs";
import { startResourceSampler } from "./resource-sampler.mjs";
import { runSsimComparison } from "./ssim.mjs";
import {
  REPO_ROOT,
  createEmptyMetrics,
  evaluateReleaseGate,
  gitProvenance,
  hardwareFingerprint,
  loadProfiles,
  loadSchema,
  metric,
  missingBinaryStatus,
  normalizeCodec,
  normalizeNetwork,
  safeJson,
  sanitizeArtifactPath,
  validateAgainstSchema,
} from "./lib.mjs";

function createBaseResult({ profileName, profile, args, provenance, environment }) {
  const duration = args.duration ?? profile.defaults.duration_sec;
  const network = normalizeNetwork(profile, args.seed);
  const gpu = environment.gpu;
  return {
    schema_version: 1,
    status: "blocked",
    status_reason: null,
    smoke_only: profileName === "smoke",
    profile: {
      name: profileName,
      description: profile.description,
      runner_mode: profile.runner_mode,
      duration_sec: duration,
      warmup_sec: profile.defaults.warmup_sec,
      video: { ...profile.video },
      inputs: { ...profile.inputs },
    },
    timestamp: {
      utc: new Date().toISOString(),
      monotonic_start_ns: null,
      monotonic_end_ns: null,
    },
    provenance: {
      commit: provenance.commit,
      branch: provenance.branch,
      dirty: provenance.dirty,
      tool: `node ${process.version}; perf-harness-v1`,
    },
    environment: {
      os: `${environment.os.platform} ${environment.os.release}`,
      os_version: environment.os.version,
      cpu: environment.cpu,
      logical_cpus: environment.logical_cpus,
      memory_total_mb: environment.memory_total_mb,
      arch: environment.os.arch,
      gpu: gpu.name,
      gpu_driver: gpu.driver,
      gpu_memory_mb: gpu.memory_mb,
      host_isolation: "not-established",
    },
    codec: normalizeCodec(profile),
    network,
    policy: {
      minimum_measured_samples: profile.defaults.minimum_measured_samples,
      frame_age_budget_ms: 50,
      ssim_min: 0.97,
    },
    evidence: {
      hardware_runner: args.hardwareRunner,
      loopback_only: profileName === "smoke" || args.loopbackOnly,
      synthetic: args.synthetic,
      mock: false,
      binary: null,
      binary_version: null,
      binary_git_sha: null,
    },
    sample_count: 0,
    metrics: createEmptyMetrics(),
    checks: {
      probe_pass: null,
      probe_exit_code: null,
      probe_failures: [],
      release_gate_eligible: false,
      release_gate_reasons: [],
    },
    artifacts: {
      result_json: null,
      log_file: null,
      raw_probe_json: null,
    },
    smoke_observations: null,
  };
}

function smokeBlockedReason({ profileName, viewerInfo, hostInfo, args }) {
  if (!viewerInfo.exists) return "aether-viewer binary not found";
  if (!hostInfo.exists) return "aether-host binary not found";
  if (!viewerInfo.path || !hostInfo.path) return "binary paths unavailable";
  if (profileName !== "smoke") return "smoke runner is only valid for smoke profile";
  if (args.target || args.relayUrl) return "smoke profile does not accept remote target/relay options";
  return null;
}

function parseAddrFile(file) {
  const text = readFileSync(file, "utf8");
  const map = {};
  for (const line of text.split(/\r?\n/)) {
    const eq = line.indexOf("=");
    if (eq > 0) map[line.slice(0, eq).trim()] = line.slice(eq + 1).trim();
  }
  return map;
}

function stripAnsi(text) {
  return text.replace(/\u001b\[[0-9;]*m/g, "");
}

export function extractHostCapture(log) {
  const clean = stripAnsi(log);
  const backend = clean.match(/screen capture pipeline started backend="([^"]+)"/)?.[1] ??
    clean.match(/CaptureStarted[^\n]*backend=([^\s]+)/)?.[1] ??
    null;
  const captureStarted = /CaptureStarted|started live hardware capture stream|screen capture pipeline started/.test(clean);
  const captureFailed = /capture pipeline failed to start|could not start live capture pipeline/.test(clean);
  const captureStoppedAfterStart = captureStarted && captureFailed;
  const duplicateOutput = /DuplicateOutput failed 0x80070057|DuplicateOutput 0x80070057/i.test(clean);
  return {
    backend,
    captureStarted,
    captureStoppedAfterStart,
    captureFailed: captureFailed && !captureStarted,
    duplicateOutput,
  };
}

export function buildSmokeObservations({
  hostLog,
  capture,
  report = null,
  decodedFrames = 0,
  receivedFrames = 0,
  wallElapsedMs = null,
  resourceSampling = null,
  ssim = null,
}) {
  return {
    host_started: hostLog.length > 0,
    viewer_connected: Boolean(report),
    capture_backend: capture.backend,
    capture_started: capture.captureStarted,
    capture_stopped_after_start: capture.captureStoppedAfterStart,
    capture_failed: capture.captureFailed,
    capture_duplicate_output: Boolean(capture.duplicateOutput),
    decoded_frames: decodedFrames,
    received_frames: receivedFrames,
    decode_none: Number(report?.decode_none ?? 0),
    decode_errs: Number(report?.decode_errs ?? 0),
    dgram_frames: Number(report?.dgram_frames ?? 0),
    uni_frames: Number(report?.uni_frames ?? 0),
    lost_frames: Number(report?.lost_frames ?? 0),
    fec_recoveries: Number(report?.fec_recoveries ?? 0),
    probe_pass: report ? Boolean(report.pass) : null,
    probe_failures: Array.isArray(report?.failures) ? report.failures : [],
    probe_rtt_ms: report?.rtt_ms ?? null,
    probe_path_mode: report?.path_mode ?? null,
    probe_video_width: report?.video_width ?? null,
    probe_video_height: report?.video_height ?? null,
    probe_decoded_fps: report?.decoded_fps ?? null,
    probe_codec: report?.negotiated_codec ?? null,
    probe_chroma: report?.negotiated_chroma ?? null,
    probe_bit_depth: report?.negotiated_bit_depth ?? null,
    wall_elapsed_ms: wallElapsedMs,
    image_hash: null,
    reconnect_ms: report?.reconnect?.reconnect_ms ?? null,
    reconnect_run_elapsed_ms: report?.reconnect?.run_elapsed_ms ?? null,
    input_samples: Number(report?.cursor_updates ?? 0),
    clock_ping_samples: Number(report?.clock_calibration?.ping_samples ?? 0),
    clock_offset_us: report?.clock_calibration?.offset_us ?? null,
    clock_calibrated: Boolean(report?.clock_calibration?.calibrated),
    frame_probe_samples: Number(report?.frame_probe?.sample_count ?? 0),
    frame_age_ms_p50: report?.frame_probe?.frame_age_ms_p50 ?? null,
    frame_age_ms_p95: report?.frame_probe?.frame_age_ms_p95 ?? null,
    resource_sample_count: resourceSampling?.process_sample_count ?? 0,
    resource_status: resourceSampling?.status ?? "not-collected",
    gpu_sample_count: resourceSampling?.gpu?.sample_count ?? 0,
    ssim_status: ssim?.status ?? "not-run",
    ssim_sample_count: ssim?.sample_count ?? 0,
    ssim_mean: ssim?.summary?.mean ?? null,
    protocol_pointer_events: Number(report?.input_probe?.pointer_events_sent ?? 0),
    hardware_injection_verified: Boolean(report?.input_probe?.hardware_injection_verified),
  };
}

function waitForFile(file, timeoutMs) {
  const deadline = performance.now() + timeoutMs;
  return new Promise((resolve) => {
    const timer = setInterval(() => {
      if (existsSync(file)) {
        clearInterval(timer);
        resolve(true);
      } else if (performance.now() >= deadline) {
        clearInterval(timer);
        resolve(false);
      }
    }, 50);
  });
}

function childStreamsEnded(child) {
  return (
    child.stdout?.readableEnded !== false &&
    child.stderr?.readableEnded !== false
  );
}

function childHasExited(child) {
  return child.exitCode !== null || child.signalCode !== null;
}

export function waitForExit(child, timeoutMs) {
  return new Promise((resolve) => {
    if (childHasExited(child) && childStreamsEnded(child)) {
      resolve(true);
      return;
    }
    let done = false;
    const finish = (value) => {
      if (!done) {
        done = true;
        clearTimeout(timer);
        resolve(value);
      }
    };
    const timer = setTimeout(() => finish(false), timeoutMs);
    child.once("close", () => finish(true));
    child.once("error", () => finish(true));
  });
}

export async function settleHost(child, { gracefulMs = 0, killTimeoutMs = 3000 } = {}) {
  if (!child) return true;
  if (gracefulMs > 0) {
    const exited = await waitForExit(child, gracefulMs);
    if (exited) return true;
  }
  if (!childHasExited(child)) {
    try {
      child.kill();
    } catch {
      // The process may have exited between the check and kill().
    }
  }
  const settled = await waitForExit(child, killTimeoutMs);
  if (settled) return true;
  if (!childHasExited(child)) {
    try {
      child.kill("SIGKILL");
    } catch {
      // Best effort only; the caller will expose the timeout in status_reason.
    }
  }
  return waitForExit(child, killTimeoutMs);
}

async function runSmoke({ profileName, profile, args, baseResult, artifactsDir }) {
  const tmp = mkdtempSync(path.join(os.tmpdir(), "aether-perf-smoke-"));
  const viewerKey = path.join(tmp, "viewer.key");
  const hostKey = path.join(tmp, "host.key");
  const addrFile = path.join(tmp, "addr.txt");
  const hostLogPath = path.join(artifactsDir, "host.log");
  const probeLogPath = path.join(artifactsDir, "probe.log");
  const rawProbePath = path.join(artifactsDir, "probe.json");
  const startedUtc = baseResult.timestamp.utc;
  const wallStart = performance.now();
  let hostLog = "";
  let probeLog = "";
  const viewerPath = resolveBinary(args.viewer, DEFAULT_VIEWER, "AETHER_PERF_VIEWER");
  const hostPath = resolveBinary(args.host, DEFAULT_HOST, "AETHER_PERF_HOST");
  const viewerInfo = binaryInfo(viewerPath);
  const hostInfo = { path: hostPath, exists: Boolean(hostPath && existsSync(hostPath)) };
  baseResult.evidence.binary = viewerInfo.path;
  baseResult.evidence.binary_version = viewerInfo.version;
  baseResult.evidence.binary_git_sha = viewerInfo.git_sha;

  const blockedReason = smokeBlockedReason({
    profileName,
    viewerInfo,
    hostInfo,
    args,
  });
  if (blockedReason) {
    writeFileSync(hostLogPath, "", "utf8");
    writeFileSync(probeLogPath, "", "utf8");
    baseResult.status =
      !viewerInfo.exists || !hostInfo.exists ? missingBinaryStatus(profile) : "blocked";
    baseResult.status_reason = blockedReason;
    baseResult.checks.release_gate_reasons = [blockedReason];
    baseResult.timestamp.monotonic_start_ns = Math.round(wallStart * 1_000_000);
    baseResult.timestamp.monotonic_end_ns = Math.round(performance.now() * 1_000_000);
    baseResult.artifacts.log_file = sanitizeArtifactPath(hostLogPath, REPO_ROOT);
    baseResult.artifacts.host_log = sanitizeArtifactPath(hostLogPath, REPO_ROOT);
    baseResult.timestamp.utc = new Date().toISOString();
    return { result: baseResult, exitCode: 2, artifactsDir };
  }

  let host = null;
  try {
    const viewerIdResult = runCapture(viewerInfo.path, [
      "--loopback",
      "--key-file",
      viewerKey,
      "--print-id",
    ]);
    if (viewerIdResult.status !== 0 || !viewerIdResult.stdout.trim()) {
      baseResult.status = "blocked";
      baseResult.status_reason = `viewer identity bootstrap failed (exit ${viewerIdResult.status})`;
      baseResult.timestamp.monotonic_start_ns = Math.round(wallStart * 1_000_000);
      baseResult.timestamp.monotonic_end_ns = Math.round(performance.now() * 1_000_000);
      writeFileSync(probeLogPath, viewerIdResult.stdout + viewerIdResult.stderr, "utf8");
      writeFileSync(hostLogPath, "", "utf8");
      baseResult.artifacts.log_file = probeLogPath;
      baseResult.artifacts.host_log = sanitizeArtifactPath(hostLogPath, REPO_ROOT);
      baseResult.timestamp.utc = new Date().toISOString();
      return { result: baseResult, exitCode: 2, artifactsDir };
    }
    const viewerId = viewerIdResult.stdout.trim().split(/\r?\n/).pop();
    const env = sanitizedEnv({
      AETHER_CONFIG_DIR: tmp,
      TEMP: tmp,
      TMP: tmp,
    });
    const hostArgs = [
      "--loopback",
      "--key-file",
      hostKey,
      "--allow-peer",
      viewerId,
      "--print-addr-file",
      addrFile,
      "--disable-port-forward",
      "--disable-terminal",
      "--disable-file-transfer",
      "--disable-os-input",
    ];
    if (!args.reconnect) hostArgs.push("--once");
    host = spawn(hostInfo.path, hostArgs, {
      windowsHide: true,
      env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    host.stdout.on("data", (chunk) => {
      hostLog += chunk.toString("utf8");
    });
    host.stderr.on("data", (chunk) => {
      hostLog += chunk.toString("utf8");
    });
    host.once("error", (error) => {
      hostLog += `perf-harness: aether-host spawn error: ${error?.message ?? error}\n`;
    });

    const finalizeHost = async (gracefulMs) => {
      const settled = await settleHost(host, { gracefulMs, killTimeoutMs: 3000 });
      writeFileSync(hostLogPath, hostLog, "utf8");
      return { settled, capture: extractHostCapture(hostLog) };
    };

    const addrReady = await waitForFile(addrFile, 15_000);
    if (!addrReady) {
      const finalized = await finalizeHost(0);
      const flushNote = finalized.settled
        ? ""
        : "; aether-host did not close before host.log flush timeout";
      baseResult.status = "blocked";
      baseResult.status_reason = `aether-host did not publish a loopback endpoint address${flushNote}`;
      baseResult.timestamp.monotonic_start_ns = Math.round(wallStart * 1_000_000);
      baseResult.timestamp.monotonic_end_ns = Math.round(performance.now() * 1_000_000);
      writeFileSync(probeLogPath, "", "utf8");
      baseResult.artifacts.log_file = hostLogPath;
      baseResult.artifacts.host_log = sanitizeArtifactPath(hostLogPath, REPO_ROOT);
      baseResult.smoke_observations = buildSmokeObservations({
        hostLog,
        capture: finalized.capture,
        wallElapsedMs: performance.now() - wallStart,
      });
      baseResult.timestamp.utc = new Date().toISOString();
      return { result: baseResult, exitCode: 2, artifactsDir };
    }
    const addr = parseAddrFile(addrFile);
    if (!addr.endpoint_id || !addr.direct_addr) {
      const finalized = await finalizeHost(0);
      const flushNote = finalized.settled
        ? ""
        : "; aether-host did not close before host.log flush timeout";
      baseResult.status = "blocked";
      baseResult.status_reason = `aether-host addr file is missing endpoint_id or direct_addr${flushNote}`;
      baseResult.timestamp.monotonic_start_ns = Math.round(wallStart * 1_000_000);
      baseResult.timestamp.monotonic_end_ns = Math.round(performance.now() * 1_000_000);
      writeFileSync(probeLogPath, "", "utf8");
      baseResult.artifacts.log_file = hostLogPath;
      baseResult.artifacts.host_log = sanitizeArtifactPath(hostLogPath, REPO_ROOT);
      baseResult.smoke_observations = buildSmokeObservations({
        hostLog,
        capture: finalized.capture,
        wallElapsedMs: performance.now() - wallStart,
      });
      baseResult.timestamp.utc = new Date().toISOString();
      return { result: baseResult, exitCode: 2, artifactsDir };
    }

    const duration = Math.max(2, Math.round(args.duration ?? profile.defaults.duration_sec));
    const probeArgs = [
      "probe",
      addr.endpoint_id,
      "--loopback",
      "--key-file",
      viewerKey,
      "--direct-addr",
      addr.direct_addr,
      "--duration",
      String(duration),
    ];
    if (args.reconnect) probeArgs.push("--test-reconnect");
    if (args.pointer) probeArgs.push("--test-pointer");
    probeArgs.push("--json");
    const probeTask = runViewerProbeAsync(viewerInfo.path, probeArgs, {
      timeoutMs: Math.max(10_000, (duration + 15 + (args.reconnect ? 10 : 0)) * 1000),
      env,
    });
    // Start sampling after the probe child has been spawned; host is already running.
    await new Promise((resolve) => setTimeout(resolve, 50));
    const sampler = startResourceSampler({
      hostPid: host?.pid ?? null,
      viewerPid: probeTask.pid,
      intervalMs: args.resourceIntervalMs,
    });
    const probe = await probeTask.promise;
    const resourceSampling = await sampler.stop();
    probeLog = `# command: ${viewerInfo.path} ${probeArgs.join(" ")}\n# exit_code: ${probe.status}\n${probe.stdout}${probe.stderr}`;
    writeFileSync(probeLogPath, probeLog, "utf8");
    writeFileSync(rawProbePath, probe.stdout, "utf8");
    const finalized = await finalizeHost(5000);
    const capture = finalized.capture;

    let report = null;
    try {
      report = JSON.parse(probe.stdout);
    } catch {
      report = null;
    }
    const wallElapsedMs = performance.now() - wallStart;
    const probeStartedAt = startedUtc;
    const receivedFrames = report ? Number(report.dgram_frames ?? 0) + Number(report.uni_frames ?? 0) : 0;
    const decodedFrames = report ? Number(report.decoded_frames ?? 0) : 0;
    const fields = {
      latency_ms: report?.rtt_ms ?? null,
      fps: report?.decoded_fps ?? null,
    };
    if (Number.isFinite(fields.latency_ms)) {
      baseResult.metrics.latency_ms = metric(fields.latency_ms, "ms", 1, {
        p50: fields.latency_ms,
        p95: fields.latency_ms,
        p99: fields.latency_ms,
      });
    }
    if (Number.isFinite(fields.fps)) {
      baseResult.metrics.fps = metric(fields.fps, "fps", 1, {
        p50: fields.fps,
        p95: fields.fps,
        p99: fields.fps,
      });
    }
    const hostSamples = resourceSampling.processes?.host?.samples ?? [];
    const viewerSamples = resourceSampling.processes?.viewer?.samples ?? [];
    const cpuSamples = [
      ...hostSamples.map((s) => s.cpu_percent),
      ...viewerSamples.map((s) => s.cpu_percent),
    ];
    const rssSamples = [
      ...hostSamples.map((s) => s.rss_mb),
      ...viewerSamples.map((s) => s.rss_mb),
    ];
    const gpuSamples = (resourceSampling.gpu?.samples ?? []).map((s) => s.gpu_percent);
    const summarize = (values) => {
      const finite = values.filter(Number.isFinite);
      if (finite.length === 0) return null;
      const sorted = [...finite].sort((a, b) => a - b);
      const quant = (q) => {
        const index = (sorted.length - 1) * q;
        const lo = Math.floor(index);
        const hi = Math.ceil(index);
        if (lo === hi) return sorted[lo];
        const weight = index - lo;
        return sorted[lo] * (1 - weight) + sorted[hi] * weight;
      };
      return {
        mean: sorted.reduce((a, b) => a + b, 0) / sorted.length,
        min: sorted[0],
        max: sorted[sorted.length - 1],
        p50: quant(0.5),
        p95: quant(0.95),
        p99: quant(0.99),
      };
    };
    const cpuSummary = summarize(cpuSamples);
    const rssSummary = summarize(rssSamples);
    const gpuSummary = summarize(gpuSamples);
    if (cpuSummary) {
      baseResult.metrics.cpu_percent = metric(
        cpuSummary.mean,
        "percent",
        cpuSamples.filter(Number.isFinite).length,
        cpuSummary,
      );
    }
    if (rssSummary) {
      baseResult.metrics.rss_mb = metric(
        rssSummary.mean,
        "MiB",
        rssSamples.filter(Number.isFinite).length,
        rssSummary,
      );
    }
    if (gpuSummary) {
      baseResult.metrics.gpu_percent = metric(
        gpuSummary.mean,
        "percent",
        gpuSamples.filter(Number.isFinite).length,
        gpuSummary,
      );
    }
    const frameProbe = report?.frame_probe ?? null;
    // Do not populate metrics.owd_queue_ms from frame_probe.owd_estimate_ms_*:
    // that estimate spans encode + transport + decode and is not pure queueing
    // delay. Keep it under measurements.frame_probe with its explicit
    // definition so release-gate consumers cannot mistake it for queueing OWD.
    if (Number.isFinite(frameProbe?.frame_age_ms_p50) && frameProbe.owd_samples > 0) {
      baseResult.metrics.frame_age_ms = metric(
        frameProbe.frame_age_ms_p50,
        "ms",
        frameProbe.owd_samples,
        {
          mean: frameProbe.frame_age_ms_p50,
          min: frameProbe.frame_age_ms_p50,
          max: frameProbe.frame_age_ms_p95,
          p50: frameProbe.frame_age_ms_p50,
          p95: frameProbe.frame_age_ms_p95,
          p99: frameProbe.frame_age_ms_p95,
        },
      );
    }
    if (Number.isFinite(frameProbe?.frame_age_over_budget_ratio)) {
      baseResult.metrics.frame_age_over_budget_ratio = {
        value: frameProbe.frame_age_over_budget_ratio,
        budget_ms: 50,
        sample_count: frameProbe.owd_samples,
      };
    }
    if (Number.isFinite(frameProbe?.frame_age_over_budget_ratio) && Number.isFinite(frameProbe?.gap_ms_p50)) {
      const gaps = frameProbe.gap_samples ?? 0;
      const expectedGapMs = gaps > 0 ? 1000 / Math.max(1, profile.video.target_fps) : null;
      if (expectedGapMs !== null && gaps > 0) {
        baseResult.metrics.dropped_frame_ratio = {
          value: Math.max(0, Math.min(1, 1 - expectedGapMs / Math.max(frameProbe.gap_ms_p50, 0.001))),
          sample_count: gaps,
        };
      }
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
    const ssim = args.ssimReferenceDir && args.ssimCapturedDir
      ? runSsimComparison({
          referenceDir: args.ssimReferenceDir,
          capturedDir: args.ssimCapturedDir,
          threshold: args.ssimThreshold,
        })
      : runSsimComparison({ threshold: args.ssimThreshold });
    baseResult.measurements = {
      resources: resourceSampling,
      clock_calibration: report?.clock_calibration ?? null,
      frame_probe: frameProbe,
      input_probe: report?.input_probe ?? null,
      ssim,
    };
    baseResult.evidence.measured_clock = {
      source: "viewer-ping-probe",
      monotonic_unit: "ns",
      calibration: report?.clock_calibration?.calibrated
        ? "min-rtt-midpoint-offset"
        : "uncalibrated",
      offset_us: report?.clock_calibration?.offset_us ?? null,
      best_rtt_ms: report?.clock_calibration?.best_rtt_ms ?? null,
    };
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
    baseResult.sample_count = decodedFrames;
    baseResult.codec = {
      encoder: capture.backend ?? "auto",
      decoder: "aether-viewer hardware decoder",
      negotiated_codec: report?.negotiated_codec ?? null,
      chroma: report?.negotiated_chroma ?? null,
      bit_depth: report?.negotiated_bit_depth ?? null,
      target: profile.video.codec,
    };
    baseResult.smoke_observations = buildSmokeObservations({
      hostLog,
      capture,
      report,
      decodedFrames,
      receivedFrames,
      wallElapsedMs,
      resourceSampling,
      ssim,
    });
    baseResult.checks.probe_pass = report ? Boolean(report.pass) : null;
    baseResult.checks.probe_exit_code = probe.status;
    baseResult.checks.probe_failures = Array.isArray(report?.failures) ? report.failures : [];
    baseResult.evidence.loopback_only = true;
    baseResult.evidence.synthetic = false;
    baseResult.evidence.mock = false;
    baseResult.evidence.hardware_runner = false;
    if (report?.pass === true && decodedFrames > 0 && finalized.settled) {
      baseResult.status = "smoke";
      baseResult.status_reason = null;
      baseResult.checks.probe_pass = true;
      baseResult.checks.probe_exit_code = 0;
      const notes = [];
      if (ssim.status === "blocked") notes.push(`ssim blocked: ${ssim.reason}`);
      if (report?.input_probe?.protocol_synthetic) {
        notes.push("pointer probe is protocol-level only; hardware input latency was not measured");
      }
      if (report?.frame_probe?.owd_samples > 0) {
        notes.push(
          "frame_age_ms is host encode timestamp to viewer decode timestamp via ping offset; it is not pure queueing OWD or capture-to-photon latency",
        );
      }
      if (notes.length > 0) baseResult.notes = notes;
    } else {
      baseResult.status = "blocked";
      baseResult.status_reason = !finalized.settled
        ? "aether-host did not close before host.log flush timeout"
        : report
          ? `real loopback probe failed: ${(report.failures ?? []).join("; ") || "unknown failure"}`
          : `viewer probe did not return JSON (exit ${probe.status})`;
      baseResult.checks.release_gate_reasons = [baseResult.status_reason];
    }
    baseResult.timestamp.utc = probeStartedAt;
    baseResult.timestamp.monotonic_start_ns = Math.round(wallStart * 1_000_000);
    baseResult.timestamp.monotonic_end_ns = Math.round(performance.now() * 1_000_000);
    const gate = evaluateReleaseGate(baseResult);
    baseResult.checks.release_gate_eligible = gate.eligible;
    baseResult.checks.release_gate_reasons = gate.reasons;
    baseResult.artifacts = {
      result_json: null,
      log_file: sanitizeArtifactPath(probeLogPath, REPO_ROOT),
      host_log: sanitizeArtifactPath(hostLogPath, REPO_ROOT),
      raw_probe_json: sanitizeArtifactPath(rawProbePath, REPO_ROOT),
    };
    return {
      result: baseResult,
      exitCode: report?.pass === true && decodedFrames > 0 && finalized.settled ? 0 : 1,
      artifactsDir,
    };
  } finally {
    if (host) {
      await settleHost(host, { gracefulMs: 0, killTimeoutMs: 3000 });
    }
    rmSync(tmp, { recursive: true, force: true });
  }
}

export async function runBenchmark({ args, repoRoot, outputDir }) {
  const { profiles } = loadProfiles();
  const profileName = args.profile;
  if (!profileName || !Object.hasOwn(profiles, profileName)) {
    throw new Error(
      `--profile is required and must be one of: ${Object.keys(profiles).join(", ")}`,
    );
  }
  const profile = profiles[profileName];
  const provenance = gitProvenance(repoRoot);
  const environment = hardwareFingerprint();
  const baseResult = createBaseResult({
    profileName,
    profile,
    args,
    provenance,
    environment,
  });
  const timestampTag = new Date().toISOString().replace(/[:.]/g, "-");
  const artifactsDir = args.output
    ? path.dirname(path.resolve(args.output))
    : path.join(outputDir, `${profileName}-${timestampTag}`);

  if (profileName === "smoke") {
    mkdirSync(artifactsDir, { recursive: true });
    return runSmoke({ profileName, profile, args, baseResult, artifactsDir });
  }
  if (!args.output) {
    mkdirSync(artifactsDir, { recursive: true });
  }
  return runHardwareProfile({
    profileName,
    profile,
    args,
    baseResult,
    artifactsDir,
    repoRoot,
    deps: { runAdbFn: runAdb },
  });
}

export function writeResult(result, artifactsDir, outputPath = null, repoRoot = REPO_ROOT) {
  const resultPath = outputPath ?? path.join(artifactsDir, "result.json");
  mkdirSync(path.dirname(resultPath), { recursive: true });
  result.artifacts.result_json = sanitizeArtifactPath(resultPath, repoRoot);
  if (result.artifacts.log_file) {
    result.artifacts.log_file = sanitizeArtifactPath(result.artifacts.log_file, repoRoot);
  }
  if (result.artifacts.host_log) {
    result.artifacts.host_log = sanitizeArtifactPath(result.artifacts.host_log, repoRoot);
  }
  if (result.artifacts.raw_probe_json) {
    result.artifacts.raw_probe_json = sanitizeArtifactPath(result.artifacts.raw_probe_json, repoRoot);
  }
  const schema = loadSchema();
  const validationErrors = validateAgainstSchema(result, schema);
  if (validationErrors.length > 0) {
    throw new Error(`result failed schema validation: ${validationErrors.join("; ")}`);
  }
  writeFileSync(resultPath, safeJson(result), "utf8");
  return resultPath;
}