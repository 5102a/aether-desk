"""Deterministic positive and drift-failure tests for scripts/verify_design_system_contracts.py."""

from __future__ import annotations

import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts/verify_design_system_contracts.py"

FIXTURE_FILES = (
    "packages/tokens/scripts/verify-tokens.mjs",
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
    "contracts/design-system.lock.json",
)


def make_fixture(tmp: pathlib.Path) -> pathlib.Path:
    for rel in FIXTURE_FILES:
        src = REPO_ROOT / rel
        dst = tmp / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
    return tmp


def run_verifier(repo_root: pathlib.Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", "-B", str(SCRIPT), "--check", "--repo-root", str(repo_root)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )


class DesignSystemContractGateTests(unittest.TestCase):
    def test_repo_lock_passes(self) -> None:
        proc = run_verifier(REPO_ROOT)
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("PASS [verify-design-system-contracts]", proc.stdout)

    def test_fixture_copy_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_opendesign_mirror_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            mirror = root / "design/opendesign/aetherdesk-fusion-spatial-bento/tokens.css"
            mirror.write_text(mirror.read_text(encoding="utf-8") + "\n/* drift */\n", encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("verify-tokens.mjs failed", proc.stderr)

    def test_ui_shared_hash_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            recipes = root / "packages/ui-shared/src/recipes.ts"
            recipes.write_text(recipes.read_text(encoding="utf-8") + "\n// simulated drift\n", encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("packages/ui-shared/src/recipes.ts", proc.stderr)

    def test_tokens_ts_weight_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            index_ts = root / "packages/tokens/src/index.ts"
            index_ts.write_text(
                index_ts.read_text(encoding="utf-8").replace("semibold: 600,", "semibold: 700,"),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("weight mismatch", proc.stderr)

    def test_forbidden_weight_over_600_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            for rel in (
                "design/design-tokens.json",
                "design/opendesign/aetherdesk-fusion-spatial-bento/design-tokens.json",
            ):
                p = root / rel
                data = json.loads(p.read_text(encoding="utf-8"))
                data["meta"]["weights"]["bold"] = 700
                p.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("700", proc.stderr)

    def test_missing_lockfile_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            (root / "contracts/design-system.lock.json").unlink()
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("missing lockfile", proc.stderr)

    def test_manifest_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            manifest = root / "design/opendesign/aetherdesk-fusion-spatial-bento/manifest.json"
            data = json.loads(manifest.read_text(encoding="utf-8"))
            data["files"]["tokens"] = "wrong.css"
            manifest.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("OpenDesign manifest files mismatch", proc.stderr)


if __name__ == "__main__":
    unittest.main()
