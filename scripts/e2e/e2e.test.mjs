#!/usr/bin/env node
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  DEFAULT_MATRIX_PATH,
  PLATFORMS,
  buildBlockedRecord,
  evaluateMatrix,
  expandMatrix,
  loadJsonFile,
  readGitCommitSha,
  reportExitCode,
  summarizeResults,
  validateCaseResult,
  validateMatrix,
} from "./lib/e2e-core.mjs";
import {
  collectAndroid,
  collectPico,
  isPicoDevice,
  parseAdbDevices,
  uniqueAdbDevices,
} from "./lib/collectors.mjs";
import { auditPcUx } from "./lib/pc-ux-audit.mjs";
import {
  DEFAULT_REFERENCES_PATH,
  REFERENCE_REPORT_SCHEMA,
  REFERENCE_SCHEMA,
  evaluateExternalReferences,
  externalReferenceExitCode,
  loadReferences,
  validateReferences,
} from "./lib/external-refs.mjs";
import {
  countMatches,
  evaluateLoopbackResult,
  parseArgs as parseLoopbackArgs,
  sanitizeLog,
} from "./run-loopback-smoke.mjs";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..", "..");

function tempDir(prefix = "aetherdesk-e2e-") {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function writeEvidence(dir, name, content = "real evidence\n") {
  const file = path.join(dir, name);
  fs.writeFileSync(file, content, "utf8");
  return file;
}

function createFakeExternalWorktree({
  root,
  relativePath = "docs/EXTERNAL.md",
  content = "L0 L1 L2 L3 Safety Orb 46pt alpha beta\n",
}) {
  const docPath = path.join(root, relativePath);
  fs.mkdirSync(path.dirname(docPath), { recursive: true });
  fs.writeFileSync(docPath, content, "utf8");
  const git = (args) => {
    const result = spawnSync("git", ["-C", root, ...args], {
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(result.status, 0, `${args.join(" ")}: ${result.stderr}`);
    return result.stdout.trim();
  };
  git(["init", "--quiet"]);
  git(["config", "core.autocrlf", "false"]);
  git(["config", "user.name", "Fixture"]);
  git(["config", "user.email", "fixture@example.invalid"]);
  git(["add", relativePath]);
  git(["commit", "--quiet", "-m", "add fixture reference"]);
  const mergedCommitSha = git(["rev-parse", "HEAD"]);
  const initialBranch = git(["branch", "--show-current"]);
  return {
    docPath,
    mergedCommitSha,
    initialBranch,
    git,
    actualSha256: crypto.createHash("sha256").update(fs.readFileSync(docPath)).digest("hex"),
  };
}

function externalManifest({
  relativePath = "docs/EXTERNAL.md",
  mergedCommitSha,
  expectedSha256,
  requiredFields = ["L0", "L1", "L2", "L3", "Safety Orb", "46pt"],
}) {
  return {
    schema: REFERENCE_SCHEMA,
    references: [
      {
        id: "external-reference",
        owner: "TEST",
        title: "External reference fixture",
        merged_commit_sha: mergedCommitSha,
        path: relativePath,
        expected_sha256: expectedSha256,
        required_fields: requiredFields,
        role: "deterministic fixture",
      },
    ],
  };
}

test("matrix parses, has >=12 tasks and covers all 7 platforms", () => {
  const matrix = loadJsonFile(DEFAULT_MATRIX_PATH);
  assert.deepEqual(validateMatrix(matrix), []);
  assert.ok(matrix.tasks.length >= 12);
  for (const platform of PLATFORMS) {
    assert.ok(matrix.tasks.some((task) => task.platforms?.[platform]), `missing platform ${platform}`);
  }
  assert.ok(matrix.tasks.some((task) => task.priority === "P0"));
});

test("matrix validation rejects duplicates, bad enums and short matrices", () => {
  const matrix = loadJsonFile(DEFAULT_MATRIX_PATH);
  const duplicate = structuredClone(matrix);
  duplicate.tasks[1].id = duplicate.tasks[0].id;
  assert.ok(validateMatrix(duplicate).some((e) => e.includes("重复的任务 ID")));

  const bad = structuredClone(matrix);
  bad.tasks[0].priority = "P9";
  bad.tasks[0].platforms.windows.support = "maybe";
  bad.tasks[0].platforms.windows.networks = ["bogus"];
  const errors = validateMatrix(bad);
  assert.ok(errors.some((e) => e.includes("priority")));
  assert.ok(errors.some((e) => e.includes("support")));
  assert.ok(errors.some((e) => e.includes("非法网络")));

  const short = structuredClone(matrix);
  short.tasks = short.tasks.slice(0, 3);
  assert.ok(validateMatrix(short).some((e) => e.includes("至少 12 项")));
});

test("matrix expansion produces stable case ids and no default pass", () => {
  const matrix = loadJsonFile(DEFAULT_MATRIX_PATH);
  const cases = expandMatrix(matrix);
  assert.ok(cases.length > matrix.tasks.length);
  const ids = new Set(cases.map((item) => item.case_id));
  assert.equal(ids.size, cases.length);
  assert.ok(cases.every((item) => item.case_id === `${item.task_id}::${item.platform}::${item.network}`));

  const report = evaluateMatrix({
    matrix,
    rawResults: null,
    commitSha: "a".repeat(40),
    environment: { platform: "win32", version: "v24.19.0", arch: "x64" },
  });
  assert.equal(report.summary.counts.pass, 0);
  assert.equal(report.summary.counts.blocked, cases.length);
  assert.ok(report.results.every((record) => record.status === "blocked"));
  assert.ok(report.results.every((record) => record.reason && record.failure_stage === "environment"));
  assert.equal(reportExitCode(report), 1);
});

test("commit SHA resolves from both a normal .git directory and a worktree pointer", () => {
  assert.match(readGitCommitSha(REPO_ROOT), /^[0-9a-f]{40}$/);

  const dir = tempDir();
  const gitDir = path.join(dir, "real-git");
  fs.mkdirSync(path.join(gitDir, "refs", "heads"), { recursive: true });
  fs.writeFileSync(path.join(gitDir, "HEAD"), "ref: refs/heads/feature\n", "utf8");
  fs.writeFileSync(path.join(gitDir, "refs", "heads", "feature"), "f".repeat(40) + "\n", "utf8");
  const worktree = path.join(dir, "worktree");
  fs.mkdirSync(worktree);
  fs.writeFileSync(path.join(worktree, ".git"), `gitdir: ${gitDir}\n`, "utf8");
  assert.equal(readGitCommitSha(worktree), "f".repeat(40));
});

test("evidence completeness accepts a real complete pass", () => {
  const dir = tempDir();
  const log = writeEvidence(dir, "run.log");
  const artifact = writeEvidence(dir, "frame.bin", "IDR");
  const caseDef = {
    case_id: "connect-handshake::windows::direct_p2p",
    task_id: "connect-handshake",
    title: "handshake",
    priority: "P0",
    layer: "L0",
    platform: "windows",
    support: "supported",
    network: "direct_p2p",
    evidence_required: ["quic_handshake_log"],
  };
  const result = validateCaseResult({
    caseDef,
    result: {
      status: "pass",
      execution_mode: "real_protocol",
      mock: false,
      commit_sha: "b".repeat(40),
      os: { platform: "win32", version: "10.0.26100", arch: "x64" },
      device: { name: "Windows RTX 4090" },
      network: { mode: "direct_p2p", detail: "LAN" },
      logs: [log],
      artifacts: [artifact],
      evidence: ["quic_handshake_log"],
      retries: 1,
      duration_ms: 1234,
    },
    baseDir: dir,
  });
  assert.equal(result.status, "pass");
  assert.equal(result.evidence_complete, true);
  assert.deepEqual(result.errors, []);
  assert.equal(result.retries, 1);
  assert.equal(result.duration_ms, 1234);
});

test("missing, empty or nonexistent evidence downgrades pass to fail", () => {
  const dir = tempDir();
  const log = writeEvidence(dir, "run.log");
  const empty = path.join(dir, "empty.bin");
  fs.writeFileSync(empty, "");
  const caseDef = {
    case_id: "open-stream-first-frame::windows::direct_p2p",
    task_id: "open-stream-first-frame",
    title: "first frame",
    priority: "P0",
    layer: "L0",
    platform: "windows",
    support: "supported",
    network: "direct_p2p",
    evidence_required: ["first_idr_frame"],
  };
  for (const artifacts of [[empty], [path.join(dir, "missing.bin")], []]) {
    const result = validateCaseResult({
      caseDef,
      result: {
        status: "pass",
        execution_mode: ["real_process", "real_protocol"],
        commit_sha: "c".repeat(40),
        os: { platform: "win32", version: "10", arch: "x64" },
        device: { name: "Windows" },
        network: { mode: "direct_p2p" },
        logs: [log],
        artifacts,
        evidence: ["first_idr_frame"],
      },
      baseDir: dir,
    });
    assert.equal(result.status, "fail");
    assert.equal(result.evidence_complete, false);
    assert.equal(result.failure_stage, "evidence_validation");
    assert.ok(result.evidence_missing.length > 0);
  }
});

test("mock, simulated and demo bridge never count as pass", () => {
  const dir = tempDir();
  const log = writeEvidence(dir, "run.log");
  const artifact = writeEvidence(dir, "frame.bin");
  const caseDef = {
    case_id: "keyboard-input::web::direct_p2p",
    task_id: "keyboard-input",
    title: "keyboard",
    priority: "P0",
    layer: "L0",
    platform: "web",
    support: "unsupported",
    network: "direct_p2p",
    evidence_required: ["hid_report"],
  };
  for (const flags of [{ mock: true }, { simulated: true }, { demo_bridge: true }]) {
    const result = validateCaseResult({
      caseDef,
      result: {
        status: "pass",
        execution_mode: "real_input_chain",
        commit_sha: "d".repeat(40),
        os: { platform: "win32" },
        device: { name: "Web" },
        network: { mode: "direct_p2p" },
        logs: [log],
        artifacts: [artifact],
        evidence: ["hid_report"],
        ...flags,
      },
      baseDir: dir,
    });
    assert.equal(result.status, "fail");
    assert.equal(result.evidence_complete, false);
    assert.ok(result.errors.some((e) => e.includes("mock/simulated/demo")));
  }
});

test("blocked and unavailable preserve reasons and never become pass", () => {
  const caseDef = {
    case_id: "pair-invite::pico::direct_p2p",
    task_id: "pair-invite",
    title: "pairing",
    priority: "P0",
    layer: "L0",
    platform: "pico",
    support: "experimental",
    network: "direct_p2p",
    platform_note: "headset required",
  };
  for (const status of ["blocked", "unavailable"]) {
    const record = validateCaseResult({
      caseDef,
      result: {
        status,
        reason: status === "blocked" ? "no PICO device" : "PICO runtime unavailable",
        failure_stage: "environment",
        logs: [],
        artifacts: [],
        evidence: [],
      },
      baseDir: process.cwd(),
    });
    assert.equal(record.status, status);
    assert.equal(record.evidence_complete, false);
    assert.match(record.reason, /PICO/);
  }
  const blocked = buildBlockedRecord(caseDef, { runtimeCommitSha: "e".repeat(40), runtimeOs: "win32" });
  assert.equal(blocked.status, "blocked");
  assert.equal(blocked.failure_stage, "environment");
  assert.ok(blocked.reason.includes("headset") || blocked.reason.includes("PICO"));
});

test("summary computes rates, P0 failures and evidence completeness", () => {
  const records = [
    { status: "pass", priority: "P0", evidence_complete: true, retries: 1, duration_ms: 100 },
    { status: "pass", priority: "P0", evidence_complete: true, retries: 0, duration_ms: 200 },
    { status: "fail", priority: "P0", evidence_complete: false, retries: 2, duration_ms: 50 },
    { status: "blocked", priority: "P1", evidence_complete: false, retries: 0, duration_ms: 0 },
    { status: "unavailable", priority: "P1", evidence_complete: false, retries: 0, duration_ms: 0 },
  ];
  const summary = summarizeResults(records, { tasks: [{ priority: "P0" }, { priority: "P1" }] });
  assert.equal(summary.total_cases, 5);
  assert.equal(summary.executed_cases, 3);
  assert.equal(summary.counts.pass, 2);
  assert.equal(summary.counts.fail, 1);
  assert.equal(summary.counts.blocked, 1);
  assert.equal(summary.counts.unavailable, 1);
  assert.equal(summary.pass_rate_all, 2 / 5);
  assert.equal(summary.pass_rate_executed, 2 / 3);
  assert.equal(summary.p0_failures, 1);
  assert.equal(summary.p0_blocked, 0);
  assert.equal(summary.evidence_completeness_rate, 2 / 5);
  assert.equal(summary.total_retries, 3);
  assert.equal(summary.total_duration_ms, 350);
});

test("report exit code requires real pass and rejects blocked by default", () => {
  const report = {
    matrix_errors: [],
    summary: { total_cases: 2, counts: { pass: 1, fail: 0, blocked: 1, unavailable: 0 } },
  };
  assert.equal(reportExitCode(report), 1);
  assert.equal(reportExitCode(report, { allowBlocked: true }), 0);
  assert.equal(reportExitCode(report, { requirePass: true }), 1);
  assert.equal(
    reportExitCode({
      matrix_errors: [],
      summary: { total_cases: 1, counts: { pass: 1, fail: 0, blocked: 0, unavailable: 0 } },
    }, { requirePass: true }),
    0,
  );
  assert.equal(reportExitCode({ matrix_errors: ["bad"], summary: { counts: {} } }), 2);
});

test("ADB parsing deduplicates wireless/USB views and identifies PICO", () => {
  const output = [
    "List of devices attached",
    "adb-3C051JEKB13849-V043XN._adb-tls-connect._tcp device product:akita model:Pixel_8a device:akita transport_id:1",
    "192.0.2.139:34911 device product:akita model:Pixel_8a device:akita transport_id:2",
    "adb-OTHERPHONE-abc._adb-tls-connect._tcp device product:other model:Other device:other transport_id:4",
    "PICO-SERIAL device product:seurat model:Pico_4_Ultra device:seurat transport_id:3",
  ].join("\n");
  const devices = parseAdbDevices(output);
  assert.equal(devices.length, 4);
  const resolved = devices.map((device) => ({
    ...device,
    physical_serial:
      device.serial === "192.0.2.139:34911"
        ? "3C051JEKB13849"
        : device.serial.startsWith("adb-")
          ? device.serial.slice(4).split("-")[0]
          : device.serial,
  }));
  assert.equal(uniqueAdbDevices(resolved).length, 3);
  assert.equal(isPicoDevice(devices[3]), true);
  assert.equal(isPicoDevice(devices[0]), false);
});

test("Android collector resolves ro.serialno and does not count one handset twice", () => {
  const dir = tempDir();
  const adbRunner = (_adbPath, args) => {
    if (args[0] === "devices") {
      return {
        ok: true,
        status: 0,
        stdout: [
          "List of devices attached",
          "adb-3C051JEKB13849-V043XN._adb-tls-connect._tcp device product:akita model:Pixel_8a device:akita transport_id:1",
          "192.0.2.139:34911 device product:akita model:Pixel_8a device:akita transport_id:2",
        ].join("\n"),
        stderr: "",
        error: null,
      };
    }
    assert.deepEqual(args, ["-s", "192.0.2.139:34911", "shell", "getprop", "ro.serialno"]);
    return { ok: true, status: 0, stdout: "3C051JEKB13849\n", stderr: "", error: null };
  };
  const result = collectAndroid({
    env: { PATH: "", ANDROID_HOME: "", ANDROID_SDK_ROOT: "" },
    repoRoot: dir,
    adbPath: "adb-stub",
    adbRunner,
  });
  assert.equal(result.adb.online_devices.length, 2);
  assert.equal(result.adb.unique_online_devices.length, 1);
  assert.equal(result.adb.duplicate_transports.length, 1);
  assert.equal(result.adb.unique_online_devices[0].physical_serial, "3C051JEKB13849");
  assert.ok(result.blockers.includes("single_device_only_no_second_peer"));
  assert.equal(result.e2e_status, "blocked");
});

test("Android collector reports blocked without faking pass", () => {
  const dir = tempDir();
  const result = collectAndroid({
    env: { PATH: "", ANDROID_HOME: "", ANDROID_SDK_ROOT: "" },
    repoRoot: dir,
    adbPath: null,
  });
  assert.equal(result.e2e_status, "blocked");
  assert.ok(result.blockers.includes("adb_not_found"));
  assert.ok(result.blockers.includes("no_android_device"));
  assert.ok(result.blockers.includes("android_apk_not_built"));
  assert.ok(result.blockers.includes("android_sdk_aar_not_built"));
});

test("PICO collector reports unavailable without headset or Spatial Workbench", () => {
  const dir = tempDir();
  const result = collectPico({
    env: { PATH: "", ANDROID_HOME: "", ANDROID_SDK_ROOT: "", PICO_DEVICE_SERIAL: "", SPATIAL_WORKBENCH_PATH: "" },
    repoRoot: dir,
    adbPath: null,
  });
  assert.equal(result.e2e_status, "unavailable");
  assert.ok(result.blockers.includes("no_pico_device"));
  assert.ok(result.blockers.includes("spatial_workbench_host_missing"));
  assert.ok(result.blockers.includes("aether_client_sdk_aar_not_built"));
});

test("PC static UX audit is source-grounded and never claims runtime execution", () => {
  const audit = auditPcUx(REPO_ROOT);
  assert.equal(audit.runtime_executed, false);
  assert.equal(audit.source_mode, "static_source_audit");
  assert.ok(audit.checks.length >= 10);
  assert.equal(audit.summary.fail, 0, JSON.stringify(audit.checks.filter((c) => c.status !== "pass")));
  assert.ok(audit.high_frequency_tasks.every((task) => task.first_screen_primary_actions <= 2));
});

test("external reference manifest is valid and covers AD-02 and M2 documents", () => {
  const manifest = loadReferences(DEFAULT_REFERENCES_PATH);
  assert.deepEqual(validateReferences(manifest), []);
  const ids = manifest.references.map((ref) => ref.id);
  assert.deepEqual(ids, ["ad02-user-paths", "ad02-interaction-design-system", "m2-contract-gates"]);
  assert.ok(manifest.references.every((ref) => ref.path && ref.merged_commit_sha));
  assert.ok(manifest.references.every((ref) => /^[0-9a-f]{64}$/.test(ref.expected_sha256)));
  assert.ok(manifest.references.every((ref) => ref.required_fields.length > 0));
});

test("merged baseline references verify against their commits and count as M4 reference integrity", () => {
  const report = evaluateExternalReferences({
    now: "2026-01-01T00:00:00.000Z",
  });
  assert.equal(report.schema, REFERENCE_REPORT_SCHEMA);
  assert.deepEqual(report.validation_errors, []);
  assert.equal(report.references.length, 3);
  for (const ref of report.references) {
    assert.equal(ref.status, "merged_verified");
    assert.equal(ref.availability, "baseline/merged");
    assert.equal(ref.commit_is_ancestor, true);
    assert.equal(ref.commit_hash_matches, true);
    assert.equal(ref.hash_matches, true);
    assert.equal(ref.fields_match, true);
    assert.equal(ref.verified, true);
    assert.equal(ref.external_only, false);
    assert.equal(ref.merged_into_baseline, true);
    assert.equal(ref.counts_as_m4_acceptance, true);
    assert.equal(ref.blocked, false);
  }
  assert.deepEqual(report.summary, {
    total: 3,
    verified: 3,
    missing: 0,
    mismatched: 0,
    blocked: 0,
    all_present_and_matching: true,
    external_only: false,
    merged_into_baseline: true,
    counts_as_m4_acceptance: true,
    acceptance_scope: "merged_reference_integrity_only",
  });
  assert.equal(externalReferenceExitCode(report), 0);
  assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 0);
});

test("present committed reference verifies only when the commit is an ancestor of HEAD", () => {
  const root = tempDir();
  const fixture = createFakeExternalWorktree({ root });
  const manifest = externalManifest({
    mergedCommitSha: fixture.mergedCommitSha,
    expectedSha256: fixture.actualSha256,
  });
  const report = evaluateExternalReferences({
    manifest,
    repoRoot: root,
    now: "2026-01-01T00:00:00.000Z",
  });
  assert.equal(report.schema, REFERENCE_REPORT_SCHEMA);
  assert.deepEqual(report.validation_errors, []);
  const [ref] = report.references;
  assert.equal(ref.status, "merged_verified");
  assert.equal(ref.availability, "baseline/merged");
  assert.equal(ref.head_commit_sha, fixture.mergedCommitSha);
  assert.equal(ref.commit_exists, true);
  assert.equal(ref.commit_is_ancestor, true);
  assert.equal(ref.commit_hash_matches, true);
  assert.equal(ref.head_blob_matches, true);
  assert.equal(ref.working_tree_clean, true);
  assert.equal(ref.hash_matches, true);
  assert.equal(ref.fields_match, true);
  assert.equal(ref.verified, true);
  assert.equal(ref.external_only, false);
  assert.equal(ref.merged_into_baseline, true);
  assert.equal(ref.counts_as_m4_acceptance, true);
  assert.equal(ref.blocked, false);
  assert.match(ref.reason, /merged into the baseline/);
  assert.deepEqual(report.summary, {
    total: 1,
    verified: 1,
    missing: 0,
    mismatched: 0,
    blocked: 0,
    all_present_and_matching: true,
    external_only: false,
    merged_into_baseline: true,
    counts_as_m4_acceptance: true,
    acceptance_scope: "merged_reference_integrity_only",
  });
  assert.equal(externalReferenceExitCode(report), 0);
  assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 0);
});

test("committed reference from a non-ancestor branch fails closed", () => {
  const root = tempDir();
  const fixture = createFakeExternalWorktree({ root });
  fixture.git(["checkout", "--quiet", "-b", "unmerged-reference"]);
  fs.appendFileSync(fixture.docPath, "unmerged commit change\n", "utf8");
  fixture.git(["add", "docs/EXTERNAL.md"]);
  fixture.git(["commit", "--quiet", "-m", "change unmerged reference"]);
  const unmergedCommitSha = fixture.git(["rev-parse", "HEAD"]);
  const unmergedSha256 = crypto
    .createHash("sha256")
    .update(fs.readFileSync(fixture.docPath))
    .digest("hex");
  fixture.git(["checkout", "--quiet", fixture.initialBranch]);

  const manifest = externalManifest({
    mergedCommitSha: unmergedCommitSha,
    expectedSha256: unmergedSha256,
  });
  const report = evaluateExternalReferences({ manifest, repoRoot: root });
  const [ref] = report.references;
  assert.equal(ref.commit_exists, true);
  assert.equal(ref.commit_is_ancestor, false);
  assert.equal(ref.commit_hash_matches, true);
  assert.equal(ref.head_blob_matches, false);
  assert.equal(ref.status, "merged_commit_unverified");
  assert.equal(ref.verified, false);
  assert.equal(ref.blocked, true);
  assert.equal(ref.merged_into_baseline, false);
  assert.equal(ref.counts_as_m4_acceptance, false);
  assert.match(ref.reason, /not an ancestor of HEAD/);
  assert.equal(report.summary.mismatched, 1);
  assert.equal(externalReferenceExitCode(report), 1);
  assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 1);
});

