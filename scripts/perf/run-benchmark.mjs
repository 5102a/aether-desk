#!/usr/bin/env node
import { mkdirSync } from "node:fs";
import path from "node:path";
import {
  PERFORMANCE_PROFILES,
  REPO_ROOT,
  evaluateReleaseGate,
  findUnsupportedSchemaKeywords,
  loadProfiles,
  loadSchema,
  parseArgs,
  validateAgainstSchema,
} from "./lib.mjs";
import { runBenchmark, writeResult } from "./runner.mjs";

function usage() {
  return [
    "Usage:",
    "  node scripts/perf/run-benchmark.mjs --profile <name> [options]",
    "",
    "Profiles:",
    `  ${PERFORMANCE_PROFILES.join(", ")}`,
    "",
    "Options:",
    "  --output <file>              Explicit result JSON path",
    "  --seed <uint>                Deterministic network/profile seed (default: 1)",
    "  --duration <seconds>         Override profile duration",
    "  --viewer <path>              Explicit aether-viewer binary",
    "  --host <path>                Explicit aether-host binary",
    "  --target <endpoint-id>       Remote endpoint for dual-host profiles (or AETHER_PERF_TARGET)",
    "  --direct-addr <ip:port>      Direct address hint(s), comma separated",
    "  --key-file <path>            Viewer identity key allowed by the remote host",
    "  --host-isolation <value>     isolated|shared|not-established|unavailable (default: not-established)",
    "  --adb <path>                 adb executable used to sample the second endpoint process",
    "  --second-endpoint-serial <s> adb serial of the second endpoint (Pixel)",
    "  --connect-timeout-seconds <s> viewer connect/handshake timeout (default: 30)",
    "  --relay-url <url>            Isolated relay origin for wan-relay profile",
    "  --relay-token-env <NAME>     Env var containing relay token (default: AETHER_PROBE_TOKEN)",
    "  --network-interface <name>   Impairment interface for weak-net",
    "  --resource-interval-ms <ms>  Process/GPU sampling interval (default: 500)",
    "  --ssim-reference-dir <dir>   Reference frame directory for SSIM comparison",
    "  --ssim-captured-dir <dir>    Captured frame directory for SSIM comparison",
    "  --ssim-threshold <0..1>      SSIM threshold (default: 0.97)",
    "  --reconnect                  Run viewer reconnect phase in smoke diagnostics",
    "  --pointer                    Run protocol-level pointer probe in smoke diagnostics",
    "  --hardware-runner            Assert execution on a real-hardware runner",
    "  --loopback-only              Explicitly label a diagnostic loopback run",
    "  --synthetic                  Label synthetic input (never gate-eligible)",
    "  --validate-only              Validate CLI/profile/schema plumbing only",
    "  --json                       Emit concise JSON summary to stdout",
    "  --help                       Show this help",
  ].join("\n");
}

function validateProfilesFile() {
  const schema = loadSchema();
  const unsupported = findUnsupportedSchemaKeywords(schema);
  if (unsupported.length > 0) {
    throw new Error(`schema.json uses unsupported keywords: ${unsupported.join(", ")}`);
  }
  return schema;
}

