#!/usr/bin/env python3
"""Deterministic tests for the blind baseline runner (offline; no model calls)."""

from __future__ import annotations

import json
import pathlib
import re
import shutil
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


class _FakeOrcaClient:
    """Offline stand-in for the Orca CLI that plays the dispatched worker."""

    def __init__(self, repo_root: pathlib.Path) -> None:
        self.repo_root = repo_root
        self.created: list[tuple[str, str, pathlib.Path]] = []
        self.released: list[str] = []
        self.stopped: list[str] = []
        self.removed: list[tuple[str, str | None]] = []
        self.task_ids: dict[str, str] = {}
        self._counter = 0

    def create_worktree(self, *, name: str, branch: str) -> dict[str, str]:
        path = pathlib.Path(tempfile.mkdtemp(prefix="fake-orca-worktree-"))
        shutil.copytree(
            self.repo_root,
            path,
            dirs_exist_ok=True,
            ignore=run_blind_baseline.COPY_IGNORE,
        )
        self.created.append((name, branch, path))
        return {"path": str(path), "branch": branch, "head": "0" * 40, "id": "fake"}

    def start_worker(
        self, *, worktree_path: str, spec_path: str, title: str
    ) -> dict[str, str]:
        self._counter += 1
        dispatch_id = f"ctx_fake{self._counter:04d}"
        task_id = f"task_fake{self._counter:04d}"
        self.task_ids[dispatch_id] = task_id
        spec = pathlib.Path(spec_path).read_text(encoding="utf-8")
        match = re.search(r"VARIANT-[A-Za-z0-9_-]+", spec)
        if match is None:
            raise AssertionError("sealed spec file did not carry the requirement")
        artifact = pathlib.Path(worktree_path) / "target" / "out.txt"
        artifact.parent.mkdir(parents=True, exist_ok=True)
        artifact.write_text(match.group(0), encoding="utf-8")
        return {"dispatch_id": dispatch_id, "task_id": task_id, "state": "ready"}

    def wait_for_worker(self, *, dispatch_id: str, timeout_seconds: int) -> dict:
        payload = {
            "dispatchId": dispatch_id,
            "taskId": self.task_ids[dispatch_id],
            "state": "succeeded",
            "stage": "settled",
            "liveness": "live",
            "settings": {
                "configured": {"model": "deepseek-v4.1-flash", "effort": "high"},
                "runtime": {
                    "model": "deepseek-v4.1-flash",
                    "effort": "high",
                    "source": "admitted",
                },
            },
        }
        return {
            "state": "succeeded",
            "stage": "settled",
            "payload": payload,
            "duration_seconds": 1.5,
            "timed_out": False,
            "fenced": False,
            "fence_reason": None,
            "human_wait": False,
        }

    def stop_worker(self, dispatch_id: str) -> None:
        self.stopped.append(dispatch_id)

    def release_worker(self, dispatch_id: str) -> None:
        self.released.append(dispatch_id)

    def remove_worktree(
        self, *, worktree_path: str, branch: str | None, repo_root: pathlib.Path
    ) -> list[str]:
        shutil.rmtree(worktree_path, ignore_errors=True)
        self.removed.append((str(worktree_path), branch))
        return []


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

    def test_setup_mutation_preserves_crlf_line_endings(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            workspace = pathlib.Path(temp_dir)
            target = workspace / "sample.txt"
            original = b"alpha\r\nbeta\r\n"
            target.write_bytes(original)
            task = {
                "setup_mutation": [
                    {"path": "sample.txt", "old": "alpha\r\nbeta", "replace": "alpha\r\ngamma"}
                ]
            }
            run_blind_baseline._apply_setup_mutation(workspace, task)
            self.assertEqual(target.read_bytes(), b"alpha\r\ngamma\r\n")

    def test_snapshot_files_ignores_line_ending_style(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = pathlib.Path(temp_dir)
            (root / "lf.txt").write_bytes(b"one\ntwo\n")
            (root / "crlf.txt").write_bytes(b"one\r\ntwo\r\n")
            snapshot = run_blind_baseline._snapshot_files(root)
            self.assertEqual(snapshot["lf.txt"], snapshot["crlf.txt"])

    def test_snapshot_files_prunes_ignored_directories(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = pathlib.Path(temp_dir)
            (root / "keep" / "nested.txt").parent.mkdir(parents=True)
            (root / "keep" / "nested.txt").write_text("kept", encoding="utf-8")
            for ignored in ("target", "node_modules", "dist", "coverage"):
                path = root / ignored / "deep" / "cached.bin"
                path.parent.mkdir(parents=True)
                path.write_bytes(b"ignored")
            (root / "keep" / "target").write_text("file named target", encoding="utf-8")
            snapshot = run_blind_baseline._snapshot_files(root)
            self.assertEqual(sorted(snapshot), ["keep/nested.txt"])

    def test_workspace_changed_files_reuses_cached_repo_snapshot(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = pathlib.Path(temp_dir)
            repo = root / "repo"
            workspace = root / "workspace"
            repo.mkdir()
            workspace.mkdir()
            (repo / "same.txt").write_text("same\n", encoding="utf-8")
            (workspace / "same.txt").write_text("same\n", encoding="utf-8")
            (workspace / "added.txt").write_text("added\n", encoding="utf-8")
            snapshot = run_blind_baseline._snapshot_files(repo)
            with mock.patch.object(
                run_blind_baseline,
                "_snapshot_repo_files",
                side_effect=AssertionError("pristine repo must not be rescanned"),
            ):
                changed = run_blind_baseline.workspace_changed_files(
                    workspace, repo_snapshot=snapshot
                )
            self.assertEqual(changed, ["added.txt"])
            with mock.patch.object(
                run_blind_baseline,
                "_snapshot_repo_files",
                return_value=snapshot,
            ):
                self.assertEqual(
                    run_blind_baseline.workspace_changed_files(workspace),
                    ["added.txt"],
                )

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


    def test_orca_dispatch_mode_binds_trusted_receipt_and_cleans_up(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            manifest_path = self._write_manifest(temp)
            output_dir = temp / "out"
            client = _FakeOrcaClient(ROOT)
            report = run_blind_baseline.run_baseline(
                manifest_path=manifest_path,
                contract_path=CONTRACT_PATH,
                round_id="orca-round",
                families=["sdk-migration-and-docs"],
                seed=None,
                output_dir=output_dir,
                max_executor_seconds=30,
                execution_mode=run_blind_baseline.ORCA_EXECUTION_MODE,
                orca_client=client,
            )
            task = report["tasks"][0]
            self.assertEqual(task["independent_decision"], "pass")
            self.assertTrue(task["evaluation"]["passed"])
            self.assertEqual(task["evaluation"]["telemetry_status"], "trusted_match")
            self.assertEqual(report["model"]["execution_path"], "orca-orchestration-dispatch")
            self.assertEqual(report["model"]["runtime"]["source"], "orca-worker-show-runtime")
            self.assertEqual(report["metrics"]["trusted_telemetry_match_rate"], 1.0)
            self.assertEqual(report["metrics"]["unverified_tasks"], 0)
            self.assertEqual(report["metrics"]["model_effort_receipt_match_rate"], 1.0)
            self.assertFalse(report["formal_round_complete"])
            self.assertEqual(
                task["local_codex_runtime"]["status"], "not_applicable_orca_dispatch"
            )
            receipt = output_dir / task["orchestration_dispatch"]["receipt_path"]
            self.assertTrue(receipt.is_file())
            self.assertEqual(client.released, [task["executor"]["dispatch_id"]])
            self.assertEqual(len(client.removed), 1)
            self.assertFalse(pathlib.Path(client.removed[0][0]).exists())
            self.assertNotIn("VARIANT-", json.dumps(report, ensure_ascii=False))

    def test_orca_mode_refuses_external_receipts_and_executor_overrides(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            temp = pathlib.Path(temp_dir)
            manifest_path = self._write_manifest(temp)
            client = _FakeOrcaClient(ROOT)
            with self.assertRaises(run_blind_baseline.BaselineError):
                run_blind_baseline.run_baseline(
                    manifest_path=manifest_path,
                    contract_path=CONTRACT_PATH,
                    round_id="orca-round",
                    families=["sdk-migration-and-docs"],
                    seed=None,
                    output_dir=temp / "out",
                    max_executor_seconds=30,
                    execution_mode=run_blind_baseline.ORCA_EXECUTION_MODE,
                    orca_client=client,
                    orchestration_sources=["ctx_external"],
                )
            manifest = _manifest(self.contract)
            family = next(
                f for f in self.contract["families"] if f["id"] == "sdk-migration-and-docs"
            )
            manifest["families"][family["id"]]["variants"][0]["executor_command"] = [
                sys.executable,
                "-c",
                "pass",
            ]
            override_manifest = temp / "override-manifest.json"
            override_manifest.write_text(
                json.dumps(manifest, ensure_ascii=False), encoding="utf-8"
            )
            with self.assertRaises(run_blind_baseline.BaselineError):
                run_blind_baseline.run_baseline(
                    manifest_path=override_manifest,
                    contract_path=CONTRACT_PATH,
                    round_id="orca-round",
                    families=["sdk-migration-and-docs"],
                    seed=None,
                    output_dir=temp / "out2",
                    max_executor_seconds=30,
                    execution_mode=run_blind_baseline.ORCA_EXECUTION_MODE,
                    orca_client=client,
                )
            self.assertEqual(client.created, [])

    def test_formal_round_completeness_and_placeholder_detection(self) -> None:
        contract = self.contract
        families = [family["id"] for family in contract["families"]]
        tasks = [
            {
                "id": f"task-{index}",
                "family_id": family["id"],
                "category": family["category"],
                "requirement": "Do the sealed work.",
                "verification_commands": [["python", "-B", "-c", "assert True"]],
            }
            for index, family in enumerate(contract["families"])
        ]
        results = [{} for _ in tasks]
        self.assertTrue(
            run_blind_baseline._formal_round_complete(
                contract=contract,
                tasks=tasks,
                results=results,
                selected=set(families),
            )
        )
        self.assertFalse(
            run_blind_baseline._formal_round_complete(
                contract=contract,
                tasks=tasks,
                results=results[:-1],
                selected=set(families),
            )
        )
        self.assertFalse(
            run_blind_baseline._formal_round_complete(
                contract=contract,
                tasks=tasks,
                results=results,
                selected=set(families[:-1]),
            )
        )
        placeholder = dict(tasks[0])
        placeholder["requirement"] = "Reserved placeholder variant; not executed."
        self.assertTrue(run_blind_baseline._is_placeholder_task(placeholder))
        noop = dict(tasks[0])
        noop["verification_commands"] = [["python", "-B", "-c", "raise SystemExit(0)"]]
        self.assertTrue(run_blind_baseline._is_placeholder_task(noop))
        self.assertFalse(run_blind_baseline._is_placeholder_task(tasks[0]))


if __name__ == "__main__":
    unittest.main()
