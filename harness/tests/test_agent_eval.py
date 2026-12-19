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
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import agent_eval  # noqa: E402

SUITE_PATH = ROOT / "harness" / "suites" / "okr-blind-v0.json"
FIXTURE_PATH = ROOT / "harness" / "fixtures" / "okr-blind-v0-pass.json"
ORCHESTRATION_FIXTURE_PATH = (
    ROOT / "harness" / "fixtures" / "orchestration-worker-show-v1.json"
)
REAL_ORCHESTRATION_FIXTURE_PATH = (
    ROOT / "harness" / "fixtures" / "orchestration-worker-show-ctx_d37048110277.json"
)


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

    def test_artifact_path_aliasing_log_path_fails_closed(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        shared = first["verifier"]["evidence"][0]["log_path"]
        first["verifier"]["evidence"][0]["artifact_path"] = shared
        report = self._run(fixture, workspace=ROOT)
        self.assertFalse(report["passed"])
        self.assertFalse(report["tasks"][0]["evidence_complete"])
        self.assertTrue(
            any("missing_evidence:artifact_aliases_log" in v for v in report["violations"])
        )
        self.assertLess(report["metrics"]["evidence_completeness"], 1.0)

    def test_artifact_log_alias_detected_after_lexical_path_variant(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        shared = first["verifier"]["evidence"][0]["log_path"]
        first["verifier"]["evidence"][0]["artifact_path"] = (
            "harness/fixtures/proof/../proof/" + pathlib.PurePosixPath(shared).name
        )
        report = self._run(fixture, workspace=ROOT)
        self.assertFalse(report["passed"])
        self.assertFalse(report["tasks"][0]["evidence_complete"])
        self.assertTrue(
            any("missing_evidence:artifact_aliases_log" in v for v in report["violations"])
        )
        self.assertLess(report["metrics"]["evidence_completeness"], 1.0)

    def test_evidence_directory_or_non_file_does_not_count_as_artifact(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first = next(iter(fixture["tasks"].values()))
        first["verifier"]["evidence"][0]["artifact_path"] = "harness/fixtures/proof"
        report = self._run(fixture, workspace=ROOT)
        self.assertFalse(report["passed"])
        self.assertTrue(
            any("missing_evidence:unresolved_artifact_path" in v for v in report["violations"])
        )
        self.assertLess(report["metrics"]["evidence_completeness"], 1.0)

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

    def test_orchestration_receipt_whitelists_only_safe_telemetry(self) -> None:
        raw = agent_eval.load_json(ORCHESTRATION_FIXTURE_PATH)
        sanitized = agent_eval.sanitize_orchestration_receipt(raw)
        self.assertEqual(sanitized["dispatchId"], "ctx_fixture_worker_001")
        self.assertEqual(sanitized["taskId"], "task_fixture_001")
        self.assertEqual(sanitized["state"], "completed")
        self.assertEqual(sanitized["outcome"], "succeeded")
        self.assertEqual(sanitized["liveness"], "ended")
        self.assertEqual(sanitized["configured_model"], "deepseek-v4.1-flash")
        self.assertEqual(sanitized["configured_effort"], "high")
        self.assertEqual(sanitized["runtime_model"], "deepseek-v4.1-flash")
        self.assertEqual(sanitized["runtime_effort"], "high")
        self.assertEqual(sanitized["runtime_source"], "admitted")
        self.assertEqual(sanitized["display"], "succeeded")
        serialized = json.dumps(sanitized)
        for forbidden in (
            "workspace",
            "terminal-secret",
            "session-secret",
            "transcript",
            "private/workspace",
        ):
            self.assertNotIn(forbidden, serialized)

    def test_real_worker_show_receipt_without_optional_outcome_display_is_trusted(self) -> None:
        raw = agent_eval.load_json(REAL_ORCHESTRATION_FIXTURE_PATH)
        sanitized = agent_eval.sanitize_orchestration_receipt(raw)
        self.assertEqual(sanitized["dispatchId"], "ctx_d37048110277")
        self.assertEqual(sanitized["taskId"], "task_56f9ea3b1683")
        self.assertEqual(sanitized["state"], "succeeded")
        self.assertEqual(sanitized["liveness"], "exited")
        self.assertIsNone(sanitized["outcome"])
        self.assertIsNone(sanitized["display"])
        self.assertEqual(sanitized["runtime_source"], "admitted")
        serialized = json.dumps(sanitized)
        for forbidden in ("workspace", "terminal-secret", "runId", "private/workspace"):
            self.assertNotIn(forbidden, serialized)

        fixture, _ = self._bind_first_task_to_fixture_receipt()
        first_task_id = next(iter(fixture["tasks"]))
        first = fixture["tasks"][first_task_id]
        first["executor"]["dispatch_id"] = "ctx_d37048110277"
        first["executor"]["task_id"] = "task_56f9ea3b1683"
        first["executor"].pop("receipt_outcome", None)
        receipts = agent_eval.load_orchestration_receipts(REAL_ORCHESTRATION_FIXTURE_PATH)
        report = self._run(fixture, orchestration_receipts=receipts)
        self.assertTrue(report["passed"], report["violations"])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "trusted_match")
        self.assertNotIn("untrusted_mismatch:incomplete_orchestration_receipt", report["violations"])

    def test_load_orchestration_receipts_accepts_export_shapes_and_preserves_sanitized_values(self) -> None:
        raw = agent_eval.load_json(ORCHESTRATION_FIXTURE_PATH)
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            single = temp / "single.json"
            single.write_text(json.dumps(raw), encoding="utf-8")
            exported = temp / "workers.json"
            exported.write_text(
                json.dumps(
                    {
                        "expected_version": 1,
                        "workers": [
                            {
                                **raw["result"],
                                "workspace": "private/workspace",
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )
            from_file = agent_eval.load_orchestration_receipts(single)
            from_workers_shape = agent_eval.load_orchestration_receipts(exported)
            self.assertEqual(len(from_file), 1)
            self.assertEqual(from_file[0]["runtime_model"], "deepseek-v4.1-flash")
            # Re-indexing a sanitized receipt must not drop its whitelisted fields.
            indexed = agent_eval._receipts_by_dispatch(from_file)
            self.assertEqual(indexed["ctx_fixture_worker_001"]["configured_effort"], "high")
            self.assertEqual(from_workers_shape[0]["dispatchId"], "ctx_fixture_worker_001")
            self.assertNotIn("workspace", from_workers_shape[0])

    def test_load_orchestration_receipts_invokes_worker_show_for_dispatch_id(self) -> None:
        raw = agent_eval.load_json(ORCHESTRATION_FIXTURE_PATH)
        proc = subprocess.CompletedProcess(
            args=[],
            returncode=0,
            stdout=json.dumps(raw),
            stderr="",
        )
        with mock.patch("harness.agent_eval.subprocess.run", return_value=proc) as run:
            receipts = agent_eval.load_orchestration_receipts("ctx_fixture_worker_001")
        self.assertEqual(len(receipts), 1)
        self.assertEqual(receipts[0]["runtime_model"], "deepseek-v4.1-flash")
        self.assertEqual(receipts[0]["runtime_effort"], "high")
        self.assertNotIn("workspace", receipts[0])
        self.assertEqual(
            run.call_args.args[0],
            [
                "orca",
                "orchestration",
                "worker-show",
                "--dispatch",
                "ctx_fixture_worker_001",
                "--json",
            ],
        )
        kwargs = run.call_args.kwargs
        self.assertIs(kwargs["stdin"], subprocess.DEVNULL)
        self.assertEqual(kwargs["timeout"], 30)
        self.assertEqual(kwargs["encoding"], "utf-8")
        self.assertIn("PATH", kwargs["env"])

    def test_load_orchestration_receipts_rejects_failed_or_invalid_dispatch_cli(self) -> None:
        cases = [
            subprocess.CompletedProcess(args=[], returncode=1, stdout="", stderr="blocked"),
            subprocess.CompletedProcess(args=[], returncode=0, stdout="{not-json", stderr=""),
            subprocess.CompletedProcess(
                args=[],
                returncode=0,
                stdout=json.dumps({"ok": False, "error": "not found"}),
                stderr="",
            ),
        ]
        for proc in cases:
            with self.subTest(stdout=proc.stdout, returncode=proc.returncode):
                with mock.patch("harness.agent_eval.subprocess.run", return_value=proc):
                    with self.assertRaises(agent_eval.SuiteError):
                        agent_eval.load_orchestration_receipts("ctx_fixture_worker_001")

        for error in (OSError("not found"), subprocess.TimeoutExpired("orca", 30)):
            with self.subTest(error=type(error).__name__):
                with mock.patch("harness.agent_eval.subprocess.run", side_effect=error):
                    with self.assertRaises(agent_eval.SuiteError):
                        agent_eval.load_orchestration_receipts("ctx_fixture_worker_001")

    def _bind_first_task_to_fixture_receipt(self) -> tuple[dict, dict]:
        fixture = copy.deepcopy(self.fixture)
        first_task_id = next(iter(fixture["tasks"]))
        first = fixture["tasks"][first_task_id]
        first["executor"]["dispatch_id"] = "ctx_fixture_worker_001"
        first["executor"]["task_id"] = "task_fixture_001"
        first["executor"]["receipt_outcome"] = "succeeded"
        receipts = agent_eval.load_orchestration_receipts(ORCHESTRATION_FIXTURE_PATH)
        return fixture, {"orchestration_receipts": receipts}

    def test_trusted_telemetry_match_is_recorded_without_fabricating_unbound_tasks(self) -> None:
        fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        report = self._run(fixture, **kwargs)
        self.assertTrue(report["passed"])
        statuses = [task["telemetry_status"] for task in report["tasks"]]
        self.assertEqual(statuses[0], "trusted_match")
        self.assertEqual(statuses[1:], ["unverified"] * 9)
        self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 0.1)
        self.assertEqual(report["metrics"]["trusted_telemetry_unverified_tasks"], 9)
        self.assertEqual(report["metrics"]["trusted_telemetry_mismatch_tasks"], 0)
        self.assertTrue(report["tasks"][0]["trusted_telemetry"]["runtime_model"])
        self.assertEqual(report["tasks"][1]["trusted_telemetry"], {})

    def test_missing_orchestration_receipt_stays_unverified(self) -> None:
        report = self._run()
        self.assertTrue(report["passed"])
        self.assertTrue(
            all(task["telemetry_status"] == "unverified" for task in report["tasks"])
        )
        self.assertTrue(all(task["trusted_telemetry"] == {} for task in report["tasks"]))
        self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 0.0)

    def test_trusted_configured_runtime_mismatch_fails_closed(self) -> None:
        fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        receipt["runtime_model"] = "another-model"
        kwargs["orchestration_receipts"] = [receipt]
        report = self._run(fixture, **kwargs)
        self.assertFalse(report["passed"])
        self.assertIn("untrusted_mismatch:configured_runtime", report["violations"])
        self.assertIn("untrusted_mismatch:model_effort", report["violations"])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
        self.assertLess(report["tasks"][0]["model_effort_receipt_match"], True)

    def test_trusted_receipt_model_effort_disagreement_fails_closed(self) -> None:
        fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        first_task_id = next(iter(fixture["tasks"]))
        first = fixture["tasks"][first_task_id]
        first["executor"]["executor_model"] = "self-reported-model"
        first["executor"]["receipt_model"] = "self-reported-model"
        first["executor"]["executor_effort"] = "low"
        first["executor"]["receipt_effort"] = "low"
        report = self._run(fixture, **kwargs)
        self.assertFalse(report["passed"])
        self.assertIn("untrusted_mismatch:model_effort", report["violations"])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")

    def test_trusted_dispatch_and_task_mismatch_fail_closed(self) -> None:
        fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        receipt["taskId"] = "task_other"
        report = self._run(fixture, orchestration_receipts=[receipt])
        self.assertFalse(report["passed"])
        self.assertIn("untrusted_mismatch:task_id", report["violations"])
        # Binding by dispatch still finds the receipt, then compares taskId.
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")

    def test_incomplete_orchestration_receipt_fails_closed_when_bound(self) -> None:
        fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        receipt["configured_model"] = None
        report = self._run(fixture, orchestration_receipts=[receipt])
        self.assertFalse(report["passed"])
        self.assertIn(
            "untrusted_mismatch:incomplete_orchestration_receipt", report["violations"]
        )

    def test_bound_receipt_missing_required_trust_fields_fails_closed(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        for field in ("state", "runtime_source", "liveness"):
            with self.subTest(field=field):
                fixture = copy.deepcopy(base_fixture)
                receipt = copy.deepcopy(base_receipt)
                receipt.pop(field, None)
                report = self._run(fixture, orchestration_receipts=[receipt])
                self.assertFalse(report["passed"])
                self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
                self.assertIn(
                    "untrusted_mismatch:incomplete_orchestration_receipt",
                    report["violations"],
                )
                self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 0.0)

    def test_bound_receipt_with_blank_required_trust_fields_fails_closed(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        for field in (
            "taskId",
            "state",
            "liveness",
            "runtime_source",
            "configured_model",
            "configured_effort",
            "runtime_model",
            "runtime_effort",
        ):
            with self.subTest(field=field):
                receipt = copy.deepcopy(base_receipt)
                receipt[field] = "   "
                report = self._run(
                    copy.deepcopy(base_fixture), orchestration_receipts=[receipt]
                )
                self.assertFalse(report["passed"])
                self.assertEqual(
                    report["tasks"][0]["telemetry_status"], "untrusted_mismatch"
                )
                self.assertIn(
                    "untrusted_mismatch:incomplete_orchestration_receipt",
                    report["violations"],
                )
                self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 0.0)

    def test_bound_receipt_missing_or_blank_optional_trust_fields_stays_trusted(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        cases = (
            ("both_missing", ("outcome", "display"), None, None),
            ("outcome_missing_display_matches_state", ("outcome",), None, "completed"),
            ("display_missing_outcome_present", ("display",), "succeeded", None),
            ("both_blank", ("outcome", "display"), "   ", "   "),
        )
        for case, removed, outcome_value, display_value in cases:
            with self.subTest(case=case):
                fixture = copy.deepcopy(base_fixture)
                receipt = copy.deepcopy(base_receipt)
                if "outcome" in removed:
                    receipt.pop("outcome", None)
                    first_task_id = next(iter(fixture["tasks"]))
                    fixture["tasks"][first_task_id]["executor"].pop(
                        "receipt_outcome", None
                    )
                if "display" in removed:
                    receipt.pop("display", None)
                if outcome_value is not None:
                    receipt["outcome"] = outcome_value
                if display_value is not None:
                    receipt["display"] = display_value
                report = self._run(fixture, orchestration_receipts=[receipt])
                self.assertEqual(report["tasks"][0]["telemetry_status"], "trusted_match")
                self.assertNotIn(
                    "untrusted_mismatch:incomplete_orchestration_receipt",
                    report["violations"],
                )

    def test_bound_receipt_with_missing_or_blank_dispatch_id_fails_closed(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        missing_dispatch = copy.deepcopy(base_receipt)
        missing_dispatch.pop("dispatchId", None)
        with self.subTest(case="missing_dispatch"):
            with self.assertRaises(agent_eval.SuiteError):
                self._run(copy.deepcopy(base_fixture), orchestration_receipts=[missing_dispatch])

        blank_dispatch = copy.deepcopy(base_receipt)
        blank_dispatch["dispatchId"] = "   "
        with self.subTest(case="blank_dispatch"):
            with self.assertRaises(agent_eval.SuiteError):
                self._run(copy.deepcopy(base_fixture), orchestration_receipts=[blank_dispatch])

    def test_forged_display_and_outcome_conflicts_fail_closed(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        forged_display = copy.deepcopy(base_receipt)
        forged_display["display"] = "failed"
        with self.subTest(case="forged_display"):
            report = self._run(base_fixture, orchestration_receipts=[forged_display])
            self.assertFalse(report["passed"])
            self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
            self.assertIn("untrusted_mismatch:display", report["violations"])

        forged_outcome = copy.deepcopy(base_receipt)
        forged_outcome["outcome"] = "failed"
        forged_outcome["display"] = "failed"
        with self.subTest(case="forged_outcome"):
            report = self._run(base_fixture, orchestration_receipts=[forged_outcome])
            self.assertFalse(report["passed"])
            self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
            self.assertIn("untrusted_mismatch:outcome", report["violations"])

        raw = agent_eval.load_json(ORCHESTRATION_FIXTURE_PATH)
        raw["result"]["display"] = "trusted_match"
        sanitized = agent_eval.sanitize_orchestration_receipt(raw)
        self.assertEqual(sanitized["display"], "trusted_match")
        report = self._run(base_fixture, orchestration_receipts=[sanitized])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
        self.assertIn("untrusted_mismatch:display", report["violations"])

    def test_real_worker_show_shape_forged_outcome_and_display_fails_closed(self) -> None:
        """ctx_d37048110277 has no outcome/display; forged failure values must not pass."""

        base_fixture, _ = self._bind_first_task_to_fixture_receipt()
        first_task_id = next(iter(base_fixture["tasks"]))
        first = base_fixture["tasks"][first_task_id]
        first["executor"]["dispatch_id"] = "ctx_d37048110277"
        first["executor"]["task_id"] = "task_56f9ea3b1683"
        first["executor"].pop("receipt_outcome", None)
        base_receipt = agent_eval.load_json(REAL_ORCHESTRATION_FIXTURE_PATH)["result"]
        self.assertEqual(base_receipt["state"], "succeeded")
        self.assertNotIn("outcome", base_receipt)
        self.assertNotIn("display", base_receipt)

        cases = (
            ("forged_outcome_and_display", "succeeded", "failed", "failed"),
            ("state_outcome_conflict", "failed", "succeeded", None),
            ("failed_state_succeeded_display", "failed", None, "succeeded"),
            ("succeeded_state_unrecognized_outcome", "succeeded", "mystery", None),
            ("unrecognized_state", "mystery", "succeeded", None),
        )
        expected_violations = {
            "forged_outcome_and_display": {
                "untrusted_mismatch:state_outcome",
                "untrusted_mismatch:display",
            },
            "state_outcome_conflict": {"untrusted_mismatch:state_outcome"},
            "failed_state_succeeded_display": {"untrusted_mismatch:display"},
            "succeeded_state_unrecognized_outcome": {
                "untrusted_mismatch:outcome_unrecognized"
            },
            "unrecognized_state": {"untrusted_mismatch:state_unrecognized"},
        }
        for case, state, outcome, display in cases:
            with self.subTest(case=case):
                receipt = copy.deepcopy(base_receipt)
                receipt["state"] = state
                if outcome is not None:
                    receipt["outcome"] = outcome
                if display is not None:
                    receipt["display"] = display
                sanitized = agent_eval.sanitize_orchestration_receipt(receipt)
                report = self._run(
                    copy.deepcopy(base_fixture), orchestration_receipts=[sanitized]
                )
                self.assertFalse(report["passed"])
                self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
                self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 0.0)
                self.assertTrue(
                    expected_violations[case].issubset(set(report["violations"])),
                    (case, report["violations"]),
                )

        # Conflicting outcomes must be rejected before any self-reported outcome is needed.
        receipt = copy.deepcopy(base_receipt)
        receipt["outcome"] = "failed"
        receipt["display"] = "failed"
        sanitized = agent_eval.sanitize_orchestration_receipt(receipt)
        report = self._run(
            copy.deepcopy(base_fixture), orchestration_receipts=[sanitized]
        )
        self.assertIn("untrusted_mismatch:state_outcome", report["violations"])
        self.assertIn("untrusted_mismatch:display", report["violations"])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")

        # The raw receipt validator must apply the same fail-closed rules.
        for receipt in (
            {**base_receipt, "outcome": "failed", "display": "failed"},
            {**base_receipt, "state": "failed", "outcome": "succeeded"},
            {**base_receipt, "state": "mystery"},
        ):
            with self.subTest(validator="raw"):
                sanitized = agent_eval.sanitize_orchestration_receipt(receipt)
                violations = agent_eval.validate_trusted_telemetry_receipt(sanitized)
                self.assertTrue(
                    any(v.startswith("untrusted_mismatch:") for v in violations),
                    violations,
                )
        # The actual real worker-show fixture sanitizes to a clean trusted receipt.
        actual = agent_eval.load_json(REAL_ORCHESTRATION_FIXTURE_PATH)
        self.assertEqual(
            agent_eval.validate_trusted_telemetry_receipt(
                agent_eval.sanitize_orchestration_receipt(actual)
            ),
            [],
        )

    def test_consistent_terminal_state_spellings_remain_trusted(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])
        cases = (
            ("completed_succeeded_succeeded", "completed", "succeeded", "succeeded"),
            ("completed_only", "completed", None, None),
            ("succeeded_only", "succeeded", None, None),
            ("succeeded_completed_completed", "succeeded", "completed", "completed"),
            ("failed_failed_failed", "failed", "failed", "failed"),
        )
        for case, state, outcome, display in cases:
            with self.subTest(case=case):
                fixture = copy.deepcopy(base_fixture)
                first_task_id = next(iter(fixture["tasks"]))
                fixture["tasks"][first_task_id]["executor"].pop(
                    "receipt_outcome", None
                )
                receipt = copy.deepcopy(base_receipt)
                receipt["state"] = state
                if outcome is None:
                    receipt.pop("outcome", None)
                else:
                    receipt["outcome"] = outcome
                if display is None:
                    receipt.pop("display", None)
                else:
                    receipt["display"] = display
                report = self._run(
                    fixture, orchestration_receipts=[receipt]
                )
                self.assertEqual(report["tasks"][0]["telemetry_status"], "trusted_match")

    def test_self_reported_outcome_must_agree_with_trusted_state(self) -> None:
        base_fixture, kwargs = self._bind_first_task_to_fixture_receipt()
        base_receipt = copy.deepcopy(kwargs["orchestration_receipts"][0])

        forged = copy.deepcopy(base_fixture)
        first_task_id = next(iter(forged["tasks"]))
        forged["tasks"][first_task_id]["executor"]["receipt_outcome"] = "failed"
        report = self._run(forged, orchestration_receipts=[base_receipt])
        self.assertFalse(report["passed"])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
        self.assertIn("untrusted_mismatch:outcome", report["violations"])

        unknown = copy.deepcopy(base_fixture)
        unknown["tasks"][first_task_id]["executor"]["receipt_outcome"] = "mystery"
        report = self._run(unknown, orchestration_receipts=[base_receipt])
        self.assertFalse(report["passed"])
        self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
        self.assertIn(
            "untrusted_mismatch:outcome_unrecognized", report["violations"]
        )

    def test_unbindable_dispatch_stays_unverified(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        first_task_id = next(iter(fixture["tasks"]))
        fixture["tasks"][first_task_id]["executor"]["dispatch_id"] = "ctx_not_in_receipts"
        receipts = agent_eval.load_orchestration_receipts(ORCHESTRATION_FIXTURE_PATH)
        report = self._run(fixture, orchestration_receipts=receipts)
        self.assertEqual(report["tasks"][0]["telemetry_status"], "unverified")
        self.assertEqual(report["tasks"][0]["trusted_telemetry"], {})
        self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 0.0)

    def test_fixture_cli_with_orchestration_receipt(self) -> None:
        fixture, _ = self._bind_first_task_to_fixture_receipt()
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            fixture_path = temp / "bound.json"
            out_path = temp / "out.json"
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
                    "--orchestration-receipt",
                    str(ORCHESTRATION_FIXTURE_PATH),
                    "--json-out",
                    str(out_path),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            payload = json.loads(out_path.read_text(encoding="utf-8"))
            self.assertTrue(payload["passed"])
            self.assertEqual(payload["tasks"][0]["telemetry_status"], "trusted_match")
            self.assertEqual(payload["metrics"]["trusted_telemetry_match_rate"], 0.1)

    def test_fixture_cli_with_real_worker_show_receipt_without_optional_fields(self) -> None:
        fixture, _ = self._bind_first_task_to_fixture_receipt()
        first_task_id = next(iter(fixture["tasks"]))
        first = fixture["tasks"][first_task_id]
        first["executor"]["dispatch_id"] = "ctx_d37048110277"
        first["executor"]["task_id"] = "task_56f9ea3b1683"
        first["executor"].pop("receipt_outcome", None)
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            fixture_path = temp / "bound.json"
            out_path = temp / "out.json"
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
                    "--orchestration-receipt",
                    str(REAL_ORCHESTRATION_FIXTURE_PATH),
                    "--json-out",
                    str(out_path),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            payload = json.loads(out_path.read_text(encoding="utf-8"))
            self.assertTrue(payload["passed"])
            self.assertEqual(payload["tasks"][0]["telemetry_status"], "trusted_match")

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

    def test_live_mode_with_orchestration_receipt_can_reach_trusted_match(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            suite = self._live_suite(temp)
            suite["tasks"][0]["task_id"] = "task_fixture_001"
            receipt = agent_eval.load_orchestration_receipts(ORCHESTRATION_FIXTURE_PATH)
            report = agent_eval.run_live_mode(
                suite,
                workspace=temp,
                timeout=10,
                orchestration_receipts=receipt,
            )
            self.assertTrue(report["passed"], report["violations"])
            self.assertEqual(report["tasks"][0]["telemetry_status"], "trusted_match")
            self.assertIn(
                "settings.runtime.model",
                report["tasks"][0]["measurement_provenance"]["trusted_telemetry_verified"],
            )
            self.assertEqual(
                report["tasks"][1]["measurement_provenance"]["trusted_telemetry_verified"], []
            )

    def test_live_mode_receipt_mismatch_fails_even_when_commands_succeed(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            suite = self._live_suite(temp)
            suite["tasks"][0]["task_id"] = "task_fixture_001"
            receipt = agent_eval.load_orchestration_receipts(ORCHESTRATION_FIXTURE_PATH)
            receipt[0]["runtime_effort"] = "low"
            report = agent_eval.run_live_mode(
                suite,
                workspace=temp,
                timeout=10,
                orchestration_receipts=receipt,
            )
            self.assertFalse(report["passed"])
            self.assertEqual(report["tasks"][0]["telemetry_status"], "untrusted_mismatch")
            self.assertIn("untrusted_mismatch:configured_runtime", report["violations"])


if __name__ == "__main__":
    unittest.main()
