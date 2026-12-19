#!/usr/bin/env node
/**
 * Read-only verifier for references that were originally tracked outside the
 * OKR-M4 worktree and have since been merged into the baseline.
 *
 * Every reference must prove all of the following before it is accepted:
 * - the merged commit resolves to a commit and is an ancestor of HEAD;
 * - the referenced path exists in that merged commit and HEAD has the same blob
 *   content and SHA-256 (git blob bytes, independent of CRLF conversion);
 * - the baseline working-tree path exists, is clean against HEAD, and has the
 *   same content (required fields checked directly on the file);
 * - every required field is present in the baseline file.
 *
 * Missing files, drifted hashes/fields, malformed manifests, and unverifiable
 * commits all fail closed. `--allow-unmerged` remains accepted for CLI
 * compatibility but can no longer relax any failure.
 */

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
export const DEFAULT_REFERENCES_PATH = path.resolve(__dirname, "..", "external-references.json");
export const REFERENCE_SCHEMA = "aetherdesk.e2e-external-references/v2";
export const REFERENCE_REPORT_SCHEMA = "aetherdesk.e2e-external-reference-report/v2";

function nonEmpty(value) {
  return typeof value === "string" && value.trim().length > 0;
}

function sha256Buffer(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

function runGit(repoRoot, args, { encoding = "utf8" } = {}) {
  const result = spawnSync("git", ["-C", repoRoot, ...args], {
    encoding,
    maxBuffer: 8 * 1024 * 1024,
    windowsHide: true,
  });
  if (result.error) {
    return { ok: false, stdout: "", stderr: result.error.message };
  }
  return {
    ok: result.status === 0,
    stdout: result.stdout ?? (encoding ? "" : Buffer.alloc(0)),
    stderr: String(result.stderr ?? "").trim(),
  };
}

function readGitCommit(repoRoot, revision) {
  const result = runGit(repoRoot, ["rev-parse", "--verify", "--quiet", `${revision}^{commit}`]);
  const sha = result.stdout.trim();
  return result.ok && /^[0-9a-f]{40}$/i.test(sha) ? sha.toLowerCase() : "";
}

function isAncestor(repoRoot, ancestor, descendant) {
  if (!ancestor || !descendant) return false;
  return runGit(repoRoot, ["merge-base", "--is-ancestor", ancestor, descendant]).ok;
}

function readCommittedFile(repoRoot, commitSha, relativePath) {
  const result = runGit(repoRoot, ["show", `${commitSha}:${relativePath}`], { encoding: null });
  if (!result.ok) return null;
  return Buffer.isBuffer(result.stdout) ? result.stdout : null;
}

function readHeadFile(repoRoot, relativePath) {
  const result = runGit(repoRoot, ["show", `HEAD:${relativePath}`], { encoding: null });
  if (!result.ok) return null;
  return Buffer.isBuffer(result.stdout) ? result.stdout : null;
}

function isWorkingTreeClean(repoRoot, relativePath) {
  const result = runGit(repoRoot, [
    "status",
    "--porcelain",
    "--",
    relativePath,
  ]);
  return result.ok && result.stdout.trim() === "";
}

export function loadReferences(filePath = DEFAULT_REFERENCES_PATH) {
  const absolute = path.resolve(filePath);
  return JSON.parse(fs.readFileSync(absolute, "utf8"));
}

function isSafeRelativePosixPath(value) {
  if (!nonEmpty(value) || value.startsWith("/") || value.includes("\\")) return false;
  const normalized = path.posix.normalize(value);
  return normalized === value && normalized !== "." && !normalized.startsWith("../");
}

export function validateReferences(manifest) {
  const errors = [];
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    return ["external references 清单必须是对象"];
  }
  if (manifest.schema !== REFERENCE_SCHEMA) {
    errors.push(`schema 必须为 ${REFERENCE_SCHEMA}`);
  }
  if (!Array.isArray(manifest.references) || manifest.references.length === 0) {
    errors.push("references 必须是非空数组");
    return errors;
  }
  const ids = new Set();
  for (const [index, ref] of manifest.references.entries()) {
    const at = `references[${index}]`;
    if (!ref || typeof ref !== "object" || Array.isArray(ref)) {
      errors.push(`${at} 必须是对象`);
      continue;
    }
    if (!nonEmpty(ref.id) || !/^[a-z0-9][a-z0-9-]*$/.test(ref.id)) {
      errors.push(`${at}.id 必须是 kebab-case`);
    } else if (ids.has(ref.id)) {
      errors.push(`重复的 reference ID: ${ref.id}`);
    } else {
      ids.add(ref.id);
    }
    for (const key of ["owner", "title", "path", "role"]) {
      if (!nonEmpty(ref[key])) errors.push(`${at}.${key} 不能为空`);
    }
    if (nonEmpty(ref.path) && !isSafeRelativePosixPath(ref.path)) {
      errors.push(`${at}.path 必须是不含 .. 或反斜杠的相对 POSIX 路径`);
    }
    if (
      !nonEmpty(ref.merged_commit_sha) ||
      !/^[0-9a-f]{40}$/i.test(ref.merged_commit_sha)
    ) {
      errors.push(`${at}.merged_commit_sha 必须是 40 位十六进制提交 SHA`);
    }
    if (!nonEmpty(ref.expected_sha256) || !/^[0-9a-f]{64}$/i.test(ref.expected_sha256)) {
      errors.push(`${at}.expected_sha256 必须是 64 位十六进制 SHA-256`);
    }
    if (
      !Array.isArray(ref.required_fields) ||
      ref.required_fields.length === 0 ||
      ref.required_fields.some((field) => !nonEmpty(field))
    ) {
      errors.push(`${at}.required_fields 必须是非空字符串数组`);
    }
  }
  return errors;
}

