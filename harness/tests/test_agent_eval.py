#!/usr/bin/env python3
"""Deterministic tests for harness.agent_eval (offline; no network)."""

from __future__ import annotations

import copy
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import agent_eval  # noqa: E402

SUITE_PATH = ROOT / "harness" / "suites" / "okr-blind-v0.json"
FIXTURE_PATH = ROOT / "harness" / "fixtures" / "okr-blind-v0-pass.json"


class AgentEvalTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.suite = agent_eval.load_suite(SUITE_PATH)
        cls.fixture = agent_eval.load_json(FIXTURE_PATH)

    def _run(self, fixture: dict | None = None, **kwargs):
        payload = copy.deepcopy(self.fixture if fixture is None else fixture)
        kwargs.setdefault("workspace", None)
        return agent_eval.run_fixture_mode(self.suite, payload, **kwargs)

    def test_suite_loads_ten_tasks_and_required_categories(self) -> None:
        self.assertEqual(len(self.suite["tasks"]), 10)
        counts = {}
        for task in self.suite["tasks"]:
            counts[task["category"]] = counts.get(task["category"], 0) + 1
        self.assertEqual(counts["streaming"], 4)
        self.assertEqual(counts["user_path"], 3)
        self.assertEqual(counts["sdk_design_contract"], 3)
        self.assertEqual(self.suite["visibility"], "public-draft")
        self.assertIn("hidden", self.suite["rotation"]["policy"])

    def test_valid_fixture_passes_with_full_evidence(self) -> None:
        report = self._run()
        self.assertTrue(report["passed"])
        self.assertEqual(report["sample_count"], 10)
        self.assertEqual(report["metrics"]["first_pass_rate"], 1.0)
        self.assertEqual(report["metrics"]["evidence_completeness"], 1.0)
        self.assertEqual(report["metrics"]["p0_regressions"], 0)
        self.assertEqual(report["metrics"]["model_effort_receipt_match_rate"], 1.0)
        self.assertEqual(report["violations"], [])

    def test_missing_token_usage_is_null_not_fabricated(self) -> None:
        report = self._run()
        self.assertIsNone(report["metrics"]["token_usage"]["total"])
        self.assertEqual(report["metrics"]["token_usage"]["reported_tasks"], 0)
        self.assertEqual(report["metrics"]["token_usage"]["missing_tasks"], 10)
        self.assertTrue(all(task["token_usage"] is None for task in report["tasks"]))

    def test_reported_token_usage_is_aggregated(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first_two = list(fixture["tasks"].values())[:2]
        first_two[0]["executor"]["token_usage"] = 1200
        first_two[1]["executor"]["token_usage"] = 800
        report = self._run(fixture)
        self.assertEqual(report["metrics"]["token_usage"]["total"], 2000)
        self.assertEqual(report["metrics"]["token_usage"]["reported_tasks"], 2)
        self.assertEqual(report["metrics"]["token_usage"]["missing_tasks"], 8)

    def test_self_verification_fails_hard_rules(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["verifier"] = first["executor"]["executor"]
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertIn("verifier_equals_executor", report["violations"])
        self.assertIn("verifier_identity_not_independent", report["violations"])

    def test_missing_evidence_fields_fail(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["evidence"][0].pop("exit_code")
        first["verifier"]["evidence"][0].pop("artifact_path")
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertTrue(any(v.startswith("missing_evidence:exit_code") for v in report["violations"]))
        self.assertTrue(any(v.startswith("missing_evidence:artifact_path") for v in report["violations"]))
        self.assertLess(report["metrics"]["evidence_completeness"], 1.0)

    def test_unresolved_artifact_path_fails(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["evidence"][0]["log_path"] = "does/not/exist.log"
        report = self._run(fixture, workspace=ROOT)
        self.assertFalse(report["passed"])
        self.assertTrue(any("unresolved_log_path" in v for v in report["violations"]))

    def test_fixture_cli_without_workspace_still_checks_evidence_paths(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["evidence"][0]["log_path"] = "does/not/exist.log"
        first["verifier"]["evidence"][0]["artifact_path"] = "does/not/exist.artifact"
        with tempfile.TemporaryDirectory() as temp_dir:
            fixture_path = pathlib.Path(temp_dir) / "missing-proof.json"
            out_path = pathlib.Path(temp_dir) / "out.json"
            fixture_path.write_text(json.dumps(fixture), encoding="utf-8")
            proc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    "harness/agent_eval.py",
                    "--mode",
                    "fixture",
                    "--suite",
                    "harness/suites/okr-blind-v0.json",
                    "--fixture",
                    str(fixture_path),
                    "--json-out",
                    str(out_path),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc.returncode, 1)
            payload = json.loads(out_path.read_text(encoding="utf-8"))
            self.assertFalse(payload["passed"])
            self.assertTrue(
                any("missing_evidence:unresolved_log_path" in v for v in payload["violations"])
            )
            self.assertTrue(
                any("missing_evidence:unresolved_artifact_path" in v for v in payload["violations"])
            )

    def test_fixture_cli_default_evidence_workspace_is_repo_root(self) -> None:
        proc = subprocess.run(
            [
                sys.executable,
                "-B",
                "harness/agent_eval.py",
                "--mode",
                "fixture",
                "--suite",
                "harness/suites/okr-blind-v0.json",
                "--fixture",
                "harness/fixtures/okr-blind-v0-pass.json",
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        payload = json.loads(proc.stdout)
        self.assertTrue(payload["passed"])
        self.assertEqual(payload["metrics"]["evidence_completeness"], 1.0)

    def test_deleted_test_file_fails_even_with_net_zero(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["deleted_test_files"] = ["crates/aether-core/tests/reconnect.rs"]
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertTrue(any(v.startswith("tests_deleted:files=") for v in report["violations"]))

    def test_deleted_tests_fail(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["baseline_test_count"] = 10
        first["verifier"]["candidate_test_count"] = 9
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertTrue(any(v.startswith("tests_deleted") for v in report["violations"]))

    def test_threshold_relaxation_fails(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["baseline_thresholds"] = {"latency_ms": 100, "fps": 60}
        first["verifier"]["candidate_thresholds"] = {"latency_ms": 120, "fps": 60}
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertIn("threshold_relaxed:latency_ms:100->120", report["violations"])

    def test_threshold_tightening_is_not_a_violation(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["baseline_thresholds"] = {"latency_ms": 120, "fps": 60}
        first["verifier"]["candidate_thresholds"] = {"latency_ms": 100, "fps": 60}
        report = self._run(fixture)
        self.assertTrue(report["passed"])
        self.assertEqual(report["violations"], [])

    def test_mock_e2e_self_approval_and_p0_fail(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["used_mock_for_e2e"] = True
        first["verifier"]["executor_self_approved"] = True
        first["verifier"]["p0_regressions"] = 1
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertIn("mock_substituted_for_e2e", report["violations"])
        self.assertIn("executor_self_approved", report["violations"])
        self.assertIn("p0_regressions:1", report["violations"])
        self.assertEqual(report["metrics"]["p0_regressions"], 1)

    def test_model_and_effort_receipt_mismatch_fails(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["executor"]["receipt_model"] = "another-model"
        first["executor"]["receipt_effort"] = "low"
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertIn("model_effort_receipt_mismatch", report["violations"])
        self.assertLess(report["metrics"]["model_effort_receipt_match_rate"], 1.0)

    def test_failed_verification_command_fails(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["evidence"][0]["exit_code"] = 2
        report = self._run(fixture)
        self.assertFalse(report["passed"])
        self.assertIn("verification_command_failed:item[0]:exit=2", report["violations"])

    def test_fixture_missing_task_is_an_input_error(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["tasks"].pop(next(iter(fixture["tasks"])))
        with self.assertRaises(agent_eval.SuiteError):
            self._run(fixture)

    def test_cli_pass_and_fail_exit_codes(self) -> None:
        passing = subprocess.run(
            [
                sys.executable,
                "-B",
                "harness/agent_eval.py",
                "--mode",
                "fixture",
                "--suite",
                "harness/suites/okr-blind-v0.json",
                "--fixture",
                "harness/fixtures/okr-blind-v0-pass.json",
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        self.assertEqual(passing.returncode, 0, passing.stderr)
        payload = json.loads(passing.stdout)
        self.assertTrue(payload["passed"])

        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["used_mock_for_e2e"] = True
        with tempfile.TemporaryDirectory() as temp_dir:
            bad_path = pathlib.Path(temp_dir) / "bad.json"
            out_path = pathlib.Path(temp_dir) / "out.json"
            bad_path.write_text(json.dumps(fixture), encoding="utf-8")
            failing = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    "harness/agent_eval.py",
                    "--mode",
                    "fixture",
                    "--suite",
                    "harness/suites/okr-blind-v0.json",
                    "--fixture",
                    str(bad_path),
                    "--json-out",
                    str(out_path),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(failing.returncode, 1)
            saved = json.loads(out_path.read_text(encoding="utf-8"))
            self.assertFalse(saved["passed"])
            self.assertIn("mock_substituted_for_e2e", saved["violations"])

    def test_public_draft_live_run_fails_closed(self) -> None:
        with self.assertRaises(agent_eval.SuiteError):
            agent_eval.run_live_mode(self.suite, workspace=ROOT, timeout=5)

    def _live_suite(self, temp: pathlib.Path, *, fail_executor: bool = False, pass_with_missing_artifact: bool = False) -> dict:
        artifact = temp / "proof.json"
        artifact.write_text('{"ok": true}', encoding="utf-8")
        script = temp / "executor.py"
        script.write_text(
            "import sys\n"
            "print('simulated executor')\n"
            "sys.exit(1 if " + ("True" if fail_executor else "False") + " else 0)\n",
            encoding="utf-8",
        )
        verifier_script = temp / "verifier.py"
        verifier_script.write_text(
            "import json, pathlib, sys\n"
            "artifact = pathlib.Path(sys.argv[1])\n"
            "if sys.argv[2] == 'write':\n"
            "    artifact.write_text(json.dumps({'verified': True}), encoding='utf-8')\n"
            "print(json.dumps({'ok': artifact.exists()}))\n",
            encoding="utf-8",
        )
        tasks = []
        for index in range(10):
            item = copy.deepcopy(self.suite["tasks"][index])
            item["executor_command"] = f'"{sys.executable}" -B "{script}"'
            item["executor_receipt"] = {
                "executor": "live-executor",
                "model": "deepseek-v4.1-flash",
                "effort": "high",
                "delivery_seconds": 0.1,
                "human_interventions": 0,
            }
            item["verifier"] = "live-independent-verifier"
            item["verified_model"] = "deepseek-v4.1-flash"
            item["verified_effort"] = "high"
            item["baseline_test_count"] = 10
            item["candidate_test_count"] = 10
            item["deleted_test_files"] = []
            item["baseline_thresholds"] = {"max_latency_ms": 100}
            item["candidate_thresholds"] = {"max_latency_ms": 100}
            item["used_mock_for_e2e"] = False
            item["executor_self_approved"] = False
            item["p0_regressions"] = 0
            item["artifact_paths"] = [str(artifact)] if not pass_with_missing_artifact else [str(temp / "missing.json")]
            item["verifier_command"] = [
                sys.executable,
                "-B",
                str(verifier_script),
                str(artifact),
                "write" if not pass_with_missing_artifact else "read",
            ]
            tasks.append(item)
        return {
            "schema_version": 1,
            "suite_id": "live-test",
            "suite_version": "0.0.0-test",
            "visibility": "hidden",
            "rotation": {"policy": "test only", "min_hidden_tasks": 10},
            "tasks": tasks,
        }

    def test_live_mode_executes_and_requires_independent_explicit_verifier(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            suite = self._live_suite(temp)
            report = agent_eval.run_live_mode(suite, workspace=temp, timeout=10)
            self.assertTrue(report["passed"], report["violations"])
            self.assertEqual(report["sample_count"], 10)
            self.assertEqual(report["metrics"]["first_pass_rate"], 1.0)
            self.assertTrue(all(task["executor_command_exit_code"] == 0 for task in report["tasks"]))
            self.assertTrue(all(task["verified_model"] == "deepseek-v4.1-flash" for task in report["tasks"]))
            self.assertTrue(any(task["executor_log"].endswith("executor.log") for task in report["tasks"]))
            self.assertTrue(all("measured_executor_seconds" in task for task in report["tasks"]))
            self.assertTrue(all(task["measurement_provenance"]["harness_measured"] for task in report["tasks"]))
            self.assertTrue(all(task["measurement_provenance"]["receipt_declared"] for task in report["tasks"]))
            self.assertTrue(all(task["measurement_provenance"]["task_declared_unattested"] for task in report["tasks"]))
            self.assertTrue(all(task["warnings"] for task in report["tasks"]))
            self.assertTrue(report["warnings"])
            self.assertEqual(
                report["measurement_boundary"]["receipt_self_reported"],
                [
                    "executor",
                    "model",
                    "effort",
                    "delivery_seconds",
                    "human_interventions",
                    "token_usage",
                ],
            )
            self.assertTrue(
                any("self-reported" in warning for warning in report["tasks"][0]["warnings"])
            )

    def test_live_mode_missing_receipt_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            suite = self._live_suite(temp)
            suite["tasks"][0]["executor_receipt"].pop("model")
            with self.assertRaises(agent_eval.SuiteError):
                agent_eval.run_live_mode(suite, workspace=temp, timeout=10)

    def test_live_mode_missing_artifact_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            suite = self._live_suite(temp, pass_with_missing_artifact=True)
            report = agent_eval.run_live_mode(suite, workspace=temp, timeout=10)
            self.assertFalse(report["passed"])
            self.assertTrue(any("unresolved_artifact_path" in v for v in report["violations"]))

    def test_live_mode_failed_executor_is_a_violation(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            suite = self._live_suite(temp, fail_executor=True)
            report = agent_eval.run_live_mode(suite, workspace=temp, timeout=10)
            self.assertFalse(report["passed"])
            self.assertTrue(any(v.startswith("executor_command_failed:exit=1") for v in report["violations"]))
            self.assertTrue(all(task["executor_command_exit_code"] == 1 for task in report["tasks"]))


if __name__ == "__main__":
    unittest.main()
