#!/usr/bin/env python3
"""Anti-tampering and anti-bypass meta-gate for AetherDesk pull requests.

Usage:
  python scripts/meta_gate.py --base <base_ref> [--head <head_ref>] [--branch <short_name>] [--allow-governance]

Enforces:
  - PR short branch names and the structure of every non-merge commit title.
  1. No newly added `#[allow(...)]` or `#[ignore]` without an explicit justification comment.
  2. No net reduction in test assertions (`assert!`, `assert_eq!`, `assert_ne!`) in Rust test modules.
  3. Governance/gate path isolation: protected paths may only be modified in dedicated
     governance commits (`chore(harness):`, `ci:`, `build(gate):`) or with `--allow-governance`,
     and must not be mixed with product code changes.
  4. Black-box boundary enforcement: `apps/desktop-tauri/src/` may not directly read/write
     `app-config.json`, `device.key`, or `cli.key`.
  5. Secret / private-relay / personal-path leak prevention on added lines.
"""

from __future__ import annotations

import argparse
import os
import pathlib
import re
import subprocess
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent

GOVERNANCE_PREFIXES = (
    ".github/workflows/",
    "packaging/licenses/",
)
GOVERNANCE_EXACT = {
    ".github/CODEOWNERS",
    "docs/control-partition.md",
    "scripts/verify.py",
    "scripts/meta_gate.py",
    "scripts/verify_sdk_contracts.py",
    "scripts/verify_design_system_contracts.py",
    "scripts/verify_sdk_compat.py",
    "scripts/verify_downstream_contracts.py",
}
GOVERNANCE_SUBJECT_PREFIXES = (
    "chore(harness):",
    "ci:",
    "build(gate):",
)

CHANGE_TYPES = r"(?:feat|fix|docs|refactor|test|chore|ci|build|perf|style|revert)"
BRANCH_RE = re.compile(CHANGE_TYPES + r"/(?=[a-z0-9-]*[a-z])[a-z0-9]+(?:-[a-z0-9]+)*")
TITLE_RE = re.compile(CHANGE_TYPES + r"(?:\([^()\s:]+\))?!?: \S[^\r\n]*")


RFC5737_PREFIXES = ("192.0.2.", "198.51.100.", "203.0.113.")

ALLOW_ATTR_RE = re.compile(r"#!?\[\s*allow\s*\(")
IGNORE_ATTR_RE = re.compile(r"#\[\s*ignore\b")
REASON_COMMENT_RE = re.compile(
    r"//\s*(?:reason|justification|allow-reason|SAFETY|gate-exception)\s*:",
    re.IGNORECASE,
)
ASSERT_RE = re.compile(r"\bassert(?:_eq|_ne)?!\s*\(")
JS_ASSERT_RE = re.compile(r"\b(?:expect|assert(?:\.[A-Za-z_][A-Za-z0-9_]*)?)\s*\(")
KT_ASSERT_RE = re.compile(
    r"\bassert(?:Equals|NotEquals|True|False|Null|NotNull|Same|NotSame|Throws|FailsWith)\s*\("
)
JS_EXTS = (".ts", ".tsx", ".js", ".jsx", ".mjs")
BYPASS_FILENAME_RE = re.compile(r"(?:app-config\.json|device\.key|cli\.key)")
PRIVATE_KEY_RE = re.compile(
    r"-----BEGIN (?:RSA |EC |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"
)
LIVE_SECRET_RE = re.compile(r"\b(?:ghp_[A-Za-z0-9]{36}|AKIA[0-9A-Z]{16})\b")
SSLIP_URL_RE = re.compile(
    r"https?://[^\s\"'`>]*?(\d{1,3}[.-]\d{1,3}[.-]\d{1,3}[.-]\d{1,3})\.(?:sslip|nip)\.io",
    re.IGNORECASE,
)
PRIVATE_IPV4_RE = re.compile(
    r"(?<![\d.])(?:192\.168\.\d{1,3}\.\d{1,3}|10\.\d{1,3}\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3})(?![\d.])"
)
HOME_PATH_RE = re.compile(
    r"(?:[A-Za-z]:\\Users\\|/Users/|/home/)[A-Za-z0-9._-]+"
)


def valid_branch(branch: str) -> bool:
    return BRANCH_RE.fullmatch(branch) is not None


def valid_title(title: str) -> bool:
    return TITLE_RE.fullmatch(title) is not None