test("missing merged reference fails closed in every mode", () => {
  const root = tempDir();
  const manifest = externalManifest({
    mergedCommitSha: "b".repeat(40),
    expectedSha256: "b".repeat(64),
  });
  const report = evaluateExternalReferences({ manifest, repoRoot: root });
  const [ref] = report.references;
  assert.equal(ref.status, "merged_missing");
  assert.equal(ref.availability, "baseline/merged");
  assert.equal(ref.verified, false);
  assert.equal(ref.external_only, false);
  assert.equal(ref.merged_into_baseline, false);
  assert.equal(ref.counts_as_m4_acceptance, false);
  assert.equal(ref.blocked, true);
  assert.match(ref.reason, /missing/);
  assert.equal(report.summary.missing, 1);
  assert.equal(report.summary.verified, 0);
  assert.equal(report.summary.blocked, 1);
  assert.equal(externalReferenceExitCode(report), 1);
  assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 1);
});

test("merged reference hash, required field, commit and working-tree drift fail closed", () => {
  const scenarios = [
    {
      name: "hash mismatch",
      mutateManifest: (manifest) => ({ ...manifest, expected_sha256: "0".repeat(64) }),
      assertRef: (ref) => assert.equal(ref.hash_matches, false),
    },
    {
      name: "missing required field",
      mutateManifest: (manifest) => ({ ...manifest, required_fields: ["MISSING_FIELD"] }),
      assertRef: (ref) => {
        assert.equal(ref.fields_match, false);
        assert.deepEqual(ref.missing_fields, ["MISSING_FIELD"]);
      },
    },
    {
      name: "merged commit mismatch",
      mutateManifest: (manifest) => ({ ...manifest, merged_commit_sha: "f".repeat(40) }),
      assertRef: (ref) => {
        assert.equal(ref.commit_exists, false);
        assert.equal(ref.commit_is_ancestor, false);
      },
    },
  ];

  for (const scenario of scenarios) {
    const root = tempDir();
    const fixture = createFakeExternalWorktree({ root });
    const base = externalManifest({
      mergedCommitSha: fixture.mergedCommitSha,
      expectedSha256: fixture.actualSha256,
    }).references[0];
    const manifest = {
      schema: REFERENCE_SCHEMA,
      references: [scenario.mutateManifest(base)],
    };
    const report = evaluateExternalReferences({ manifest, repoRoot: root });
    const [ref] = report.references;
    assert.equal(
      ref.status,
      scenario.name === "merged commit mismatch" ? "merged_commit_unverified" : "merged_mismatch",
      scenario.name,
    );
    assert.equal(ref.availability, "baseline/merged", scenario.name);
    assert.equal(ref.verified, false, scenario.name);
    assert.equal(ref.blocked, true, scenario.name);
    assert.equal(
      ref.merged_into_baseline,
      false,
      scenario.name,
    );
    assert.equal(ref.counts_as_m4_acceptance, false, scenario.name);
    scenario.assertRef(ref);
    assert.equal(report.summary.mismatched, 1, scenario.name);
    assert.equal(externalReferenceExitCode(report), 1, scenario.name);
    assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 1, scenario.name);
  }

  const root = tempDir();
  const fixture = createFakeExternalWorktree({ root });
  fs.appendFileSync(fixture.docPath, "unexpected working tree drift\n", "utf8");
  const manifest = externalManifest({
    mergedCommitSha: fixture.mergedCommitSha,
    expectedSha256: fixture.actualSha256,
  });
  const report = evaluateExternalReferences({ manifest, repoRoot: root });
  const [ref] = report.references;
  assert.equal(ref.status, "merged_mismatch");
  assert.equal(ref.commit_hash_matches, true);
  assert.equal(ref.head_blob_matches, true);
  assert.equal(ref.hash_matches, false);
  assert.equal(ref.verified, false);
  assert.equal(ref.counts_as_m4_acceptance, false);
  assert.equal(ref.blocked, true);
  assert.match(ref.reason, /working tree file is dirty against HEAD/);
  assert.equal(externalReferenceExitCode(report), 1);
});

