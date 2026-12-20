"""Regression tests for meta_gate.py JS/TS/Kotlin assertion-count and verifier protection."""

from __future__ import annotations

import pathlib
import runpy
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
META_GATE = REPO_ROOT / "scripts/meta_gate.py"


class MetaGateContractTests(unittest.TestCase):
    def test_governance_protects_contract_verifiers_only(self) -> None:
        mod = runpy.run_path(str(META_GATE))
        is_gov = mod["is_governance_path"]
        self.assertTrue(is_gov("scripts/verify_sdk_contracts.py"))
        self.assertTrue(is_gov("scripts/verify_design_system_contracts.py"))
        self.assertTrue(is_gov("scripts/verify_sdk_compat.py"))
        self.assertTrue(is_gov("scripts/verify_downstream_contracts.py"))
        # Snapshots must stay updatable alongside product API/token changes.
        self.assertFalse(is_gov("contracts/sdk-contract-snapshot.json"))
        self.assertFalse(is_gov("contracts/design-system.lock.json"))
        self.assertFalse(is_gov("contracts/sdk-compat-baseline.json"))
        self.assertFalse(is_gov("contracts/downstream-consumers.json"))

    def test_test_file_matchers(self) -> None:
        mod = runpy.run_path(str(META_GATE))
        self.assertTrue(mod["is_js_test_file"]("packages/core/test/core.test.ts"))
        self.assertTrue(mod["is_js_test_file"]("apps/web-desktop/src/__tests__/app.spec.tsx"))
        self.assertFalse(mod["is_js_test_file"]("packages/core/src/store.ts"))
        self.assertTrue(mod["is_kt_test_file"]("apps/android/aether-client-sdk/src/test/java/FooTest.kt"))
        self.assertFalse(mod["is_kt_test_file"]("apps/android/aether-client-sdk/src/main/java/AetherStreamSlot.kt"))

    def test_blocks_net_assertion_reduction_in_ts_and_kotlin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = pathlib.Path(tmp)
            def git(*args: str) -> str:
                return subprocess.check_output(["git", *args], cwd=repo, text=True).strip()

            git("init", "-q")
            git("config", "user.name", "Fixture")
            git("config", "user.email", "fixture@example.invalid")
            git("config", "commit.gpgsign", "false")
            git("config", "core.autocrlf", "false")

            (repo / "scripts").mkdir()
            (repo / "scripts/meta_gate.py").write_bytes(META_GATE.read_bytes())
            ts_test = repo / "packages/core/test/sample.test.ts"
            ts_test.parent.mkdir(parents=True)
            ts_test.write_text('expect(1).toBe(1);\nexpect(2).toBe(2);\n', encoding="utf-8")
            kt_test = repo / "apps/android/app/src/test/java/SampleTest.kt"
            kt_test.parent.mkdir(parents=True)
            kt_test.write_text("assertEquals(1, 1)\nassertTrue(true)\n", encoding="utf-8")
            git("add", ".")
            git("commit", "-qm", "chore: baseline")
            base = git("rev-parse", "HEAD")

            # Remove one assertion from each file.
            ts_test.write_text("expect(1).toBe(1);\n", encoding="utf-8")
            kt_test.write_text("assertEquals(1, 1)\n", encoding="utf-8")
            git("add", ".")
            git("commit", "-qm", "test: drop assertions")
            head = git("rev-parse", "HEAD")

            proc = subprocess.run(
                [sys.executable, "-I", "-B", str(repo / "scripts/meta_gate.py"), "--base", base, "--head", head],
                cwd=repo,
                capture_output=True,
                text=True,
                timeout=20,
            )
            self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
            self.assertIn("sample.test.ts", proc.stderr)
            self.assertIn("SampleTest.kt", proc.stderr)


if __name__ == "__main__":
    unittest.main()
