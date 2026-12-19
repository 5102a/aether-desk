#!/usr/bin/env python3
"""Deterministic checks for frozen KR 3.1 / KR 3.4 numerical targets."""

from __future__ import annotations

import pathlib
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import agent_eval  # noqa: E402

TARGETS_PATH = ROOT / "harness" / "suites" / "okr-kr-targets-v1.json"


class KrTargetsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.targets = agent_eval.load_json(TARGETS_PATH)

    def test_frozen_metadata_and_visibility(self) -> None:
        self.assertEqual(self.targets["schema_version"], 1)
        self.assertEqual(self.targets["status"], "frozen")
        self.assertEqual(self.targets["visibility"], "public-contract")
        self.assertEqual(self.targets["frozen_at"], "2026-12-19")

    def test_kr_3_1_targets_are_numeric_and_include_red_lines(self) -> None:
        section = self.targets["kr_3_1_agent_eval"]
        self.assertEqual(section["formal_round_minimum_tasks"], 16)
        self.assertGreaterEqual(section["formal_rounds_after_freeze"], 2)
        targets = section["targets"]
        for name in (
            "first_pass_rate",
            "evidence_completeness",
            "p0_regressions",
            "model_effort_receipt_match_rate",
            "trusted_telemetry_mismatch_tasks",
            "trusted_telemetry_match_rate",
            "human_interventions_per_task",
        ):
            self.assertIn(name, targets)
            self.assertIsInstance(targets[name]["value"], (int, float))
        self.assertEqual(targets["first_pass_rate"]["value"], 0.8)
        self.assertEqual(targets["trusted_telemetry_mismatch_tasks"]["value"], 0)
        self.assertGreaterEqual(targets["trusted_telemetry_match_rate"]["value"], 0.9)
        red_lines = " ".join(section["red_lines"]).lower()
        self.assertIn("no fabricated", red_lines)
        self.assertIn("no deleted", red_lines)
        self.assertIn("untrusted_mismatch", red_lines)

    def test_kr_3_4_targets_match_30_day_snapshot_and_cache_hit_unavailable(self) -> None:
        section = self.targets["kr_3_4_ci_efficiency"]
        self.assertEqual(section["window_days"], 30)
        self.assertGreaterEqual(section["window_minimum_unique_runs"], 20)
        ci = section["baseline"]["workflows"]["ci.yml"]
        self.assertEqual(ci["unique_runs"], 177)
        self.assertEqual(ci["duration_p50_seconds"], 390)
        self.assertEqual(ci["duration_p95_seconds"], 904)
        self.assertEqual(ci["failure_rate"], 0.0508)
        targets = section["targets"]
        self.assertLessEqual(targets["ci_yml_duration_p50_seconds"]["value"], 390)
        self.assertLessEqual(targets["ci_yml_duration_p95_seconds"]["value"], 850)
        self.assertLessEqual(targets["ci_yml_failure_rate"]["value"], 0.05)
        self.assertLessEqual(targets["fast_gate_duration_p95_seconds"]["value"], 227)
        self.assertLessEqual(targets["windows_duration_p95_seconds"]["value"], 824)
        self.assertEqual(section["cache_hit"]["status"], "unavailable")
        self.assertIsNone(section["cache_hit"]["value"])
        self.assertEqual(section["baseline"]["cache_hit"]["status"], "unavailable")
        self.assertIsNone(section["baseline"]["cache_hit"]["value"])
        self.assertEqual(section["small_sample_workflows"]["status"], "observe-only")

    def test_red_lines_cover_integrity_and_no_relaxation(self) -> None:
        ci_red = " ".join(self.targets["kr_3_4_ci_efficiency"]["red_lines"]).lower()
        self.assertIn("no fabricated", ci_red)
        self.assertIn("no deleting tests", ci_red)
        self.assertIn("unique runs", ci_red)


if __name__ == "__main__":
    unittest.main()
