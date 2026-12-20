#!/usr/bin/env python3
"""Deterministic tests for the KR 3.1 formal-round verifier (offline)."""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import verify_formal_rounds  # noqa: E402

TARGETS_PATH = ROOT / "harness" / "suites" / "okr-kr-targets-v1.json"
FAMILIES = [
    "stream-disconnect-reset",
    "stream-telemetry-accounting",
    "stream-relay-failover",
    "stream-multiwindow-routing",
    "stream-media-backpressure",
    "stream-protocol-framing",
    "user-path-pc-connect-state",
    "user-path-mobile-settings-safety",
    "user-path-remote-control-permissions",
    "user-path-device-remove-rollback",
    "user-path-pairing-link-validation",
    "sdk-connect-target-contract",
    "sdk-no-ui-lockin",
    "sdk-design-token-contract",
    "sdk-c-abi-boundary",
    "sdk-migration-and-docs",
]


def _task(
    family: str,
    *,
    variant: str,
    passed: bool = True,
    dispatch: bool = True,
    trusted: bool = True,
    interventions: int = 0,
    p0: int = 0,
    receipt_match: bool = True,
) -> dict[str, Any]:
    return {
        "task_id": f"{family}-{variant}",
        "task_id_hash": f"{family}-{variant}"[:16],
        "family_id": family,
        "variant_id_hash": variant,
        "category": "streaming",
        "executor": {"dispatch_id": f"ctx_{family}" if dispatch else None},
        "evaluation": {
            "passed": passed,
            "first_pass": passed,
            "evidence_complete": True,
            "telemetry_status": "trusted_match" if trusted else "unverified",
            "p0_regressions": p0,
            "model_effort_receipt_match": receipt_match,
            "human_interventions": interventions,
        },
    }


def _metrics(tasks: list[dict[str, Any]]) -> dict[str, Any]:
    total = len(tasks)
    evaluations = [task["evaluation"] for task in tasks]
    passed = sum(1 for item in evaluations if item["passed"])
    first_pass = sum(1 for item in evaluations if item["first_pass"])
    evidence = sum(1 for item in evaluations if item["evidence_complete"])
    trusted = sum(1 for item in evaluations if item["telemetry_status"] == "trusted_match")
    unverified = sum(1 for item in evaluations if item["telemetry_status"] == "unverified")
    mismatch = sum(1 for item in evaluations if item["telemetry_status"] == "untrusted_mismatch")
    receipt = sum(1 for item in evaluations if item["model_effort_receipt_match"])
    interventions = sum(item["human_interventions"] for item in evaluations)
    return {
        "passed_tasks": passed,
        "failed_tasks": total - passed,
        "first_pass_rate": first_pass / total,
        "evidence_completeness": evidence / total,
        "trusted_telemetry_match_rate": trusted / total,
        "unverified_tasks": unverified,
        "untrusted_mismatch_tasks": mismatch,
        "p0_regressions": sum(item["p0_regressions"] for item in evaluations),
        "model_effort_receipt_match_rate": receipt / total,
        "human_interventions_total": interventions,
        "human_interventions_per_task": interventions / total,
    }


def _report(
    round_id: str,
    *,
    variant: str = "variant-a",
    task_count: int = 16,
    started_at: str = "2026-12-20T06:00:00Z",
    formal_round_complete: bool = True,
    task_overrides: dict[str, Any] | None = None,
) -> dict[str, Any]:
    families = FAMILIES[:task_count]
    tasks = [
        _task(family, variant=variant, **(task_overrides or {})) for family in families
    ]
    return {
        "schema_version": 1,
        "run_id": f"okr-m3-blind-baseline-{round_id}",
        "round_id": round_id,
        "started_at": started_at,
        "finished_at": started_at,
        "formal_round_complete": formal_round_complete,
        "executed_tasks": len(tasks),
        "metrics": _metrics(tasks),
        "redaction": {
            "contains_prompts": False,
            "contains_reference_patches": False,
            "contains_transcripts": False,
            "contains_private_paths": False,
            "contains_verifier_commands": False,
            "contains_private_manifest": False,
        },
        "tasks": tasks,
    }