test("merged reference accepts an auto-CRLF working tree when the committed LF blob matches", () => {
  const root = tempDir();
  const lfContent = "L0 L1 L2 L3 Safety Orb 46pt alpha beta\n";
  const fixture = createFakeExternalWorktree({ root, content: lfContent });
  const manifest = externalManifest({
    mergedCommitSha: fixture.mergedCommitSha,
    expectedSha256: fixture.actualSha256,
  });
  fs.writeFileSync(fixture.docPath, lfContent.replace(/\n/g, "\r\n"), "utf8");
  const report = evaluateExternalReferences({ manifest, repoRoot: root });
  const [ref] = report.references;
  assert.equal(ref.status, "merged_verified");
  assert.equal(ref.head_blob_matches, true);
  assert.equal(ref.working_tree_hash_matches, true);
  assert.equal(ref.verified, true);
  assert.equal(externalReferenceExitCode(report), 0);
});

test("invalid external reference manifests return validation errors with exit code 2", () => {
  assert.ok(validateReferences(null).length > 0);
  assert.ok(validateReferences({ schema: "wrong", references: [] }).length >= 2);

  const valid = externalManifest({
    mergedCommitSha: "d".repeat(40),
    expectedSha256: "c".repeat(64),
  });
  const duplicate = structuredClone(valid);
  duplicate.references.push(structuredClone(valid.references[0]));
  assert.ok(validateReferences(duplicate).some((error) => error.includes("external-reference")));

  const badSha = structuredClone(valid);
  badSha.references[0].expected_sha256 = "not-a-sha";
  assert.ok(validateReferences(badSha).some((error) => error.includes("expected_sha256")));

  const badCommit = structuredClone(valid);
  badCommit.references[0].merged_commit_sha = "not-a-commit";
  assert.ok(validateReferences(badCommit).some((error) => error.includes("merged_commit_sha")));

  const traversal = structuredClone(valid);
  traversal.references[0].path = "../outside.md";
  assert.ok(validateReferences(traversal).some((error) => error.includes("path")));

  const report = evaluateExternalReferences({ manifest: duplicate });
  assert.equal(report.references.length, 0);
  assert.ok(report.validation_errors.length > 0);
  assert.equal(report.summary.blocked, 0);
  assert.equal(externalReferenceExitCode(report), 2);
});