async function main() {
  let args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`perf-harness: ${error.message}`);
    console.error(usage());
    process.exitCode = 64;
    return;
  }
  if (args.help) {
    console.log(usage());
    return;
  }
  if (!args.profile) {
    console.error("perf-harness: --profile is required");
    console.error(usage());
    process.exitCode = 64;
    return;
  }
  if (!PERFORMANCE_PROFILES.includes(args.profile)) {
    console.error(
      `perf-harness: unsupported profile "${args.profile}" (expected: ${PERFORMANCE_PROFILES.join(", ")})`,
    );
    process.exitCode = 64;
    return;
  }
  if (args.validateOnly) {
    const schema = validateProfilesFile();
    const { profiles } = loadProfiles();
    for (const name of PERFORMANCE_PROFILES) {
      if (!Object.hasOwn(profiles, name)) {
        throw new Error(`profiles.json missing ${name}`);
      }
    }
    const dummy = {
      schema_version: 1,
      status: "blocked",
      status_reason: "validate-only",
      smoke_only: args.profile === "smoke",
      profile: {
        name: args.profile,
        description: profiles[args.profile].description,
        runner_mode: profiles[args.profile].runner_mode,
        duration_sec: profiles[args.profile].defaults.duration_sec,
        warmup_sec: profiles[args.profile].defaults.warmup_sec,
        video: { ...profiles[args.profile].video },
        inputs: { ...profiles[args.profile].inputs },
      },
      timestamp: {
        utc: new Date().toISOString(),
        monotonic_start_ns: null,
        monotonic_end_ns: null,
      },
      provenance: { commit: "0".repeat(40), branch: "validate-only", dirty: false, tool: "validate-only" },
      environment: {
        os: "validate-only",
        os_version: null,
        cpu: null,
        memory_total_mb: null,
        arch: null,
        gpu: null,
        gpu_driver: null,
        host_isolation: "not-established",
      },
      codec: {
        encoder: "auto",
        decoder: "auto",
        negotiated_codec: null,
        chroma: null,
        bit_depth: null,
        target: profiles[args.profile].video.codec,
      },
      network: {
        ...profiles[args.profile].network,
        loopback_only: args.profile === "smoke",
        seed: args.seed,
      },
      policy: {
        minimum_measured_samples: profiles[args.profile].defaults.minimum_measured_samples,
        frame_age_budget_ms: 50,
        ssim_min: 0.97,
      },
      evidence: {
        hardware_runner: false,
        loopback_only: args.profile === "smoke",
        synthetic: true,
        mock: false,
        binary: null,
        binary_version: null,
        binary_git_sha: null,
      },
      sample_count: 0,
      metrics: {
        latency_ms: { value: null, unit: "ms", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        owd_queue_ms: { value: null, unit: "ms", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        frame_age_ms: { value: null, unit: "ms", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        fps: { value: null, unit: "fps", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        cpu_percent: { value: null, unit: "percent", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        gpu_percent: { value: null, unit: "percent", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        rss_mb: { value: null, unit: "MiB", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        input_latency_ms: { value: null, unit: "ms", sample_count: 0, mean: null, min: null, max: null, p50: null, p95: null, p99: null },
        frame_age_over_budget_ratio: { value: null, budget_ms: 50, sample_count: 0 },
        dropped_frame_ratio: { value: null, sample_count: 0 },
        reconnect_recovery_ms: { value: null, sample_count: 0, p50: null, p95: null, p99: null },
        quality_invariant: { ssim: null, threshold: 0.97, passed: null, sample_count: 0 },
      },
      checks: {
        probe_pass: null,
        probe_exit_code: null,
        probe_failures: [],
        release_gate_eligible: false,
        release_gate_reasons: ["validate-only"],
      },
      artifacts: { result_json: null, log_file: null, raw_probe_json: null },
      smoke_observations: null,
    };
    const errors = validateAgainstSchema(dummy, schema);
    if (errors.length > 0) {
      throw new Error(`schema self-check failed: ${errors.join("; ")}`);
    }
    const gate = evaluateReleaseGate(dummy);
    if (gate.eligible) {
      throw new Error("validate-only synthetic result must not be release-gate eligible");
    }
    console.log(
      JSON.stringify({
        ok: true,
        profile: args.profile,
        schema_version: schema.properties?.schema_version?.const ?? 1,
      }),
    );
    return;
  }

  const outputDir = path.join(REPO_ROOT, "artifacts", "perf");
  if (!args.output) {
    mkdirSync(outputDir, { recursive: true });
  }
  try {
    const { result, exitCode, artifactsDir } = await runBenchmark({
      args,
      repoRoot: REPO_ROOT,
      outputDir,
    });
    const resultPath = args.output ? path.resolve(args.output) : path.join(artifactsDir, "result.json");
    const savedPath = writeResult(result, artifactsDir, resultPath);
    if (args.json) {
      console.log(
        JSON.stringify(
          {
            status: result.status,
            status_reason: result.status_reason,
            profile: result.profile.name,
            result_json: savedPath,
            release_gate_eligible: result.checks.release_gate_eligible,
            release_gate_reasons: result.checks.release_gate_reasons,
          },
          null,
          2,
        ),
      );
    } else {
      console.log(`profile: ${result.profile.name}`);
      console.log(`status: ${result.status}`);
      if (result.status_reason) console.log(`reason: ${result.status_reason}`);
      console.log(`result: ${savedPath}`);
      console.log(
        `release_gate_eligible: ${result.checks.release_gate_eligible} (${result.checks.release_gate_reasons.join("; ") || "ok"})`,
      );
      if (result.profile.name === "smoke" && result.smoke_observations) {
        const o = result.smoke_observations;
        console.log(
          `observed: decoded_frames=${o.decoded_frames} received_frames=${o.received_frames} ` +
            `fps=${o.probe_decoded_fps ?? "null"} rtt_ms=${o.probe_rtt_ms ?? "null"} ` +
            `codec=${o.probe_codec ?? "null"} path=${o.probe_path_mode ?? "null"} ` +
            `decode_none=${o.decode_none} decode_errs=${o.decode_errs} capture=${o.capture_backend ?? "unknown"}`,
        );
      }
    }
    process.exitCode = exitCode;
  } catch (error) {
    console.error(`perf-harness: ${error?.stack ?? error}`);
    process.exitCode = 70;
  }
}

await main();
