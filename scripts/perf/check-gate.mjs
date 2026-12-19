#!/usr/bin/env node
import { readFileSync } from "node:fs";
import { loadSchema, validateResultContract } from "./lib.mjs";

function usage() {
  return [
    "Usage:",
    "  node scripts/perf/check-gate.mjs <result.json> [--json]",
    "",
    "Validates a perf result JSON against scripts/perf/schema.json and enforces",
    "release-gate eligibility (exits 0 only for real hardware measured results).",
  ].join("\n");
}

function main() {
  const argv = process.argv.slice(2);
  if (argv.includes("--help") || argv.includes("-h")) {
    console.log(usage());
    return;
  }
  const emitJson = argv.includes("--json");
  const positional = argv.filter((arg) => arg !== "--json");
  if (positional.length !== 1) {
    console.error("check-gate: expected exactly one <result.json> path");
    console.error(usage());
    process.exitCode = 64;
    return;
  }

  const file = positional[0];
  let parsed;
  try {
    parsed = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    console.error(`check-gate: failed to read JSON ${file}: ${error.message}`);
    process.exitCode = 2;
    return;
  }

  const schema = loadSchema();
  const verdict = validateResultContract(parsed, schema);
  const summary = {
    file,
    status: parsed?.status ?? null,
    profile: parsed?.profile?.name ?? null,
    ...verdict,
  };

  if (emitJson) {
    console.log(JSON.stringify(summary, null, 2));
  } else {
    console.log(
      `gate: file=${file} profile=${summary.profile} status=${summary.status} ` +
        `schema_valid=${summary.schema_valid} eligible=${summary.release_gate_eligible}`,
    );
    for (const err of summary.schema_errors) {
      console.error(`  schema-error: ${err}`);
    }
    for (const reason of summary.release_gate_reasons) {
      console.error(`  gate-reject: ${reason}`);
    }
  }

  if (!summary.schema_valid || !summary.release_gate_eligible) {
    process.exitCode = 1;
  }
}

main();