test("loopback runner parses strict CLI arguments and never invents success", () => {
  const parsed = parseLoopbackArgs([
    "--host",
    "host.exe",
    "--viewer",
    "viewer.exe",
    "--frames",
    "5",
    "--timeout-ms",
    "12000",
    "--out",
    "evidence.json",
  ]);
  assert.equal(parsed.frames, 5);
  assert.equal(parsed.timeoutMs, 12000);
  assert.equal(parsed.out, "evidence.json");
  assert.throws(() => parseLoopbackArgs(["--frames", "0"]), /正整数/);
  assert.throws(() => parseLoopbackArgs(["--frames", "1"]), /必须提供/);

  const completeLog = [
    "received MoQ relay video frame frame_id=1 bytes=100",
    "received P2P FEC video frame frame_id=2 bytes=100",
    "received P2P FEC video frame frame_id=3 bytes=100",
    "received lossless RGB StillRefinementFrame base_frame_id=3",
    "E2E Route A2 verification completed successfully frames_received=3",
  ].join("\n");
  const hostLog = [
    "sent synthetic demo frame frame_id=1 mode=RelayCancellableStream",
    "sent synthetic demo frame frame_id=2 mode=P2pDatagramFec",
    "sent synthetic demo frame frame_id=3 mode=P2pDatagramFec",
  ].join("\n");
  const passed = evaluateLoopbackResult({
    exitCodes: { viewer_print_id: 0, viewer: 0, host: 0 },
    expectedFrames: 3,
    viewerLog: completeLog,
    hostLog,
  });
  assert.equal(passed.status, "pass");
  assert.deepEqual(passed.frames, {
    sent: 3,
    received: 3,
    received_p2p_fec: 2,
    received_relay_cancellable: 1,
    still_refinement_received: true,
  });
  assert.equal(passed.frame_chain_passed, true);

  const failed = evaluateLoopbackResult({
    exitCodes: { viewer_print_id: 0, viewer: 0, host: 0 },
    expectedFrames: 4,
    viewerLog: completeLog,
    hostLog,
  });
  assert.equal(failed.status, "fail");
  assert.equal(failed.frame_chain_passed, false);
  assert.equal(countMatches(completeLog, /received (?:P2P FEC|MoQ relay) video frame/g), 3);
});

