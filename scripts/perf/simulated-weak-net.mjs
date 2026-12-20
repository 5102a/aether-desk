#!/usr/bin/env node
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { loadProfiles } from "./lib.mjs";

export const SIMULATED_WEAK_NET_SCHEMA = "aetherdesk.simulated-weak-net-plan/v1";
export const SIMULATED_WEAK_NET_LABEL = "模拟弱网";
export const SIMULATED_WEAK_NET_DISCLAIMER =
  "模拟弱网（simulated weak network）：仅用于隔离环境验证，不得计入真实硬件 profile 或 8h soak 结论。";

const NAMESPACE_RE = /^[a-z0-9][a-z0-9-]{0,31}$/;

function shellQuote(value) {
  const text = String(value);
  if (/^[A-Za-z0-9_./:=%+-]+$/.test(text)) return text;
  return `'${text.replace(/'/g, "'\\''")}'`;
}

export function validateWeakNetNamespace(namespace) {
  if (typeof namespace !== "string" || !NAMESPACE_RE.test(namespace)) {
    throw new Error(
      "namespace must match ^[a-z0-9][a-z0-9-]{0,31}$ (lowercase letters, digits and single hyphens)",
    );
  }
  return namespace;
}

export function buildSimulatedWeakNetPlan({
  namespace = "aether-weaknet-demo",
  seed = 1,
  profilesSpec = loadProfiles().profiles,
} = {}) {
  validateWeakNetNamespace(namespace);
  if (!Number.isInteger(seed) || seed < 0 || seed > 4294967295) {
    throw new Error("seed must be an integer between 0 and 4294967295");
  }
  const profile = profilesSpec["weak-net"];
  if (!profile?.network) throw new Error("weak-net profile is missing from profiles.json");
  const network = profile.network;
  const rttMs = Number(network.rtt_ms);
  const jitterMs = Number(network.jitter_ms);
  const lossPct = Number(network.loss_pct);
  const burstPct = Number(network.burst_pct);
  if (![rttMs, jitterMs, lossPct].every(Number.isFinite)) {
    throw new Error("weak-net network parameters (rtt_ms, jitter_ms, loss_pct) must be finite numbers");
  }
  const oneWayDelayMs = rttMs / 2;
  const delayArg = `${oneWayDelayMs}ms ${jitterMs}ms`;
  const lossArg = `${lossPct}%`;

  const netemArgs = [
    "tc",
    "qdisc",
    "add",
    "dev",
    "lo",
    "root",
    "netem",
    "delay",
    `${oneWayDelayMs}ms`,
    `${jitterMs}ms`,
    "distribution",
    "normal",
    "loss",
    lossArg,
  ];
  const applyCommands = [
    ["ip", "netns", "add", namespace],
    ["ip", "netns", "exec", namespace, "ip", "link", "set", "lo", "up"],
    ["ip", "netns", "exec", namespace, ...netemArgs],
  ];
  const verifyCommands = [
    ["ip", "netns", "exec", namespace, "tc", "qdisc", "show", "dev", "lo"],
    ["ip", "netns", "exec", namespace, "tc", "-s", "qdisc", "show", "dev", "lo"],
  ];
  const revertCommands = [
    ["ip", "netns", "exec", namespace, "tc", "qdisc", "del", "dev", "lo", "root"],
    ["ip", "netns", "del", namespace],
  ];
  const runExample = `ip netns exec ${namespace} node scripts/perf/run-benchmark.mjs --profile smoke --duration 10 --output artifacts/perf/simulated-weak-net/result.json`;

  return {
    schema: SIMULATED_WEAK_NET_SCHEMA,
    label: SIMULATED_WEAK_NET_LABEL,
    disclaimer: SIMULATED_WEAK_NET_DISCLAIMER,
    simulated: true,
    evidence_class: "simulated-weak-net",
    eligible_for_real_hardware_profile: false,
    eligible_for_soak_conclusion: false,
    counts_toward_kr2_real_hardware: false,
    tool: "Linux iproute2 (ip netns + tc netem)",
    isolation: {
      mechanism: "dedicated Linux network namespace",
      target_interface: "lo (namespace-local loopback)",
      affects_host_network: false,
      requires: ["Linux", "root or CAP_NET_ADMIN", "iproute2 with netem qdisc"],
      note: "Shapes only lo inside a newly created network namespace; host interfaces, default routes and host services are not touched. Commands are generated for manual execution in an isolated lab environment; this script never executes them.",
    },
    parameters: {
      source_profile: "weak-net",
      seed,
      rtt_ms: rttMs,
      jitter_ms: jitterMs,
      loss_pct: lossPct,
      burst_pct: burstPct,
      one_way_delay_ms: oneWayDelayMs,
      one_way_jitter_ms: jitterMs,
      netem_delay: delayArg,
      netem_loss: lossArg,
      burst_emulation: "recorded-only: basic netem loss does not faithfully emulate burst_pct",
    },
    namespace,
    apply_commands: applyCommands,
    verify_commands: verifyCommands,
    revert_commands: revertCommands,
    run_example: runExample,
    record_format: {
      schema: "aetherdesk.simulated-weak-net-record/v1",
      required_fields: [
        "label",
        "simulated",
        "evidence_class",
        "tool",
        "parameters",
        "namespace",
        "apply_commands",
        "verify_commands",
        "revert_commands",
        "applied_at",
        "reverted_at",
        "verify_output",
        "run_result_json",
      ],
      example: {
        schema: "aetherdesk.simulated-weak-net-record/v1",
        label: SIMULATED_WEAK_NET_LABEL,
        simulated: true,
        evidence_class: "simulated-weak-net",
        eligible_for_real_hardware_profile: false,
        eligible_for_soak_conclusion: false,
        tool: "iproute2 tc netem",
        parameters: {
          rtt_ms: rttMs,
          jitter_ms: jitterMs,
          loss_pct: lossPct,
          burst_pct: burstPct,
          seed,
        },
        namespace,
        applied_at: "<ISO-8601 UTC>",
        reverted_at: "<ISO-8601 UTC>",
        verify_output: "<tc qdisc show output captured inside the namespace>",
        run_result_json: "<path to smoke result.json; status stays smoke>",
      },
    },
    notes: [
      "模拟弱网：不得计入真实硬件 profile 或 8h soak 结论。",
      "This script is plan-only and never executes network commands; apply and revert manually inside an isolated Linux network namespace.",
      "RTT 80ms is approximated by 40ms one-way egress delay on namespace lo; both traffic directions traverse lo, so round-trip delay increases by about 80ms.",
      "tc netem delay/jitter/loss randomization is not seedable; seed is recorded as metadata only.",
      "burst_pct=0.5 is recorded from profiles.json but not emulated by basic netem loss; treat burst fidelity as a residual gap.",
      "Results collected under this plan remain status=smoke and release_gate_eligible=false and must be stored outside real-hardware bundles.",
    ],
  };
}