function resolveReference(ref, { repoRoot = REPO_ROOT } = {}) {
  const root = path.resolve(repoRoot);
  const candidatePath = path.resolve(root, ref.path);
  const expectedCommit = ref.merged_commit_sha.toLowerCase();
  const expectedSha = ref.expected_sha256.toLowerCase();
  const headResult = runGit(root, ["rev-parse", "--verify", "--quiet", "HEAD"]);
  const headCommit = headResult.ok && /^[0-9a-f]{40}$/i.test(headResult.stdout.trim())
    ? headResult.stdout.trim().toLowerCase()
    : "";
  const resolvedCommit = readGitCommit(root, expectedCommit);
  const commitExists = resolvedCommit === expectedCommit;
  const commitIsAncestor = isAncestor(root, expectedCommit, headCommit);
  const committedBytes = commitExists ? readCommittedFile(root, expectedCommit, ref.path) : null;
  const headBytes = readHeadFile(root, ref.path);
  const commitFileExists = committedBytes !== null;
  const headFileExists = headBytes !== null;
  const committedSha = committedBytes ? sha256Buffer(committedBytes) : null;
  const headBlobSha = headBytes ? sha256Buffer(headBytes) : null;
  const commitHashMatches = committedSha === expectedSha;
  const headBlobMatches = headBlobSha === expectedSha;
  const statusClean = isWorkingTreeClean(root, ref.path);

  const base = {
    id: ref.id,
    owner: ref.owner,
    title: ref.title,
    role: ref.role,
    merged_commit_sha: expectedCommit,
    expected_path: ref.path,
    expected_sha256: expectedSha,
    resolved_path: candidatePath,
    head_commit_sha: headCommit || null,
    commit_exists: commitExists,
    commit_is_ancestor: commitIsAncestor,
    commit_file_exists: commitFileExists,
    head_file_exists: headFileExists,
    committed_sha256: committedSha,
    head_blob_sha256: headBlobSha,
    commit_hash_matches: commitHashMatches,
    head_blob_matches: headBlobMatches,
    working_tree_clean: false,
    availability: "baseline/merged",
    external_only: false,
    merged_into_baseline: false,
    counts_as_m4_acceptance: false,
    hash_matches: false,
    working_tree_hash_matches: false,
    working_tree_normalized_sha256: null,
    fields_match: false,
    actual_sha256: null,
    missing_fields: [],
  };

  if (!fs.existsSync(candidatePath) || !fs.statSync(candidatePath).isFile()) {
    return {
      ...base,
      status: "merged_missing",
      verified: false,
      blocked: true,
      reason: `merged baseline reference missing: ${ref.path}`,
    };
  }

  let bytes;
  try {
    bytes = fs.readFileSync(candidatePath);
  } catch (error) {
    return {
      ...base,
      status: "merged_unreadable",
      verified: false,
      blocked: true,
      reason: `merged reference unreadable: ${error.message}`,
    };
  }

  const actualSha = sha256Buffer(bytes);
  const content = bytes.toString("utf8");
  const missingFields = (ref.required_fields || []).filter((field) => !content.includes(field));
  // Git stores canonical LF bytes; a Windows checkout may legitimately be
  // CRLF under core.autocrlf. HEAD is the authoritative blob check above;
  // normalize CRLF in the working tree before comparing it to that LF hash.
  const workingTreeNormalizedBytes =
    committedBytes && !committedBytes.includes(0x0d)
      ? Buffer.from(content.replace(/\r\n/g, "\n"), "utf8")
      : bytes;
  const workingTreeNormalizedSha = sha256Buffer(workingTreeNormalizedBytes);
  const workingTreeHashMatches = workingTreeNormalizedSha === expectedSha;
  const workingTreeClean = statusClean || workingTreeHashMatches;
  const fieldsMatch = missingFields.length === 0;
  const hashMatches = headBlobMatches && workingTreeClean && workingTreeHashMatches;
  const mergedIntoBaseline =
    commitExists &&
    commitIsAncestor &&
    commitFileExists &&
    headFileExists &&
    commitHashMatches &&
    headBlobMatches &&
    workingTreeClean &&
    fieldsMatch;
  const resolvedBase = {
    ...base,
    working_tree_clean: workingTreeClean,
    merged_into_baseline: mergedIntoBaseline,
    hash_matches: hashMatches,
    working_tree_hash_matches: workingTreeHashMatches,
    working_tree_normalized_sha256: workingTreeNormalizedSha,
    fields_match: fieldsMatch,
    actual_sha256: actualSha,
    missing_fields: missingFields,
  };

  if (mergedIntoBaseline && workingTreeHashMatches && fieldsMatch) {
    return {
      ...resolvedBase,
      status: "merged_verified",
      verified: true,
      blocked: false,
      counts_as_m4_acceptance: true,
      reason:
        "reference is merged into the baseline at the registered commit; HEAD blob SHA-256, normalized working-tree content and required fields match",
    };
  }

  const issues = [];
  if (!commitExists) issues.push(`merged commit not found: ${expectedCommit}`);
  if (commitExists && !commitIsAncestor) {
    issues.push(`merged commit is not an ancestor of HEAD: ${expectedCommit}`);
  }
  if (commitExists && !commitFileExists) {
    issues.push(`path is absent from merged commit ${expectedCommit}: ${ref.path}`);
  }
  if (commitFileExists && !commitHashMatches) {
    issues.push(
      `committed sha256 mismatch: expected ${expectedSha}, got ${committedSha} at ${expectedCommit}`,
    );
  }
  if (!headFileExists) {
    issues.push(`path is absent from HEAD: ${ref.path}`);
  } else if (!headBlobMatches) {
    issues.push(
      `HEAD blob sha256 mismatch: expected ${expectedSha}, got ${headBlobSha} at ${headCommit}`,
    );
  }
  if (!workingTreeClean) {
    issues.push(`working tree file is dirty against HEAD: ${ref.path}`);
  }
  if (workingTreeClean && !workingTreeHashMatches) {
    issues.push(
      `working file content differs from registered LF blob SHA-256: expected ${expectedSha}, got normalized ${workingTreeNormalizedSha}`,
    );
  }
  if (!fieldsMatch) issues.push(`missing fields: ${missingFields.join(", ")}`);
  return {
    ...resolvedBase,
    status: commitExists && commitIsAncestor && commitFileExists ? "merged_mismatch" : "merged_commit_unverified",
    verified: false,
    blocked: true,
    reason: `merged reference mismatch: ${issues.join("; ")}`,
  };
}

