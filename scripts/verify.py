#!/usr/bin/env python3
"""Zero-argument local fast-path verification entrypoint for AetherDesk.

Runs:
  1. cargo fmt --all -- --check
  2. cargo clippy --workspace --all-targets -- -D warnings
  3. cargo test --workspace --locked
  4. Static boundary anti-bypass & sensitive-pattern hygiene scan
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent

# RFC 5737 documentation IPv4 prefixes allowed in tests/examples.
RFC5737_PREFIXES = ("192.0.2.", "198.51.100.", "203.0.113.")

TEXT_EXTENSIONS = {
    ".rs",
    ".toml",
    ".yml",
    ".yaml",
    ".json",
    ".md",
    ".ps1",
    ".sh",
    ".py",
    ".kt",
    ".kts",
    ".swift",
    ".html",
    ".css",
    ".txt",
    ".iss",
}

PRIVATE_KEY_RE = re.compile(
    r"-----BEGIN (?:RSA |EC |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"
)
LIVE_SECRET_RE = re.compile(r"\b(?:ghp_[A-Za-z0-9]{36}|AKIA[0-9A-Z]{16})\b")
SSLIP_URL_RE = re.compile(
    r"https?://[^\s\"'`>]*?(\d{1,3}[.-]\d{1,3}[.-]\d{1,3}[.-]\d{1,3})\.(?:sslip|nip)\.io",
    re.IGNORECASE,
)
HOME_PATH_RE = re.compile(
    r"(?:[A-Za-z]:\\Users\\|/Users/|/home/)[A-Za-z0-9._-]+"
)
APP_CONFIG_RE = re.compile(r"app-config\.json")
KEY_FILE_RE = re.compile(r"(?:device\.key|cli\.key)")
FS_OP_RE = re.compile(r"\b(?:std::fs|fs::|File::|OpenOptions|write\(|read_to_string\()")


def run_step(label: str, cmd: list[str]) -> None:
    print(f"==> [{label}] {' '.join(cmd)}", flush=True)
    proc = subprocess.run(cmd, cwd=REPO_ROOT)
    if proc.returncode != 0:
        print(f"FAIL [{label}] exited with code {proc.returncode}", file=sys.stderr)
        sys.exit(proc.returncode)
    print(f"PASS [{label}]", flush=True)


def list_tracked_files() -> list[pathlib.Path]:
    proc = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=REPO_ROOT,
        capture_output=True,
        check=True,
    )
    out = proc.stdout.decode("utf-8", errors="replace")
    files: list[pathlib.Path] = []
    for rel in out.split("\0"):
        if not rel:
            continue
        p = REPO_ROOT / rel
        if p.is_file():
            files.append(p)
    return files


def strip_cfg_test_tail(text: str) -> str:
    idx = text.find("#[cfg(test)]")
    return text if idx == -1 else text[:idx]


SKILL_MANIFEST = ".harness/skills.json"
SKILL_NAMES = {
    "session-coordinator",
    "engineering-controls-auditor",
    "quality-assurance-coordinator",
    "skill-evaluator",
}


def unique_object(pairs: list[tuple[str, object]]) -> dict:
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON key")
    return obj


def check_skill_manifest(tracked: list[pathlib.Path]) -> None:
    # Pin both entry points. Never open or execute paths supplied by the manifest.
    for name in (SKILL_MANIFEST, "AGENTS.md", "scripts/verify.py"):
        path = REPO_ROOT / name
        if path not in tracked or path.resolve(strict=True) != path:
            raise ValueError(f"expected a tracked file without redirection: {name}")

    data = json.loads(
        (REPO_ROOT / SKILL_MANIFEST).read_text(encoding="utf-8"),
        object_pairs_hook=unique_object,
    )
    if not isinstance(data, dict) or set(data) != {"schema", "skills", "guide", "check"}:
        raise ValueError("expected schema, skills, guide and check")
    if type(data["schema"]) is not int or data["schema"] != 1:
        raise ValueError("expected schema 1")
    skills = data["skills"]
    if not isinstance(skills, dict) or set(skills) != SKILL_NAMES:
        raise ValueError("expected exactly: " + ", ".join(sorted(SKILL_NAMES)))
    for name, digest in skills.items():
        if not isinstance(digest, str) or not re.fullmatch(r"[a-f0-9]{64}", digest):
            raise ValueError(f"{name} requires a lowercase SHA-256 digest")
    if data["guide"] != "AGENTS.md" or data["check"] != "scripts/verify.py":
        raise ValueError("expected guide AGENTS.md and check scripts/verify.py")
    guide = (REPO_ROOT / "AGENTS.md").read_text(encoding="utf-8")
    if not re.search(r"(?<!!)\[[^\]\n]+\]\(\.harness/skills\.json\)", guide):
        raise ValueError("AGENTS.md must link to the skill manifest")


def run_static_guards() -> None:
    print("==> [static-guards] Checking black-box boundaries & sensitive patterns", flush=True)
    violations: list[str] = []

    tracked = list_tracked_files()
    try:
        check_skill_manifest(tracked)
    except (OSError, ValueError, RuntimeError) as exc:
        violations.append(f"{SKILL_MANIFEST}: {exc}")

    for path in tracked:
        rel = path.relative_to(REPO_ROOT).as_posix()

        # Skip self-inspection of pattern definitions in verify.py / meta_gate.py
        if rel in {"scripts/verify.py", "scripts/meta_gate.py"}:
            continue

        if path.suffix.lower() not in TEXT_EXTENSIONS:
            continue

        try:
            content = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue

        # 1. Black-box boundary guard: apps/desktop-tauri/src/ must not directly read/write
        #    app-config.json, device.key, or cli.key outside aether_core::app_config.
        if rel.startswith(("apps/desktop-tauri/src/", "apps/aether-desk/src/")) and rel.endswith(".rs"):
            prod_code = strip_cfg_test_tail(content)
            for lineno, line in enumerate(prod_code.splitlines(), start=1):
                stripped = line.lstrip()
                if stripped.startswith("//"):
                    continue
                if APP_CONFIG_RE.search(line):
                    violations.append(
                        f"{rel}:{lineno}: black-box shell directly references app-config.json (use aether_core::app_config)"
                    )
                if KEY_FILE_RE.search(line) and FS_OP_RE.search(line):
                    violations.append(
                        f"{rel}:{lineno}: black-box shell performs direct filesystem access on key file (use aether_core::app_config)"
                    )
                if "app-config" in line and FS_OP_RE.search(line):
                    violations.append(
                        f"{rel}:{lineno}: black-box shell performs direct filesystem access on app-config"
                    )

        # 2. Private key & live token check across all tracked text files
        for lineno, line in enumerate(content.splitlines(), start=1):
            if PRIVATE_KEY_RE.search(line):
                violations.append(f"{rel}:{lineno}: embedded private key material detected")
            if LIVE_SECRET_RE.search(line):
                violations.append(f"{rel}:{lineno}: live cloud/VCS token pattern detected")

            # 3. Hardcoded non-RFC-5737 sslip.io / nip.io relay URLs
            for match in SSLIP_URL_RE.finditer(line):
                ip_dotted = match.group(1).replace("-", ".")
                if not ip_dotted.startswith(RFC5737_PREFIXES):
                    violations.append(
                        f"{rel}:{lineno}: hardcoded non-RFC5737 dynamic-DNS relay URL ({match.group(0)})"
                    )

        # 4. Personal absolute home paths outside Rust #[cfg(test)] blocks
        check_text = strip_cfg_test_tail(content) if rel.endswith(".rs") else content
        for lineno, line in enumerate(check_text.splitlines(), start=1):
            if HOME_PATH_RE.search(line):
                # Allow documented generic placeholders in SECURITY/README/docs if any
                if rel.endswith(".md"):
                    continue
                violations.append(
                    f"{rel}:{lineno}: hardcoded personal user home directory path detected"
                )

    if violations:
        print("FAIL [static-guards] Violations detected:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        sys.exit(1)

    print("PASS [static-guards] 0 violations", flush=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--static-only", action="store_true", help="run only tracked-file guards")
    if parser.parse_args().static_only:
        run_static_guards()
        return 0

    run_step("fmt", ["cargo", "fmt", "--all", "--", "--check"])
    run_step(
        "clippy",
        ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
    )
    run_step("test-locked", ["cargo", "test", "--workspace", "--locked"])
    run_static_guards()
    print("ALL VERIFY CHECKS PASSED.", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
