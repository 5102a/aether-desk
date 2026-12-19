#!/usr/bin/env node
import { runSsimComparison } from "./ssim.mjs";

function parse(argv) {
  const out = { referenceDir: null, capturedDir: null, threshold: 0.97, json: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--json") out.json = true;
    else if (arg === "--reference-dir") out.referenceDir = argv[++i] ?? null;
    else if (arg === "--captured-dir") out.capturedDir = argv[++i] ?? null;
    else if (arg === "--threshold") out.threshold = Number(argv[++i]);
    else if (arg === "--help" || arg === "-h") out.help = true;
    else throw new Error(`unknown argument: ${arg}`);
  }
  if (!Number.isFinite(out.threshold) || out.threshold < 0 || out.threshold > 1) {
    throw new Error("--threshold must be within [0, 1]");
  }
  return out;
}

const args = parse(process.argv.slice(2));
if (args.help) {
  console.log(
    "Usage: node scripts/perf/ssim-check.mjs --reference-dir <dir> --captured-dir <dir> [--threshold 0.97] [--json]",
  );
  process.exit(0);
}
const result = runSsimComparison(args);
if (args.json) {
  console.log(JSON.stringify(result, null, 2));
} else {
  console.log(`status: ${result.status}`);
  console.log(`passed: ${result.passed}`);
  console.log(`samples: ${result.sample_count}`);
  console.log(`ssim_mean: ${result.summary.mean}`);
  if (result.reason) console.log(`reason: ${result.reason}`);
}
process.exitCode = result.status === "passed" ? 0 : result.status === "failed" ? 1 : 2;
