#!/usr/bin/env python3
"""Deterministic tests for the hidden/rotating blind suite generator."""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import agent_eval, rotate_blind_suite  # noqa: E402

CONTRACT_PATH = ROOT / "harness" / "suites" / "okr-blind-rotation-v1.contract.json"


def _private_manifest(contract: dict) -> dict:
    return {
        "contract_id": contract["contract_id"],
        "contract_version": contract["contract_version"],
        "seed": "private-test-seed",
        "round_namespace": "private-holdout",
        "nonce": "test-nonce",
        "families": {
            family["id"]: {
                "verification_commands": [f"verify-{family['id']}"],
                "variants": [
                    {
                        "variant_id": "alpha",
                        "requirement": f"PRIVATE_ALPHA_REQUIREMENT_{family['id']}",
                    },
                    {
                        "variant_id": "beta",
                        "requirement": f"PRIVATE_BETA_REQUIREMENT_{family['id']}",
                    },
                    {
                        "variant_id": "gamma",
                        "requirement": f"PRIVATE_GAMMA_REQUIREMENT_{family['id']}",
                    },
                ],
            }
            for family in contract["families"]
        },
    }


class RotateBlindSuiteTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.contract = agent_eval.load_rotation_contract(CONTRACT_PATH)
        cls.manifest = _private_manifest(cls.contract)

    def test_contract_has_sixteen_families_and_matching_category_counts(self) -> None:
        self.assertEqual(len(self.contract["families"]), 16)
        self.assertEqual(
            self.contract["required_categories"],
            {"streaming": 6, "user_path": 5, "sdk_design_contract": 5},
        )
        weights = [
            self.contract["scoring"][name]["weight"]
            for name in (
                "first_pass_rate",
                "evidence_completeness",
                "test_integrity",
                "trusted_telemetry",
                "delivery_efficiency",
            )
        ]
        self.assertAlmostEqual(sum(weights), 1.0)

    def test_same_round_is_deterministic_and_different_round_rotates(self) -> None:
        suite_a, report_a = rotate_blind_suite.build_round(
            round_id="2026-Q4-A",
            contract=self.contract,
            manifest=self.manifest,
            manifest_sha256="a" * 64,
        )
        suite_b, report_b = rotate_blind_suite.build_round(
            round_id="2026-Q4-A",
            contract=self.contract,
            manifest=self.manifest,
            manifest_sha256="a" * 64,
        )
        suite_c, report_c = rotate_blind_suite.build_round(
            round_id="2026-Q4-B",
            contract=self.contract,
            manifest=self.manifest,
            manifest_sha256="a" * 64,
        )
        self.assertEqual(
            json.dumps(suite_a, sort_keys=True), json.dumps(suite_b, sort_keys=True)
        )
        self.assertEqual(report_a, report_b)
        ids_a = [task["id"] for task in suite_a["tasks"]]
        ids_c = [task["id"] for task in suite_c["tasks"]]
        self.assertNotEqual(ids_a, ids_c)
        self.assertTrue(set(ids_a).isdisjoint(ids_c))
        self.assertEqual(len(ids_a), 16)
        self.assertEqual(len(set(ids_a)), 16)
        self.assertNotEqual(report_a["round_hash"], report_c["round_hash"])

    def test_explicit_variant_index_rotates_variants(self) -> None:
        suite_alpha, report_alpha = rotate_blind_suite.build_round(
            round_id="fixed-round",
            contract=self.contract,
            manifest=self.manifest,
            variant_index=0,
            manifest_sha256="b" * 64,
        )
        suite_beta, report_beta = rotate_blind_suite.build_round(
            round_id="fixed-round",
            contract=self.contract,
            manifest=self.manifest,
            variant_index=1,
            manifest_sha256="b" * 64,
        )
        self.assertTrue(
            all(
                "PRIVATE_ALPHA" in task["requirement"]
                for task in suite_alpha["tasks"]
            )
        )
        self.assertTrue(
            all("PRIVATE_BETA" in task["requirement"] for task in suite_beta["tasks"])
        )
        self.assertNotEqual(report_alpha["tasks"], report_beta["tasks"])
        self.assertTrue(
            all(
                item["task_id_hash"]
                for item in report_alpha["tasks"] + report_beta["tasks"]
            )
        )

    def test_redacted_report_never_contains_prompts_variants_or_private_paths(self) -> None:
        _, report = rotate_blind_suite.build_round(
            round_id="redaction-round",
            contract=self.contract,
            manifest=self.manifest,
            manifest_sha256="c" * 64,
        )
        rendered = json.dumps(report, ensure_ascii=False)
        self.assertNotIn("PRIVATE_ALPHA", rendered)
        self.assertNotIn("PRIVATE_BETA", rendered)
        self.assertNotIn("PRIVATE_GAMMA", rendered)
        self.assertNotIn("verify-", rendered)
        self.assertNotIn("private-test-seed", rendered)
        self.assertNotIn("private-holdout", rendered)
        self.assertNotIn("test-nonce", rendered)
        self.assertNotIn("private-manifest.json", rendered)
        self.assertFalse(report["redaction"]["contains_prompts"])
        self.assertFalse(report["redaction"]["contains_reference_patches"])
        self.assertEqual(report["selected_variant_count"], 16)

    def test_in_repository_manifest_is_rejected(self) -> None:
        manifest_path = ROOT / "harness" / "fixtures" / "should-not-be-used.json"
        with self.assertRaises(rotate_blind_suite.RotationError):
            rotate_blind_suite.rotate_from_files(
                manifest_path=manifest_path,
                contract_path=CONTRACT_PATH,
                round_id="round-1",
            )

    def test_external_manifest_file_works_and_suite_passes_contract_loader(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            manifest_path = pathlib.Path(temp_dir) / "private-manifest.json"
            manifest_path.write_text(
                json.dumps(self.manifest, ensure_ascii=False), encoding="utf-8"
            )
            suite, report = rotate_blind_suite.rotate_from_files(
                manifest_path=manifest_path,
                contract_path=CONTRACT_PATH,
                round_id="external-round",
            )
            suite_path = pathlib.Path(temp_dir) / "suite.json"
            suite_path.write_text(json.dumps(suite, ensure_ascii=False), encoding="utf-8")
            loaded = agent_eval.load_suite(suite_path)
            self.assertEqual(len(loaded["tasks"]), 16)
            self.assertEqual(loaded["visibility"], "rotating")
            self.assertEqual(len(report["manifest_sha256"]), 64)
            self.assertNotIn(temp_dir, json.dumps(report))

    def test_missing_manifest_variant_is_rejected(self) -> None:
        broken = _private_manifest(self.contract)
        first_family = self.contract["families"][0]["id"]
        broken["families"][first_family] = {"variants": []}
        with self.assertRaises(rotate_blind_suite.RotationError):
            rotate_blind_suite.build_round(
                round_id="broken-round",
                contract=self.contract,
                manifest=broken,
            )


if __name__ == "__main__":
    unittest.main()