export function renderSimulatedWeakNetShell(plan) {
  const lines = [
    "#!/usr/bin/env bash",
    `# ${SIMULATED_WEAK_NET_LABEL} — ${plan.disclaimer}`,
    "# Plan-only helper generated by scripts/perf/simulated-weak-net.mjs.",
    "# Apply/verify/revert only inside an isolated Linux network namespace.",
    "set -euo pipefail",
    "",
    "apply() {",
    ...plan.apply_commands.map(
      (command) => `  ${command.map(shellQuote).join(" ")}`,
    ),
    "}",
    "",
    "verify() {",
    ...plan.verify_commands.map(
      (command) => `  ${command.map(shellQuote).join(" ")}`,
    ),
    "}",
    "",
    "revert() {",
    ...plan.revert_commands.map(
      (command) => `  ${command.map(shellQuote).join(" ")}`,
    ),
    "}",
    "",
    'case "${1:-}" in',
    "  apply) apply ;;",
    "  verify) verify ;;",
    "  revert) revert ;;",
    '  *) echo "usage: $0 {apply|verify|revert}" >&2; exit 64 ;;',
    "esac",
    "",
  ];
  return lines.join("\n");
}

export function parseSimulatedWeakNetArgs(argv = []) {
  const result = {
    namespace: "aether-weaknet-demo",
    seed: 1,
    format: "json",
    out: null,
    help: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    let token = argv[index];
    let inlineValue = null;
    if (token.startsWith("--") && token.includes("=")) {
      const split = token.indexOf("=");
      inlineValue = token.slice(split + 1);
      token = token.slice(0, split);
    }
    if (token === "--help" || token === "-h") {
      result.help = true;
      continue;
    }
    if (token === "--namespace" || token === "--seed" || token === "--format" || token === "--out") {
      const value = inlineValue !== null ? inlineValue : argv[++index];
      if (value === undefined) throw new Error(`${token} requires a value`);
      if (token === "--namespace") result.namespace = String(value);
      else if (token === "--seed") result.seed = Number(value);
      else if (token === "--format") result.format = String(value);
      else result.out = String(value);
      continue;
    }
    if (token === "--apply" || token === "--revert") {
      throw new Error(
        `${token} is not supported: this script is plan-only; run apply/revert commands manually inside an isolated Linux network namespace`,
      );
    }
    throw new Error(`unknown option: ${token}`);
  }
  if (result.help) return result;
  validateWeakNetNamespace(result.namespace);
  if (!Number.isInteger(result.seed) || result.seed < 0 || result.seed > 4294967295) {
    throw new Error("--seed must be an integer between 0 and 4294967295");
  }
  if (result.format !== "json" && result.format !== "shell") {
    throw new Error("--format must be json or shell");
  }
  return result;
}

export function simulatedWeakNetUsage() {
  return [
    "Usage: node scripts/perf/simulated-weak-net.mjs [options]",
    "",
    "Plan-only generator for simulated weak-net evidence (模拟弱网).",
    "Never executes network commands; default output is a JSON plan.",
    "",
    "Options:",
    "  --namespace <name>   isolated Linux netns name (default aether-weaknet-demo)",
    "  --seed <n>           recorded seed metadata (default 1)",
    "  --format <json|shell> output format (default json)",
    "  --out <file>         write output to a file",
    "  --help               show this help",
  ].join("\n");
}

function main() {
  let args;
  try {
    args = parseSimulatedWeakNetArgs(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`simulated-weak-net: ${String(error?.message ?? error)}\n`);
    process.exitCode = 64;
    return;
  }
  if (args.help) {
    process.stdout.write(`${simulatedWeakNetUsage()}\n`);
    return;
  }
  const plan = buildSimulatedWeakNetPlan({ namespace: args.namespace, seed: args.seed });
  const output =
    args.format === "shell"
      ? renderSimulatedWeakNetShell(plan)
      : `${JSON.stringify(plan, null, 2)}\n`;
  if (args.out) {
    const target = path.resolve(args.out);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, output, "utf8");
  }
  process.stdout.write(output);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