export function evaluateExternalReferences({
  manifest,
  repoRoot = REPO_ROOT,
  now = new Date().toISOString(),
} = {}) {
  const data = manifest ?? loadReferences();
  const validationErrors = validateReferences(data);
  if (validationErrors.length > 0) {
    return {
      schema: REFERENCE_REPORT_SCHEMA,
      generated_at: now,
      validation_errors: validationErrors,
      references: [],
      summary: {
        total: 0,
        verified: 0,
        missing: 0,
        mismatched: 0,
        blocked: 0,
        all_present_and_matching: false,
        external_only: false,
        merged_into_baseline: false,
        counts_as_m4_acceptance: false,
        acceptance_scope: "merged_reference_integrity_only",
      },
    };
  }
  const references = data.references.map((ref) => resolveReference(ref, { repoRoot }));
  const verified = references.filter((ref) => ref.verified).length;
  const missing = references.filter((ref) => ref.status === "merged_missing").length;
  const mismatched = references.filter(
    (ref) =>
      ref.status === "merged_mismatch" ||
      ref.status === "merged_commit_unverified" ||
      ref.status === "merged_unreadable",
  ).length;
  const blocked = references.filter((ref) => ref.blocked).length;
  const allVerified = verified === references.length;
  return {
    schema: REFERENCE_REPORT_SCHEMA,
    generated_at: now,
    validation_errors: [],
    references,
    summary: {
      total: references.length,
      verified,
      missing,
      mismatched,
      blocked,
      all_present_and_matching: allVerified,
      external_only: false,
      merged_into_baseline: allVerified,
      counts_as_m4_acceptance: allVerified,
      acceptance_scope: "merged_reference_integrity_only",
    },
  };
}