test("loopback log sanitizer keeps whitelisted frame evidence and redacts endpoints", () => {
  const raw = [
    "aether-host ready endpoint_id=abcdef0123456789abcdef0123456789 direct_addr=198.51.100.10:4444",
    "received MoQ relay video frame frame_id=1 bytes=6500",
    "arrived at http://198.51.100.10:12345?endpoint_id=abcdef0123456789abcdef0123456789",
    "unrelated line without a whitelisted marker",
  ].join("\n");
  const lines = sanitizeLog(raw);
  assert.equal(lines.length, 2);
  assert.match(lines[0], /endpoint_id=<redacted>/);
  assert.match(lines[0], /direct_addrs?=<redacted>/);
  assert.doesNotMatch(lines.join("\n"), /198\.51\.100\.10|abcdef0123456789/);
  assert.match(lines[1], /received MoQ relay video frame/);
});

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function checksumDigests(filePath) {
  const raw = fs.readFileSync(filePath);
  const text = raw.toString("latin1");
  const lf = Buffer.from(text.replace(/\r\n/g, "\n"), "latin1");
  const crlf = Buffer.from(lf.toString("latin1").replace(/\n/g, "\r\n"), "latin1");
  return new Set(
    [raw, lf, crlf].map((bytes) =>
      crypto.createHash("sha256").update(bytes).digest("hex"),
    ),
  );
}