class VerifyFormalRoundsTests(unittest.TestCase):
    def _write(self, temp: pathlib.Path, name: str, report: dict[str, Any]) -> pathlib.Path:
        path = temp / name
        path.write_text(json.dumps(report, ensure_ascii=False), encoding="utf-8")
        return path

    def _verify(self, reports: list[dict[str, Any]]) -> dict[str, Any]:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            paths = [
                self._write(temp, f"round-{index}.json", report)
                for index, report in enumerate(reports)
            ]
            return verify_formal_rounds.verify(
                targets_path=TARGETS_PATH,
                report_paths=paths,
            )

    def test_two_disjoint_formal_rounds_pass(self) -> None:
        summary = self._verify(
            [_report("2026-12-20-A"), _report("2026-12-20-B", variant="variant-b")]
        )
        self.assertEqual(summary["status"], "pass", summary["failures"])
        self.assertEqual(summary["round_count"], 2)
        self.assertEqual(summary["failures"], [])

    def test_tampered_reported_metric_is_recomputed_and_rejected(self) -> None:
        report = _report("2026-12-20-A")
        report["metrics"]["first_pass_rate"] = 1.0
        report["tasks"][0]["evaluation"]["passed"] = False
        report["tasks"][0]["evaluation"]["first_pass"] = False
        summary = self._verify([report, _report("2026-12-20-B", variant="variant-b")])
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(
            any(item.endswith("metric_mismatch:first_pass_rate") for item in summary["failures"]),
            summary["failures"],
        )

    def test_round_below_minimum_tasks_fails(self) -> None:
        summary = self._verify(
            [
                _report("2026-12-20-A", task_count=15),
                _report("2026-12-20-B", variant="variant-b"),
            ]
        )
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(
            any("insufficient_tasks" in item for item in summary["failures"]),
            summary["failures"],
        )

    def test_incomplete_formal_round_fails(self) -> None:
        summary = self._verify(
            [
                _report("2026-12-20-A", formal_round_complete=False),
                _report("2026-12-20-B", variant="variant-b"),
            ]
        )
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(
            any("formal_round_complete_not_true" in item for item in summary["failures"])
        )

    def test_variant_reuse_across_rounds_fails(self) -> None:
        summary = self._verify([_report("2026-12-20-A"), _report("2026-12-20-B")])
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(any("variant_reuse" in item for item in summary["failures"]))

    def test_round_before_freeze_date_fails(self) -> None:
        summary = self._verify(
            [
                _report("2026-12-18-A", started_at="2026-12-18T06:00:00Z"),
                _report("2026-12-20-B", variant="variant-b"),
            ]
        )
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(any("round_started_before_freeze" in item for item in summary["failures"]))

    def test_failed_target_is_reported(self) -> None:
        summary = self._verify(
            [
                _report("2026-12-20-A", task_overrides={"passed": False}),
                _report("2026-12-20-B", variant="variant-b"),
            ]
        )
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(any("target_failed:first_pass_rate" in item for item in summary["failures"]))

    def test_trusted_telemetry_target_is_not_applicable_without_dispatch(self) -> None:
        summary = self._verify(
            [
                _report(
                    "2026-12-20-A",
                    task_overrides={"dispatch": False, "trusted": False},
                ),
                _report("2026-12-20-B", variant="variant-b"),
            ]
        )
        self.assertEqual(summary["status"], "pass", summary["failures"])
        checks = [
            check
            for round_entry in summary["rounds"]
            for check in round_entry["target_checks"]
            if check["target"] == "trusted_telemetry_match_rate"
        ]
        self.assertTrue(any(check["status"] == "not_applicable" for check in checks))

    def test_untrusted_mismatch_is_a_hard_failure(self) -> None:
        report = _report("2026-12-20-A")
        report["tasks"][0]["evaluation"]["telemetry_status"] = "untrusted_mismatch"
        report["metrics"] = _metrics(report["tasks"])
        summary = self._verify([report, _report("2026-12-20-B", variant="variant-b")])
        self.assertEqual(summary["status"], "fail")
        self.assertTrue(
            any("target_failed:trusted_telemetry_mismatch_tasks" in item for item in summary["failures"])
        )

    def test_run_id_derived_round_id_is_accepted(self) -> None:
        report_a = _report("2026-12-20-A")
        report_a.pop("round_id")
        summary = self._verify([report_a, _report("2026-12-20-B", variant="variant-b")])
        self.assertEqual(summary["status"], "pass", summary["failures"])
        self.assertEqual(summary["rounds"][0]["round_id"], "2026-12-20-A")

    def test_missing_round_and_run_id_is_rejected(self) -> None:
        report = _report("2026-12-20-A")
        report.pop("round_id")
        report.pop("run_id")
        with self.assertRaises(verify_formal_rounds.FormalRoundError):
            self._verify([report, _report("2026-12-20-B", variant="variant-b")])

    def test_unrecognized_run_id_without_round_id_is_rejected(self) -> None:
        report = _report("2026-12-20-A")
        report.pop("round_id")
        report["run_id"] = "some-other-report"
        with self.assertRaises(verify_formal_rounds.FormalRoundError):
            self._verify([report, _report("2026-12-20-B", variant="variant-b")])

    def test_fewer_rounds_than_required_is_rejected(self) -> None:
        with self.assertRaises(verify_formal_rounds.FormalRoundError):
            self._verify([_report("2026-12-20-A")])

    def test_redaction_flag_true_is_rejected(self) -> None:
        report = _report("2026-12-20-A")
        report["redaction"]["contains_prompts"] = True
        with self.assertRaises(verify_formal_rounds.FormalRoundError):
            self._verify([report, _report("2026-12-20-B", variant="variant-b")])

    def test_cli_exit_codes(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            good_a = self._write(temp, "a.json", _report("2026-12-20-A"))
            good_b = self._write(temp, "b.json", _report("2026-12-20-B", variant="variant-b"))
            self.assertEqual(
                verify_formal_rounds.main(["--report", str(good_a), "--report", str(good_b)]),
                0,
            )
            bad = _report("2026-12-20-C", task_count=12)
            bad_path = self._write(temp, "c.json", bad)
            self.assertEqual(
                verify_formal_rounds.main(
                    ["--report", str(bad_path), "--report", str(good_b)]
                ),
                1,
            )
            self.assertEqual(verify_formal_rounds.main([]), 2)


if __name__ == "__main__":
    unittest.main()