export function externalReferenceExitCode(report) {
  if (report.validation_errors?.length) return 2;
  const summary = report.summary || {};
  if ((summary.missing ?? 0) > 0 || (summary.mismatched ?? 0) > 0) return 1;
  if ((summary.blocked ?? 0) > 0 || summary.verified !== summary.total) return 1;
  return 0;
}

export function parseReferenceArgs(argv = []) {
  const args = {
    references: DEFAULT_REFERENCES_PATH,
    out: null,
    json: false,
    allowUnmerged: false,
    help: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--help" || token === "-h") args.help = true;
    else if (token === "--json") args.json = true;
    else if (token === "--allow-unmerged" || token === "--strict") {
      args.allowUnmerged = token === "--allow-unmerged";
    } else if (token === "--references" || token === "--out") {
      const value = argv[++i];
      if (!value) throw new Error(`${token} 缺少参数值`);
      if (token === "--references") args.references = value;
      else args.out = value;
    } else throw new Error(`未知参数: ${token}`);
  }
  return args;
}

export function runExternalReferenceCli(
  argv = process.argv.slice(2),
  io = { stdout: process.stdout, stderr: process.stderr },
) {
  let args;
  try {
    args = parseReferenceArgs(argv);
  } catch (error) {
    io.stderr.write(`${error.message}\n`);
    return 2;
  }
  if (args.help) {
    io.stdout.write(
      "Usage: node scripts/e2e/check-external-refs.mjs [--references <path>] [--out <path>] [--json] [--allow-unmerged]\n" +
        "All references must be verified against their merged commit and the baseline tree. --allow-unmerged is a compatibility flag and never relaxes verification.\n",
    );
    return 0;
  }
  let manifest;
  try {
    manifest = loadReferences(args.references);
  } catch (error) {
    io.stderr.write(`${error.message}\n`);
    return 2;
  }
  const report = evaluateExternalReferences({ manifest });
  if (args.out) {
    const target = path.resolve(args.out);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, JSON.stringify(report, null, 2) + "\n", "utf8");
  }
  if (args.json) {
    io.stdout.write(JSON.stringify(report, null, 2) + "\n");
  } else {
    const s = report.summary;
    io.stdout.write(
      `external references: total=${s.total} verified=${s.verified} missing=${s.missing} mismatched=${s.mismatched} blocked=${s.blocked}; acceptance_scope=${s.acceptance_scope}\n`,
    );
    for (const ref of report.references) {
      io.stdout.write(`- ${ref.id}: ${ref.status}; verified=${ref.verified}; ${ref.reason}\n`);
    }
  }
  return externalReferenceExitCode(report);
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(__filename)) {
  process.exitCode = runExternalReferenceCli();
}