test("repository Maven artifacts for Android SDK 0.8.4 are self-contained and checksum-verified", () => {
  const versionDir = path.join(
    REPO_ROOT,
    "sdk",
    "android",
    "maven",
    "com",
    "aetherdesk",
    "aether-client-sdk",
    "0.8.4",
  );
  const expectedFiles = [
    "aether-client-sdk-0.8.4.aar",
    "aether-client-sdk-0.8.4.pom",
    "aether-client-sdk-0.8.4.module",
    "aether-client-sdk-0.8.4-sources.jar",
  ];
  for (const name of expectedFiles) {
    assert.ok(fs.existsSync(path.join(versionDir, name)), `missing Maven artifact: ${name}`);
  }
  const sums = fs.readFileSync(path.join(versionDir, "SHA256SUMS.txt"), "utf8");
  const checksumMap = new Map(
    sums
      .split(/\r?\n/)
      .filter(Boolean)
      .map((line) => {
        const [hash, file] = line.trim().split(/\s+/);
        return [file, hash];
      }),
  );
  assert.equal(checksumMap.size, expectedFiles.length);
  // SHA256SUMS.txt is frozen by contracts/downstream-consumers.json: the POM
  // line records its CRLF checkout hash while the module line records its LF
  // hash. Compare text artifacts on either canonical line-ending basis so LF
  // (Linux CI) and CRLF (Windows autocrlf) checkouts both verify; binary
  // artifacts must still match raw bytes exactly.
  const textArtifacts = new Set([
    "aether-client-sdk-0.8.4.pom",
    "aether-client-sdk-0.8.4.module",
  ]);
  for (const name of expectedFiles) {
    const filePath = path.join(versionDir, name);
    if (textArtifacts.has(name)) {
      assert.ok(
        checksumDigests(filePath).has(checksumMap.get(name)),
        `${name} does not match recorded SHA-256 ${checksumMap.get(name)}`,
      );
    } else {
      assert.equal(checksumMap.get(name), sha256File(filePath), name);
    }
  }

  const aarPath = path.join(versionDir, "aether-client-sdk-0.8.4.aar");
  const aarBytes = fs.readFileSync(aarPath);
  // ZIP central directory / local file header uses plain ASCII filenames for these entries.
  assert.ok(
    aarBytes.includes(Buffer.from("jni/arm64-v8a/libaether_mobile_ffi.so")),
    "AAR must embed the arm64-v8a mobile FFI library",
  );

  const pom = fs.readFileSync(path.join(versionDir, "aether-client-sdk-0.8.4.pom"), "utf8");
  const moduleText = fs.readFileSync(path.join(versionDir, "aether-client-sdk-0.8.4.module"), "utf8");
  assert.match(pom, /<groupId>com\.aetherdesk<\/groupId>/);
  assert.match(pom, /<artifactId>aether-client-sdk<\/artifactId>/);
  assert.match(pom, /<version>0\.8\.4<\/version>/);
  assert.match(pom, /<packaging>aar<\/packaging>/);
  assert.doesNotMatch(pom, /androidx\.compose/);
  assert.doesNotMatch(moduleText, /androidx\.compose/);
  const module = JSON.parse(moduleText);
  assert.equal(module.component.group, "com.aetherdesk");
  assert.equal(module.component.module, "aether-client-sdk");
  assert.equal(module.component.version, "0.8.4");
  const aarFileRecord = module.variants
    .flatMap((variant) => variant.files || [])
    .find((file) => file.name === "aether-client-sdk-0.8.4.aar");
  assert.ok(aarFileRecord, "Gradle module metadata must list the AAR");
  assert.equal(aarFileRecord.sha256, checksumMap.get("aether-client-sdk-0.8.4.aar"));
  assert.equal(aarFileRecord.size, aarBytes.length);
});
