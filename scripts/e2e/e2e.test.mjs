#!/usr/bin/env node
import assert from "node:assert/strict";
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
  worktree = "external-worktree",
  branch = "5102a/external-worktree",
  relativePath = "docs/EXTERNAL.md",
  content = "L0 L1 L2 L3 Safety Orb 46pt alpha beta\n",
  commitSha = "a".repeat(40),
}) {
  const worktreeDir = path.join(root, worktree);
  const docPath = path.join(worktreeDir, relativePath);
  fs.mkdirSync(path.dirname(docPath), { recursive: true });
  fs.writeFileSync(docPath, content, "utf8");
  const gitDir = path.join(root, ".git-meta", "worktrees", worktree);
  const commonDir = path.join(root, ".git-meta", "common");
  fs.mkdirSync(gitDir, { recursive: true });
  fs.mkdirSync(path.join(commonDir, "refs", "heads"), { recursive: true });
  fs.writeFileSync(path.join(worktreeDir, ".git"), `gitdir: ${gitDir}\n`, "utf8");
  fs.writeFileSync(path.join(gitDir, "commondir"), `${path.relative(gitDir, commonDir)}\n`, "utf8");
  fs.writeFileSync(path.join(gitDir, "HEAD"), `ref: refs/heads/${branch}\n`, "utf8");
  const refPath = path.join(commonDir, "refs", "heads", ...branch.split("/"));
  fs.mkdirSync(path.dirname(refPath), { recursive: true });
  fs.writeFileSync(refPath, `${commitSha}\n`, "utf8");
  return {
    worktreeDir,
    docPath,
    actualSha256: crypto.createHash("sha256").update(fs.readFileSync(docPath)).digest("hex"),
  };
}

function externalManifest({
  worktree = "external-worktree",
  branch = "5102a/external-worktree",
  relativePath = "docs/EXTERNAL.md",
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
        worktree,
        branch,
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
  assert.ok(manifest.references.every((ref) => ref.path && ref.worktree && ref.branch));
  assert.ok(manifest.references.every((ref) => /^[0-9a-f]{64}$/.test(ref.expected_sha256)));
  assert.ok(manifest.references.every((ref) => ref.required_fields.length > 0));
});

test("present external worktree reference is verified but remains unmerged and blocked by default", () => {
  const root = tempDir();
  const fixture = createFakeExternalWorktree({ root });
  const manifest = externalManifest({ expectedSha256: fixture.actualSha256 });
  const report = evaluateExternalReferences({
    manifest,
    externalRoot: root,
    now: "2026-01-01T00:00:00.000Z",
  });
  assert.equal(report.schema, REFERENCE_REPORT_SCHEMA);
  assert.deepEqual(report.validation_errors, []);
  const [ref] = report.references;
  assert.equal(ref.status, "external_unmerged_present_verified");
  assert.equal(ref.availability, "external/unmerged");
  assert.equal(ref.branch, "5102a/external-worktree");
  assert.equal(ref.commit_sha, "a".repeat(40));
  assert.equal(ref.branch_matches, true);
  assert.equal(ref.hash_matches, true);
  assert.equal(ref.fields_match, true);
  assert.equal(ref.verified, true);
  assert.equal(ref.external_only, true);
  assert.equal(ref.merged_into_baseline, false);
  assert.equal(ref.counts_as_m4_acceptance, false);
  assert.equal(ref.blocked, true);
  assert.match(ref.reason, /not merged into the baseline/);
  assert.deepEqual(report.summary, {
    total: 1,
    verified: 1,
    missing: 0,
    mismatched: 0,
    blocked: 1,
    all_present_and_matching: true,
    external_only: true,
    merged_into_baseline: false,
    counts_as_m4_acceptance: false,
    acceptance_scope: "baseline_matrix_and_static_audit_only",
  });
  assert.equal(externalReferenceExitCode(report), 1);
  assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 0);
});

test("missing external worktree reference stays explicitly blocked in every mode", () => {
  const root = tempDir();
  const manifest = externalManifest({ expectedSha256: "b".repeat(64) });
  const report = evaluateExternalReferences({ manifest, externalRoot: root });
  const [ref] = report.references;
  assert.equal(ref.status, "external_unmerged_missing");
  assert.equal(ref.availability, "external/unmerged");
  assert.equal(ref.verified, false);
  assert.equal(ref.external_only, true);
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

test("external reference hash, required field and branch mismatches fail closed", () => {
  const scenarios = [
    {
      name: "hash mismatch",
      mutateManifest: (manifest) => ({ ...manifest, expected_sha256: "0".repeat(64) }),
      assertRef: (ref) => assert.equal(ref.hash_matches, false),
    },
    {
      name: "missing required field",
      mutateManifest: (manifest) => ({
        ...manifest,
        required_fields: [...manifest.required_fields, "MISSING_FIELD"],
      }),
      assertRef: (ref) => {
        assert.equal(ref.fields_match, false);
        assert.deepEqual(ref.missing_fields, ["MISSING_FIELD"]);
      },
    },
    {
      name: "branch mismatch",
      mutateManifest: (manifest) => ({ ...manifest, branch: "5102a/other-branch" }),
      assertRef: (ref) => assert.equal(ref.branch_matches, false),
    },
  ];

  for (const scenario of scenarios) {
    const root = tempDir();
    const fixture = createFakeExternalWorktree({ root });
    const base = externalManifest({ expectedSha256: fixture.actualSha256 }).references[0];
    const manifest = {
      schema: REFERENCE_SCHEMA,
      references: [scenario.mutateManifest(base)],
    };
    const report = evaluateExternalReferences({ manifest, externalRoot: root });
    const [ref] = report.references;
    assert.equal(ref.status, "external_unmerged_mismatch", scenario.name);
    assert.equal(ref.availability, "external/unmerged", scenario.name);
    assert.equal(ref.verified, false, scenario.name);
    assert.equal(ref.blocked, true, scenario.name);
    assert.equal(ref.merged_into_baseline, false, scenario.name);
    assert.equal(ref.counts_as_m4_acceptance, false, scenario.name);
    scenario.assertRef(ref);
    assert.equal(report.summary.mismatched, 1, scenario.name);
    assert.equal(externalReferenceExitCode(report), 1, scenario.name);
    assert.equal(externalReferenceExitCode(report, { allowUnmerged: true }), 1, scenario.name);
  }
});

test("invalid external reference manifests return validation errors with exit code 2", () => {
  assert.ok(validateReferences(null).length > 0);
  assert.ok(validateReferences({ schema: "wrong", references: [] }).length >= 2);

  const valid = externalManifest({ expectedSha256: "c".repeat(64) });
  const duplicate = structuredClone(valid);
  duplicate.references.push(structuredClone(valid.references[0]));
  assert.ok(validateReferences(duplicate).some((error) => error.includes("external-reference")));

  const badSha = structuredClone(valid);
  badSha.references[0].expected_sha256 = "not-a-sha";
  assert.ok(validateReferences(badSha).some((error) => error.includes("expected_sha256")));

  const report = evaluateExternalReferences({ manifest: duplicate });
  assert.equal(report.references.length, 0);
  assert.ok(report.validation_errors.length > 0);
  assert.equal(report.summary.blocked, 0);
  assert.equal(externalReferenceExitCode(report), 2);
});