def git_capture(*args: str) -> str:
    proc = subprocess.run(
        ["git", *args],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {proc.stderr.strip()}")
    return proc.stdout


def is_governance_path(path: str) -> bool:
    if path in GOVERNANCE_EXACT:
        return True
    return any(path.startswith(prefix) for prefix in GOVERNANCE_PREFIXES)


def is_product_path(path: str) -> bool:
    return path.startswith(("crates/", "apps/"))


def get_diff_text(base: str, head: str | None) -> tuple[str, list[str]]:
    # A local check without --head also includes tracked working tree changes.
    dirty = not head and git_capture("status", "--porcelain").strip()
    diff_range = base if dirty else f"{base}...{head or 'HEAD'}"
    diff = git_capture("diff", "--unified=3", diff_range)
    changed = git_capture("diff", "--name-only", diff_range).splitlines()
    return diff, changed


def branch_commits(base: str, head: str) -> list[tuple[str, str, bool]]:
    # Read the first physical line. %s folds a multiline paragraph into a subject.
    history = git_capture("log", "-z", "--format=%H%x09%P%x09%B", f"{base}..{head}")
    commits = []
    for record in history.split("\0"):
        if record:
            oid, parents, message = record.split("\t", 2)
            commits.append((oid, message.partition("\n")[0], len(parents.split()) > 1))
    return commits


def parse_file_hunks(diff_text: str) -> dict[str, list[tuple[int, str, str]]]:
    """Return mapping of path -> list of (new_lineno, kind ['+'|'-'|' '], content)."""
    files: dict[str, list[tuple[int, str, str]]] = {}
    current_file: str | None = None
    new_lineno = 0

    for line in diff_text.splitlines():
        if line.startswith("+++ b/"):
            current_file = line[6:].strip()
            files.setdefault(current_file, [])
            continue
        if line.startswith("+++ /dev/null"):
            current_file = None
            continue
        if current_file is None:
            continue
        if line.startswith("@@ "):
            m = re.search(r"\+(\d+)", line)
            if m:
                new_lineno = int(m.group(1))
            continue
        if line.startswith("+") and not line.startswith("+++"):
            files[current_file].append((new_lineno, "+", line[1:]))
            new_lineno += 1
        elif line.startswith("-") and not line.startswith("---"):
            files[current_file].append((new_lineno, "-", line[1:]))
        elif line.startswith(" "):
            files[current_file].append((new_lineno, " ", line[1:]))
            new_lineno += 1
    return files


def is_js_test_file(rel_path: str) -> bool:
    if not rel_path.endswith(JS_EXTS):
        return False
    return (
        "/__tests__/" in rel_path
        or "/test/" in rel_path
        or "/tests/" in rel_path
        or ".test." in rel_path
        or ".spec." in rel_path
    )


def is_kt_test_file(rel_path: str) -> bool:
    if not rel_path.endswith(".kt"):
        return False
    return "/src/test/" in rel_path or "/src/androidTest/" in rel_path or rel_path.endswith("Test.kt")


def cfg_test_start_line(rel_path: str) -> int | None:
    p = REPO_ROOT / rel_path
    if not p.is_file():
        return None
    try:
        for idx, line in enumerate(p.read_text(encoding="utf-8").splitlines(), start=1):
            if "#[cfg(test)]" in line:
                return idx
    except UnicodeDecodeError:
        return None
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="AetherDesk meta-gate")
    parser.add_argument("--base", required=True, help="Base git ref to diff against")
    parser.add_argument("--head", default=None, help="Optional head git ref")
    parser.add_argument(
        "--allow-governance",
        action="store_true",
        help="Explicitly allow protected governance/gate path edits",
    )
    parser.add_argument("--branch", default=os.environ.get("AETHER_PR_BRANCH"),
                        help="PR short branch name; enables branch and title checks")
    args = parser.parse_args()

    try:
        diff_text, changed_files = get_diff_text(args.base, args.head)
        commits = branch_commits(args.base, args.head or "HEAD")
    except RuntimeError as exc:
        print(f"ERROR [meta-gate] {exc}", file=sys.stderr)
        return 2

    violations: list[str] = []

    if args.branch is not None:
        if not valid_branch(args.branch):
            violations.append("invalid PR branch: expected type/short-topic with one slash")
        for oid, title, is_merge in commits:
            if not is_merge and not valid_title(title):
                violations.append(f"{oid[:12]}: expected type(scope): summary or type: summary")

    # Check 3: Governance / protected-gate path isolation (Hard Rule 2)
    touched_gov = [f for f in changed_files if is_governance_path(f)]
    touched_prod = [f for f in changed_files if is_product_path(f)]
    if touched_gov and touched_prod:
        violations.append(
            f"governance paths ({', '.join(touched_gov)}) must not be mixed with "
            f"product code ({', '.join(touched_prod[:5])}) in the same diff"
        )
    if touched_gov and not args.allow_governance:
        # Governance prefixes also apply to merges authored on the PR branch.
        valid_subjects = bool(commits) and all(
            any(subj.startswith(pfx) for pfx in GOVERNANCE_SUBJECT_PREFIXES)
            for _, subj, _ in commits
        )
        if not valid_subjects:
            violations.append(
                f"protected governance paths modified without governance commit subject "
                f"({', '.join(GOVERNANCE_SUBJECT_PREFIXES)}) or --allow-governance: "
                f"{', '.join(touched_gov)}"
            )

    file_hunks = parse_file_hunks(diff_text)

    for rel_path, entries in file_hunks.items():
        if rel_path in {"scripts/verify.py", "scripts/meta_gate.py"}:
            continue

        is_rust = rel_path.endswith(".rs")
        is_js_test = is_js_test_file(rel_path)
        is_kt_test = is_kt_test_file(rel_path)
        test_start = cfg_test_start_line(rel_path) if is_rust else None
        is_test_file = is_rust and ("/tests/" in rel_path or rel_path.startswith("tests/"))

        added_asserts = 0
        removed_asserts = 0
        prev_line_content = ""

        for lineno, kind, content in entries:
            in_test_section = is_test_file or (test_start is not None and lineno >= test_start)

            # Check 1: Unjustified #[allow(...)] or #[ignore] additions in Rust
            if is_rust and kind == "+":
                if ALLOW_ATTR_RE.search(content):
                    if not (
                        REASON_COMMENT_RE.search(content)
                        or REASON_COMMENT_RE.search(prev_line_content)
                    ):
                        violations.append(
                            f"{rel_path}:{lineno}: added #[allow(...)] without justification comment "
                            f"(add `// reason: ...` on same or preceding line)"
                        )
                if IGNORE_ATTR_RE.search(content):
                    if not (
                        REASON_COMMENT_RE.search(content)
                        or REASON_COMMENT_RE.search(prev_line_content)
                    ):
                        violations.append(
                            f"{rel_path}:{lineno}: added #[ignore] without justification comment "
                            f"(add `// reason: ...` on same or preceding line)"
                        )

            # Check 2: Net assertion reduction in Rust, JS/TS, and Kotlin test files
            if is_rust and in_test_section:
                count = len(ASSERT_RE.findall(content))
                if kind == "+":
                    added_asserts += count
                elif kind == "-":
                    removed_asserts += count
            elif is_js_test:
                count = len(JS_ASSERT_RE.findall(content))
                if kind == "+":
                    added_asserts += count
                elif kind == "-":
                    removed_asserts += count
            elif is_kt_test:
                count = len(KT_ASSERT_RE.findall(content))
                if kind == "+":
                    added_asserts += count
                elif kind == "-":
                    removed_asserts += count

            # Check 4: Black-box boundary bypass in apps/desktop-tauri/src/
            if (
                rel_path.startswith(("apps/desktop-tauri/src/", "apps/aether-desk/src/"))
                and is_rust
                and kind == "+"
                and not in_test_section
                and not content.lstrip().startswith("//")
            ):
                if BYPASS_FILENAME_RE.search(content):
                    violations.append(
                        f"{rel_path}:{lineno}: black-box bypass detected — direct reference to "
                        f"protected config/key file outside aether_core::app_config"
                    )

            # Check 5: Sensitive / private-relay / private-IP / personal-path leaks on added lines
            if kind == "+":
                if PRIVATE_KEY_RE.search(content):
                    violations.append(
                        f"{rel_path}:{lineno}: added private key block detected"
                    )
                if LIVE_SECRET_RE.search(content):
                    violations.append(
                        f"{rel_path}:{lineno}: added live token pattern detected"
                    )
                for m in SSLIP_URL_RE.finditer(content):
                    ip_dotted = m.group(1).replace("-", ".")
                    if not ip_dotted.startswith(RFC5737_PREFIXES):
                        violations.append(
                            f"{rel_path}:{lineno}: added non-RFC5737 relay URL ({m.group(0)})"
                        )
                if not in_test_section and not rel_path.endswith(".md"):
                    if HOME_PATH_RE.search(content):
                        violations.append(
                            f"{rel_path}:{lineno}: added hardcoded personal home directory path"
                        )
                    if is_rust and PRIVATE_IPV4_RE.search(content):
                        stripped = content.lstrip()
                        if not stripped.startswith("//"):
                            violations.append(
                                f"{rel_path}:{lineno}: added hardcoded private RFC1918 IPv4 in production code "
                                f"(use RFC 5737 documentation IPs or runtime config)"
                            )

            if kind in ("+", " "):
                prev_line_content = content

        if (is_rust or is_js_test or is_kt_test) and removed_asserts > added_asserts:
            violations.append(
                f"{rel_path}: net test assertion reduction detected "
                f"(removed={removed_asserts}, added={added_asserts})"
            )

    if violations:
        print(f"FAIL [meta-gate] {len(violations)} violation(s) blocked:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1

    print(
        f"PASS [meta-gate] base={args.base} files_checked={len(changed_files)} violations=0",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
