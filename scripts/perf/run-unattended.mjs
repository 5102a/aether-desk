#!/usr/bin/env node
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";

import { REPO_ROOT, loadProfiles, loadSchema } from "./lib.mjs";
import {
  buildUnattendedPlan,
  createRunBenchmarkUnitRunner,
  executePlan,
  loadCheckpointForSummary,
  loadOrCreateCheckpoint,
  parseUnattendedArgs,
  runUnattendedPreflight,
  summaryExitCode,
  unattendedUsage,
  verifyBundleManifest,
  writeBundleArtifacts,
  writeBundleManifest,
} from "./unattended.mjs";

function emit(jsonMode, payload, textLines) {
  if (jsonMode) {
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
    return;
  }
  process.stdout.write(`${textLines.join("\n")}\n`);
}

function printPreflight(preflight, jsonMode) {
  if (jsonMode) {
    process.stdout.write(`${JSON.stringify(preflight, null, 2)}\n`);
    return;
  }
  const lines = [`preflight: ${preflight.status}`];
  if (preflight.device) {
    lines.push(
      `device: ${preflight.device.manufacturer ?? ""} ${preflight.device.model ?? ""} (${preflight.device.serial})`.trim(),
    );
  }
  for (const blocker of preflight.blockers) {
    lines.push(`blocked: ${blocker.code}: ${blocker.detail}`);
  }
  process.stdout.write(`${lines.join("\n")}\n`);
}

function printSummary(summary, outputDir, jsonMode) {
  if (jsonMode) {
    process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    return;
  }
  const lines = [
    `bundle: ${outputDir}`,
    `status: ${summary.status} exit_code=${summary.exit_code} release_gate_eligible=${summary.release_gate_eligible}`,
    `reason: ${summary.status_reason}`,
  ];
  for (const [profile, report] of Object.entries(summary.per_profile ?? {})) {
    lines.push(
      `profile ${profile}: completed=${report.completed_units}/${report.planned_units} measured=${report.measured_units} eligible=${report.release_gate_eligible}`,
    );
  }
  if (summary.soak) {
    lines.push(
      `soak: ${summary.soak.covered_seconds}/${summary.soak.planned_seconds}s complete=${summary.soak.complete} segments=${summary.soak.segments_completed}/${summary.soak.segments_planned}`,
    );
  }
  for (const blocker of summary.blockers ?? []) {
    lines.push(`blocker: ${blocker.code}${blocker.unit_id ? ` (${blocker.unit_id})` : ""}: ${blocker.detail}`);
  }
  process.stdout.write(`${lines.join("\n")}\n`);
}

async function main() {
  let args;
  try {
    args = parseUnattendedArgs(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`run-unattended: ${String(error?.message ?? error)}\n`);
    process.stderr.write("Run with --help for usage.\n");
    process.exitCode = 64;
    return;
  }

  if (args.help) {
    process.stdout.write(`${unattendedUsage()}\n`);
    return;
  }

  if (args.verifyBundle) {
    const result = verifyBundleManifest(args.verifyBundle);
    emit(
      args.json,
      { bundle: path.resolve(args.verifyBundle), valid: result.valid, errors: result.errors },
      [
        `bundle: ${path.resolve(args.verifyBundle)}`,
        `manifest valid=${result.valid} files=${result.manifest?.file_count ?? 0}`,
        ...result.errors.map((error) => `error: ${error}`),
      ],
    );
    process.exitCode = result.valid ? 0 : 1;
    return;
  }

  const { profiles: profilesSpec } = loadProfiles();
  let plan;
  try {
    plan = buildUnattendedPlan({
      profiles: args.profiles,
      repeats: args.repeats,
      soakSeconds: args.soakSeconds,
      soakSegmentSeconds: args.soakSegmentSeconds,
      seed: args.seed,
      profilesSpec,
    });
  } catch (error) {
    process.stderr.write(`run-unattended: ${String(error?.message ?? error)}\n`);
    process.exitCode = 64;
    return;
  }

  const outputDir = args.outputDir
    ? path.resolve(args.outputDir)
    : path.join(
        REPO_ROOT,
        "artifacts",
        "perf",
        `unattended-${new Date().toISOString().replace(/[:.]/g, "-")}`,
      );
  mkdirSync(outputDir, { recursive: true });
  args.outputDir = outputDir;

  const checkpointPath = path.join(outputDir, "checkpoint.json");
  if (!args.resume && existsSync(checkpointPath)) {
    process.stderr.write(
      "run-unattended: checkpoint.json already exists in output directory; pass --resume or choose a new --output-dir\n",
    );
    process.exitCode = 64;
    return;
  }

  const preflight = await runUnattendedPreflight({ args, plan, profilesSpec });

  if (args.preflightOnly) {
    writeFileSync(
      path.join(outputDir, "preflight.json"),
      `${JSON.stringify(preflight, null, 2)}\n`,
      "utf8",
    );
    writeBundleManifest(outputDir);
    printPreflight(preflight, args.json);
    process.exitCode = preflight.status === "ready" ? 0 : 2;
    return;
  }

  if (preflight.status !== "ready") {
    const checkpoint = loadCheckpointForSummary({ outputDir, plan });
    const { summary } = writeBundleArtifacts({ outputDir, plan, preflight, checkpoint });
    printSummary(summary, outputDir, args.json);
    process.exitCode = 2;
    return;
  }

  let checkpoint;
  let runUnit;
  try {
    checkpoint = loadOrCreateCheckpoint({
      outputDir,
      plan,
      resume: args.resume,
    });
    runUnit = createRunBenchmarkUnitRunner({
      repoRoot: REPO_ROOT,
      profilesSpec,
    });
  } catch (error) {
    process.stderr.write(`run-unattended: ${String(error?.message ?? error)}\n`);
    process.exitCode = 64;
    return;
  }

  await executePlan({
    plan,
    checkpoint,
    outputDir,
    args,
    preflight,
    runUnit,
    schema: loadSchema(),
  });
  const { summary } = writeBundleArtifacts({ outputDir, plan, preflight, checkpoint });
  printSummary(summary, outputDir, args.json);
  process.exitCode = summaryExitCode(summary);
}

await main();
