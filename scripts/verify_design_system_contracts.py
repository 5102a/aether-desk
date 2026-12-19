#!/usr/bin/env python3
"""Design system contract & lockfile verifier for AetherDesk.

Reuses `packages/tokens/scripts/verify-tokens.mjs` directly (zero duplicated token logic),
computes LF-normalized SHA-256 digests across the authoritative token source, OpenDesign
mirrors, `@aetherdesk/tokens` bridge, and `@aetherdesk/ui-shared` contracts, and verifies
them against `contracts/design-system.lock.json`.

Usage:
  python -B scripts/verify_design_system_contracts.py --check [--repo-root <path>] [--lock <path>]
  python -B scripts/verify_design_system_contracts.py --write [--repo-root <path>] [--lock <path>]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import shutil
import subprocess
import sys
from typing import Any

DEFAULT_REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_LOCK_REL = "contracts/design-system.lock.json"
LOCK_SCHEMA_VERSION = 1

AUTHORITATIVE_TOKENS = "design/design-tokens.json"

TRACKED_FILES = (
    "design/design-tokens.json",
    "design/tokens.css",
    "design/DESIGN.md",
    "design/opendesign/aetherdesk-fusion-spatial-bento/design-tokens.json",
    "design/opendesign/aetherdesk-fusion-spatial-bento/tokens.css",
    "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md",
    "design/opendesign/aetherdesk-fusion-spatial-bento/manifest.json",
    "packages/tokens/package.json",
    "packages/tokens/src/index.ts",
    "packages/tokens/src/theme.css",
    "packages/ui-shared/package.json",
    "packages/ui-shared/src/index.ts",
    "packages/ui-shared/src/ai-native.ts",
    "packages/ui-shared/src/cn.ts",
    "packages/ui-shared/src/layout-spec.ts",
    "packages/ui-shared/src/recipes.ts",
)


def read_normalized_bytes(path: pathlib.Path) -> bytes:
    raw = path.read_bytes()
    return raw.replace(b"\r\n", b"\n")


def file_digest(path: pathlib.Path) -> dict[str, Any]:
    data = read_normalized_bytes(path)
    return {
        "sha256": hashlib.sha256(data).hexdigest(),
        "bytes": len(data),
    }


def run_verify_tokens(repo_root: pathlib.Path, errors: list[str]) -> str | None:
    script = repo_root / "packages/tokens/scripts/verify-tokens.mjs"
    if not script.is_file():
        errors.append("missing packages/tokens/scripts/verify-tokens.mjs")
        return None
    node_bin = shutil.which("node")
    if not node_bin:
        errors.append("node runtime not found on PATH (required to run packages/tokens/scripts/verify-tokens.mjs)")
        return None
    proc = subprocess.run(
        [node_bin, str(script)],
        cwd=repo_root,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip().replace("\n", " | ")
        errors.append(f"verify-tokens.mjs failed (exit {proc.returncode}): {detail}")
        return None
    return proc.stdout.strip()


def build_lock(repo_root: pathlib.Path) -> tuple[dict[str, Any], list[str]]:
    errors: list[str] = []
    run_verify_tokens(repo_root, errors)

    files_lock: dict[str, dict[str, Any]] = {}
    for rel in TRACKED_FILES:
        p = repo_root / rel
        if not p.is_file():
            errors.append(f"missing design-system contract file: {rel}")
            continue
        files_lock[rel] = file_digest(p)

    ssot_path = repo_root / AUTHORITATIVE_TOKENS
    meta_summary: dict[str, Any] = {}
    if ssot_path.is_file():
        ssot = json.loads(read_normalized_bytes(ssot_path).decode("utf-8"))
        meta = ssot.get("meta", {})
        weights = meta.get("weights", {})
        icon_lib = meta.get("iconLibrary", {})
        meta_summary = {
            "schemaVersion": ssot.get("schemaVersion"),
            "id": meta.get("id"),
            "legacyAlias": meta.get("legacyAlias"),
            "finalApprovedEditionId": meta.get("finalApprovedEdition", {}).get("id"),
            "iconLibraryName": icon_lib.get("name"),
            "iconLibraryVersion": icon_lib.get("version"),
            "weights": weights,
            "roleDomains": meta.get("roleDomains", []),
            "platforms": meta.get("platforms", []),
        }

        for k, v in weights.items():
            if not isinstance(v, (int, float)) or isinstance(v, bool) or v > 600:
                errors.append(f"forbidden font weight in {AUTHORITATIVE_TOKENS}: {k}={v!r} (max 600)")

        tokens_ts_path = repo_root / "packages/tokens/src/index.ts"
        if tokens_ts_path.is_file():
            ts = read_normalized_bytes(tokens_ts_path).decode("utf-8")
            checks = [
                (f'schemaVersion: "{meta_summary["schemaVersion"]}"', "schemaVersion"),
                (f'id: "{meta_summary["id"]}"', "meta.id"),
                (f'name: "{meta_summary["iconLibraryName"]}"', "iconLibrary.name"),
                (f'version: "{meta_summary["iconLibraryVersion"]}"', "iconLibrary.version"),
            ]
            for needle, label in checks:
                if needle not in ts:
                    errors.append(f"packages/tokens/src/index.ts out of sync with {AUTHORITATIVE_TOKENS} ({label}: {needle})")
            for wk in ("regular", "medium", "semibold"):
                wv = weights.get(wk)
                if f"{wk}: {wv}," not in ts:
                    errors.append(f"packages/tokens/src/index.ts weight mismatch for {wk}: expected {wv}")

        design_md_path = repo_root / "design/DESIGN.md"
        if design_md_path.is_file():
            md = read_normalized_bytes(design_md_path).decode("utf-8")
            for required in (
                "v2.0",
                "Phosphor Icons Regular",
                "assets/icon/aether-desk.svg",
                "@aetherdesk/tokens",
                "@aetherdesk/ui-shared",
            ):
                if required not in md:
                    errors.append(f"design/DESIGN.md missing required reference: {required}")

        manifest_path = repo_root / "design/opendesign/aetherdesk-fusion-spatial-bento/manifest.json"
        if manifest_path.is_file():
            manifest = json.loads(read_normalized_bytes(manifest_path).decode("utf-8"))
            mf = manifest.get("files", {})
            expected_mf = {
                "design": "DESIGN.md",
                "tokens": "tokens.css",
                "designTokens": "design-tokens.json",
            }
            if mf != expected_mf:
                errors.append(f"OpenDesign manifest files mismatch: expected {expected_mf}, got {mf}")

    lock = {
        "schemaVersion": LOCK_SCHEMA_VERSION,
        "authoritativeSource": AUTHORITATIVE_TOKENS,
        "verifierReuse": "packages/tokens/scripts/verify-tokens.mjs",
        "meta": meta_summary,
        "files": files_lock,
    }
    return lock, errors


def compare_locks(expected: dict[str, Any], actual: dict[str, Any]) -> list[str]:
    diffs: list[str] = []
    if expected.get("schemaVersion") != actual.get("schemaVersion"):
        diffs.append(f"~ schemaVersion: {expected.get('schemaVersion')!r} -> {actual.get('schemaVersion')!r}")
    if expected.get("authoritativeSource") != actual.get("authoritativeSource"):
        diffs.append(
            f"~ authoritativeSource: {expected.get('authoritativeSource')!r} -> {actual.get('authoritativeSource')!r}"
        )
    if expected.get("meta") != actual.get("meta"):
        diffs.append(f"~ meta: {expected.get('meta')!r} -> {actual.get('meta')!r}")

    exp_files = expected.get("files", {})
    act_files = actual.get("files", {})
    for rel in sorted(set(exp_files) | set(act_files)):
        if rel not in exp_files:
            diffs.append(f"+ files.{rel}: {act_files[rel]}")
        elif rel not in act_files:
            diffs.append(f"- files.{rel}: {exp_files[rel]}")
        elif exp_files[rel] != act_files[rel]:
            diffs.append(
                f"~ files.{rel}: sha256 {exp_files[rel].get('sha256')} ({exp_files[rel].get('bytes')}B) "
                f"-> {act_files[rel].get('sha256')} ({act_files[rel].get('bytes')}B)"
            )
    return diffs


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="Verify design system matches lockfile (default)")
    mode.add_argument("--write", action="store_true", help="Regenerate lockfile from current repo")
    parser.add_argument("--repo-root", type=pathlib.Path, default=DEFAULT_REPO_ROOT)
    parser.add_argument("--lock", type=pathlib.Path, default=None)
    args = parser.parse_args()

    repo_root = args.repo_root.resolve()
    lock_path = (args.lock or (repo_root / DEFAULT_LOCK_REL)).resolve()

    try:
        current, errors = build_lock(repo_root)
    except (OSError, ValueError, KeyError) as exc:
        print(f"FAIL [verify-design-system-contracts] extraction error: {exc}", file=sys.stderr)
        return 1

    if errors:
        print("FAIL [verify-design-system-contracts] invariant violations:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    if args.write:
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        lock_path.write_text(
            json.dumps(current, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
            newline="\n",
        )
        print(f"WROTE [verify-design-system-contracts] {lock_path}")
        return 0

    if not lock_path.is_file():
        print(f"FAIL [verify-design-system-contracts] missing lockfile: {lock_path}", file=sys.stderr)
        return 1

    expected = json.loads(read_normalized_bytes(lock_path).decode("utf-8"))
    diffs = compare_locks(expected, current)
    if diffs:
        print(
            f"FAIL [verify-design-system-contracts] lock drift detected ({len(diffs)} item(s)):",
            file=sys.stderr,
        )
        for d in diffs:
            print(f"  {d}", file=sys.stderr)
        return 1

    print(
        f"PASS [verify-design-system-contracts] schema={current['meta'].get('schemaVersion')} "
        f"edition={current['meta'].get('finalApprovedEditionId')} "
        f"files={len(current['files'])}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
