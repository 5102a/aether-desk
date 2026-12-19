#!/usr/bin/env node
/**
 * Read-only resolver for cross-worktree references used by OKR-M4.
 *
 * The baseline branch does not contain the AD-02 or M2 documents. This module
 * therefore:
 * - records the source worktree, branch, path and expected SHA-256 explicitly;
 * - validates branch, SHA-256 and required fields when the external worktree
 *   is present;
 * - returns an explicit external/unmerged blocked result when it is absent or
 *   mismatched, and never marks an unmerged reference as verified.
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
export const DEFAULT_REFERENCES_PATH = path.resolve(__dirname, "..", "external-references.json");
export const REFERENCE_SCHEMA = "aetherdesk.e2e-external-references/v1";
export const REFERENCE_REPORT_SCHEMA = "aetherdesk.e2e-external-reference-report/v1";

function nonEmpty(value) {
  return typeof value === "string" && value.trim().length > 0;
}

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

function readGitHeadBranch(repoDir) {
  const result = { branch: "", commit_sha: "", git_dir: "" };
  try {
    const dotGit = path.join(repoDir, ".git");
    if (!fs.existsSync(dotGit)) return result;
    let gitDir = dotGit;
    const stat = fs.statSync(dotGit);
    if (stat.isFile()) {
      const pointer = fs.readFileSync(dotGit, "utf8").trim();
      const match = /^gitdir:\s*(.+)$/i.exec(pointer);
      if (!match) return result;
      gitDir = path.resolve(repoDir, match[1].trim());
    }
    result.git_dir = gitDir;
    const commonDirFile = path.join(gitDir, "commondir");
    const commonDir = fs.existsSync(commonDirFile)
      ? path.resolve(gitDir, fs.readFileSync(commonDirFile, "utf8").trim())
      : null;
    const headFile = path.join(gitDir, "HEAD");
    if (!fs.existsSync(headFile)) return result;
    const head = fs.readFileSync(headFile, "utf8").trim();
    if (/^[0-9a-f]{40}$/i.test(head)) {
      result.commit_sha = head;
      return result;
    }
    if (!head.startsWith("ref:")) return result;
    const ref = head.slice(4).trim();
    result.branch = ref.startsWith("refs/heads/") ? ref.slice("refs/heads/".length) : ref;
    for (const root of [gitDir, commonDir].filter(Boolean)) {
      const refPath = path.join(root, ref);
      if (fs.existsSync(refPath)) {
        const sha = fs.readFileSync(refPath, "utf8").trim();
        if (/^[0-9a-f]{40}$/i.test(sha)) {
          result.commit_sha = sha;
          return result;
        }
      }
      const packed = path.join(root, "packed-refs");
      if (fs.existsSync(packed)) {
        for (const line of fs.readFileSync(packed, "utf8").split(/\r?\n/)) {
          const [sha, name] = line.trim().split(/\s+/);
          if (name === ref && /^[0-9a-f]{40}$/i.test(sha ?? "")) {
            result.commit_sha = sha;
            return result;
          }
        }
      }
    }
  } catch {
    // Unreadable git metadata is reported as missing fields, never as verified.
  }
  return result;
}

export function loadReferences(filePath = DEFAULT_REFERENCES_PATH) {
  const absolute = path.resolve(filePath);
  return JSON.parse(fs.readFileSync(absolute, "utf8"));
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
    for (const key of ["owner", "title", "worktree", "branch", "path", "role"]) {
      if (!nonEmpty(ref[key])) errors.push(`${at}.${key} 不能为空`);
    }
    if (!nonEmpty(ref.expected_sha256) || !/^[0-9a-f]{64}$/i.test(ref.expected_sha256)) {
      errors.push(`${at}.expected_sha256 必须是 64 位十六进制 SHA-256`);
    }
    if (!Array.isArray(ref.required_fields) || ref.required_fields.length === 0) {
      errors.push(`${at}.required_fields 必须是非空数组`);
    }
  }
  return errors;
}

function resolveReference(ref, { repoRoot = REPO_ROOT, externalRoot = null } = {}) {
  const root = externalRoot ? path.resolve(externalRoot) : path.resolve(repoRoot, "..");
  const candidatePath = path.resolve(root, ref.worktree, ref.path);
  const gitInfo = readGitHeadBranch(path.resolve(root, ref.worktree));
  const base = {
    id: ref.id,
    owner: ref.owner,
    title: ref.title,
    role: ref.role,
    worktree: ref.worktree,
    expected_branch: ref.branch,
    expected_path: ref.path,
    expected_sha256: ref.expected_sha256.toLowerCase(),
    resolved_path: candidatePath,
    git_dir: gitInfo.git_dir,
    branch: gitInfo.branch,
    commit_sha: gitInfo.commit_sha,
    external_only: true,
    merged_into_baseline: false,
    counts_as_m4_acceptance: false,
    branch_matches: false,
    hash_matches: false,
    fields_match: false,
    actual_sha256: null,
    missing_fields: [],
  };

  if (!fs.existsSync(candidatePath) || !fs.statSync(candidatePath).isFile()) {
    return {
      ...base,
      status: "external_unmerged_missing",
      availability: "external/unmerged",
      verified: false,
      blocked: true,
      reason: `external/unmerged reference missing: ${ref.worktree}/${ref.path}`,
    };
  }

  let content;
  try {
    content = fs.readFileSync(candidatePath, "utf8");
  } catch (error) {
    return {
      ...base,
      status: "external_unmerged_unreadable",
      availability: "external/unmerged",
      verified: false,
      blocked: true,
      reason: `external reference unreadable: ${error.message}`,
    };
  }
  const actualSha = sha256File(candidatePath);
  const missingFields = (ref.required_fields || []).filter((field) => !content.includes(field));
  const branchMatches = nonEmpty(gitInfo.branch) && gitInfo.branch === ref.branch;
  const hashMatches = actualSha.toLowerCase() === ref.expected_sha256.toLowerCase();
  const fieldsMatch = missingFields.length === 0;

  // The worktree branch can be checked out on a staged/uncommitted document,
  // so verify the branch when it is readable, but do not require a commit SHA
  // to accept the external document. A missing branch is treated as a
  // mismatch below, not as verified.
  const resolvedBase = {
    ...base,
    branch_matches: branchMatches,
    hash_matches: hashMatches,
    fields_match: fieldsMatch,
  };

  if (branchMatches && hashMatches && fieldsMatch) {
    return {
      ...resolvedBase,
      actual_sha256: actualSha,
      missing_fields: [],
      status: "external_unmerged_present_verified",
      availability: "external/unmerged",
      verified: true,
      blocked: true,
      reason:
        "external/unmerged reference matches expected branch, SHA-256 and required fields, but is not merged into the baseline and does not count as M4 acceptance",
    };
  }

  const issues = [];
  if (!branchMatches) {
    issues.push(`branch mismatch: expected ${ref.branch}, got ${gitInfo.branch || "<unknown>"}`);
  }
  if (!hashMatches) {
    issues.push(`sha256 mismatch: expected ${ref.expected_sha256}, got ${actualSha}`);
  }
  if (!fieldsMatch) issues.push(`missing fields: ${missingFields.join(", ")}`);
  return {
    ...resolvedBase,
    actual_sha256: actualSha,
    missing_fields: missingFields,
    status: "external_unmerged_mismatch",
    availability: "external/unmerged",
    verified: false,
    blocked: true,
    reason: `external/unmerged reference mismatch: ${issues.join("; ")}`,
  };
}

export function evaluateExternalReferences({
  manifest,
  repoRoot = REPO_ROOT,
  externalRoot = null,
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
        external_only: true,
        merged_into_baseline: false,
        counts_as_m4_acceptance: false,
        acceptance_scope: "baseline_matrix_and_static_audit_only",
      },
    };
  }
  const references = data.references.map((ref) =>
    resolveReference(ref, { repoRoot, externalRoot }),
  );
  const verified = references.filter((ref) => ref.verified).length;
  const missing = references.filter((ref) => ref.status === "external_unmerged_missing").length;
  const mismatched = references.filter(
    (ref) =>
      ref.status === "external_unmerged_mismatch" ||
      ref.status === "external_unmerged_unreadable",
  ).length;
  const blocked = references.filter((ref) => ref.blocked).length;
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
      all_present_and_matching: verified === references.length,
      external_only: true,
      merged_into_baseline: false,
      counts_as_m4_acceptance: false,
      acceptance_scope: "baseline_matrix_and_static_audit_only",
    },
  };
}

export function externalReferenceExitCode(report, { allowUnmerged = false } = {}) {
  if (report.validation_errors?.length) return 2;
  const summary = report.summary || {};
  if ((summary.missing ?? 0) > 0 || (summary.mismatched ?? 0) > 0) return 1;
  if (!allowUnmerged && (summary.blocked ?? 0) > 0) return 1;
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
    else if (token === "--allow-unmerged") args.allowUnmerged = true;
    else if (token === "--strict") args.allowUnmerged = false;
    else if (token === "--references" || token === "--out") {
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
      "Usage: node scripts/e2e/check-external-refs.mjs [--references <path>] [--out <path>] [--json] [--allow-unmerged]\n",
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
  return externalReferenceExitCode(report, { allowUnmerged: args.allowUnmerged });
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(__filename)) {
  process.exitCode = runExternalReferenceCli();
}
