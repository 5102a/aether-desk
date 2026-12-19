#!/usr/bin/env python3
"""Deterministic tests for the blind baseline runner (offline; no model calls)."""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import agent_eval, run_blind_baseline, rotate_blind_suite  # noqa: E402

CONTRACT_PATH = ROOT / "harness" / "suites" / "okr-blind-rotation-v1.contract.json"


def _manifest(contract: dict, *, second_variant: bool = False) -> dict:
    """Minimal private manifest: 16 families, each with deterministic checks."""

    families: dict[str, dict] = {}
    for family in contract["families"]:
        variant_count = 2 if second_variant else 1
        variants = []
        for index in range(variant_count):
            marker = f"VARIANT-{family['id']}-{index}"
            variants.append(
                {
                    "variant_id": f"v{index}",
                    "requirement": f"Write marker {marker} to target/out.txt and finish.",
                    "verification_commands": [
                        [
                            sys.executable,
                            "-B",
                            "-c",
                            (
                                "from pathlib import Path; "
                                f"assert '{marker}' in Path('target/out.txt').read_text(encoding='utf-8')"
                            ),
                        ]
                    ],
                    "required_artifacts": ["target/out.txt"],
                    "allowed_changed_files": [],
                }
            )
        families[family["id"]] = {"variants": variants}
    return {
        "contract_id": contract["contract_id"],
        "contract_version": contract["contract_version"],
        "seed": "runner-test",
        "round_namespace": "runner-namespace",
        "nonce": "runner-nonce",
        "families": families,
    }


class RunBlindBaselineTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.contract = agent_eval.load_rotation_contract(CONTRACT_PATH)

    def _write_manifest(self, temp: pathlib.Path, *, second_variant: bool = False) -> pathlib.Path:
        path = temp / "private-manifest.json"
        path.write_text(
            json.dumps(_manifest(self.contract, second_variant=second_variant), ensure_ascii=False),
            encoding="utf-8",
        )
        return path

    def test_direct_cli_help_and_import(self) -> None:
        proc = __import__("subprocess").run(
            [sys.executable, "-B", "harness/run_blind_baseline.py", "--help"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("--variant-index", proc.stdout)

    def test_missing_model_session_keeps_telemetry_unverified(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            self.assertIsNone(
                run_blind_baseline.find_codex_session_file(
                    thread_id="missing-thread",
                    sessions_root=temp,
                )
            )
            # A session with a different id must never be selected by mtime.
            session = temp / "2026" / "session.jsonl"
            session.parent.mkdir(parents=True)
            session.write_text(
                json.dumps(
                    {
                        "type": "session_meta",
                        "payload": {"id": "different-thread", "provenance": {"model": "other"}},
                    }
                ),
                encoding="utf-8",
            )
            self.assertIsNone(
                run_blind_baseline.find_codex_session_file(
                    thread_id="wanted-thread",
                    sessions_root=temp,
                )
            )

    def test_exact_session_match_is_accepted(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            session = temp / "nested" / "session.jsonl"
            session.parent.mkdir(parents=True)
            session.write_text(
                json.dumps(
                    {
                        "type": "session_meta",
                        "payload": {
                            "id": "exact-thread",
                            "cli_version": "0.179.0",
                            "provenance": {"model": "deepseek-v4.1-flash"},
                        },
                    }
                )
                + "\n"
                + json.dumps(
                    {
                        "type": "turn_context",
                        "payload": {
                            "model": "deepseek-v4.1-flash",
                            "reasoning_effort": "high",
                        },
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            found = run_blind_baseline.find_codex_session_file(
                thread_id="exact-thread",
                sessions_root=temp,
            )
            self.assertEqual(found, session)
            meta = run_blind_baseline.parse_codex_session_metadata(session)
            self.assertEqual(meta["model"], "deepseek-v4.1-flash")
            self.assertEqual(meta["effort"], "high")
            self.assertEqual(meta["session_id"], "exact-thread")

    def test_token_total_uses_primary_counts_without_double_counting_subsets(self) -> None:
        self.assertEqual(
            run_blind_baseline._token_total(
                {
                    "input_tokens": 2710025,
                    "cached_input_tokens": 2294144,
                    "cache_write_input_tokens": 0,
                    "output_tokens": 3521,
                    "reasoning_output_tokens": 933,
                }
            ),
            2713546,
        )
        self.assertEqual(
            run_blind_baseline._token_total(
                {
                    "input_tokens": 1567387,
                    "cached_input_tokens": 1149184,
                    "output_tokens": 3077,
                    "reasoning_output_tokens": 1490,
                }
            ),
            1570464,
        )
        self.assertEqual(
            run_blind_baseline._token_total(
                {
                    "total_tokens": 5000,
                    "input_tokens": 4000,
                    "output_tokens": 1000,
                    "cached_input_tokens": 3000,
                    "reasoning_output_tokens": 500,
                }
            ),
            5000,
        )
        self.assertEqual(
            run_blind_baseline._token_total(
                {
                    "prompt_tokens": 120,
                    "completion_tokens": 30,
                    "cached_input_tokens": 80,
                    "reasoning_output_tokens": 10,
                }
            ),
            150,
        )
        self.assertIsNone(
            run_blind_baseline._token_total(
                {"cached_input_tokens": 3000, "reasoning_output_tokens": 500}
            )
        )
        self.assertIsNone(run_blind_baseline._token_total(None))

    def test_historical_baseline_uses_corrected_evidence_and_token_balances(self) -> None:
        baseline_path = (
            ROOT / "harness" / "baselines" / "okr-m3-blind-baseline-20261219.json"
        )
        baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
        self.assertAlmostEqual(
            baseline["metrics"]["evidence_completeness"], 2 / 3
        )
        tasks = {task["task_id"]: task for task in baseline["tasks"]}
        failed = tasks["sdk-connect-target-contract-419454f23449"]
        self.assertFalse(failed["required_artifacts_present"])
        self.assertFalse(failed["evaluation"]["evidence_complete"])
        self.assertIn("missing_required_artifact", failed["evaluation"]["violations"])
        for item in failed["verifier_evidence"]:
            self.assertNotEqual(item.get("artifact_path"), item.get("log_path"))
            self.assertIsNone(item.get("artifact_path"))
        for item in failed["evaluation"]["evidence"]:
            self.assertEqual(item.get("artifact_path"), "missing")
        self.assertEqual(failed["evaluation"]["violations"].count("missing_required_artifact"), 1)
        expected_tokens = {
            "sdk-design-token-contract-60dc71172d53": 2713546,
            "sdk-migration-and-docs-a9dedb2de2fb": 1570464,
        }
        for task_id, expected in expected_tokens.items():
            task = tasks[task_id]
            self.assertEqual(task["executor"]["token_usage"], expected)
            self.assertEqual(task["evaluation"]["token_usage"], expected)
            self.assertEqual(task["evaluation"]["receipt_telemetry"]["token_usage"], expected)
        self.assertIsNone(failed["executor"]["token_usage"])
        self.assertIsNone(failed["evaluation"]["token_usage"])
        self.assertEqual(baseline["metrics"]["trusted_telemetry_match_rate"], 0.0)
        self.assertEqual(baseline["metrics"]["unverified_tasks"], 3)
        self.assertEqual(baseline["metrics"]["untrusted_mismatch_tasks"], 0)
        self.assertFalse(baseline["formal_round_complete"])

    def test_parse_codex_jsonl_keeps_last_usage_without_summing_subset_events(self) -> None:
        stdout = "\n".join(
            [
                json.dumps({"type": "thread.started", "thread_id": "thread-1"}),
                json.dumps(
                    {
                        "type": "turn.completed",
                        "usage": {
                            "input_tokens": 100,
                            "cached_input_tokens": 60,
                            "output_tokens": 20,
                            "reasoning_output_tokens": 5,
                        },
                    }
                ),
                json.dumps(
                    {
                        "type": "turn.completed",
                        "usage": {
                            "input_tokens": 120,
                            "cached_input_tokens": 80,
                            "output_tokens": 30,
                            "reasoning_output_tokens": 10,
                        },
                    }
                ),
            ]
        )
        parsed = run_blind_baseline.parse_codex_jsonl(stdout)
        self.assertEqual(parsed["thread_id"], "thread-1")
        self.assertEqual(
            parsed["usage"],
            {
                "input_tokens": 120,
                "cached_input_tokens": 80,
                "output_tokens": 30,
                "reasoning_output_tokens": 10,
            },
        )
        self.assertEqual(run_blind_baseline._token_total(parsed["usage"]), 150)

    def test_variant_index_propagates_and_setup_mutation_applies_in_temp_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            manifest_path = self._write_manifest(temp, second_variant=True)
            output_dir = temp / "out"
            with mock.patch.object(
                run_blind_baseline,
                "_prepare_workspace",
                side_effect=run_blind_baseline._prepare_workspace,
            ) as prepare:
                report = run_blind_baseline.run_baseline(
                    manifest_path=manifest_path,
                    contract_path=CONTRACT_PATH,
                    round_id="variant-round",
                    families=["sdk-migration-and-docs"],
                    seed=None,
                    variant_index=1,
                    output_dir=output_dir,
                    max_executor_seconds=10,
                    codex_command_override=[sys.executable],
                )
            self.assertEqual(prepare.call_count, 1)
            self.assertEqual(report["executed_tasks"], 1)
            self.assertFalse(report["formal_round_complete"])
            self.assertEqual(report["tasks"][0]["variant_id_hash"], run_blind_baseline.hashlib_sha256(b"v1")[:12])
            # The executor is a fake Python command; it must fail closed, not pass.
            self.assertEqual(report["tasks"][0]["independent_decision"], "fail")
            self.assertFalse(report["tasks"][0]["evaluation"]["passed"])

    def test_report_is_redacted_and_fail_closed_on_all_policy_failures(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            contract = self.contract
            manifest = _manifest(contract)
            family = next(
                f for f in contract["families"] if f["id"] == "sdk-migration-and-docs"
            )
            variant = manifest["families"][family["id"]]["variants"][0]
            variant.update(
                {
                    "setup_mutation": [
                        {
                            "path": "docs/AGENT_EVAL_HARNESS.md",
                            "old": "# Agent",
                            "replace": "# TAMPERED_BY_SETUP",
                        }
                    ],
                    "forbidden_changed_files": ["docs/AGENT_EVAL_HARNESS.md"],
                    "allowed_changed_files": [],
                    "expected_contains": [
                        {
                            "path": "docs/AGENT_EVAL_HARNESS.md",
                            "contains": "NOT_PRESENT_PRIVATE_NEEDLE",
                        }
                    ],
                }
            )
            manifest_path = temp / "private-manifest.json"
            manifest_path.write_text(json.dumps(manifest, ensure_ascii=False), encoding="utf-8")
            output_dir = temp / "out"
            report = run_blind_baseline.run_baseline(
                manifest_path=manifest_path,
                contract_path=CONTRACT_PATH,
                round_id="fail-closed-round",
                families=["sdk-migration-and-docs"],
                seed=None,
                output_dir=output_dir,
                max_executor_seconds=10,
                codex_command_override=[sys.executable],
            )
            rendered = json.dumps(report, ensure_ascii=False)
            for forbidden in (
                "NOT_PRESENT_PRIVATE_NEEDLE",
                "TAMPERED_BY_SETUP",
                str(temp),
                "Raw child output",
            ):
                self.assertNotIn(forbidden, rendered)
            task = report["tasks"][0]
            self.assertEqual(task["independent_decision"], "fail")
            self.assertFalse(task["evaluation"]["passed"])
            self.assertIn("docs/AGENT_EVAL_HARNESS.md", task["forbidden_changes"])
            self.assertFalse(task["required_artifacts_present"])
            self.assertFalse(task["content_checks"][0]["passed"])
            self.assertFalse(task["evaluation"]["evidence_complete"])
            self.assertLess(report["metrics"]["evidence_completeness"], 1.0)
            self.assertTrue(
                all(
                    item.get("artifact_path") is None
                    or item.get("artifact_path") != item.get("log_path")
                    for item in task["verifier_evidence"]
                )
            )
            self.assertFalse(report["redaction"]["contains_prompts"])
            self.assertFalse(report["redaction"]["contains_verifier_commands"])
            log_text = (output_dir / task["verifier_evidence"][0]["log_path"]).read_text(
                encoding="utf-8"
            )
            self.assertNotIn("TAMPERED_BY_SETUP", log_text)
            self.assertIn("Raw child output intentionally omitted", log_text)


if __name__ == "__main__":
    unittest.main()
