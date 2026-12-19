#!/usr/bin/env python3
"""Deterministic tests for harness.ci_metrics (offline; no network)."""

from __future__ import annotations

import copy
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import ci_metrics  # noqa: E402

FIXTURE_PATH = ROOT / "harness" / "fixtures" / "ci-metrics-v1.json"


def _run(iso: str) -> str:
    return iso


class CiMetricsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.fixture = ci_metrics.load_json(FIXTURE_PATH)

    def test_percentile_nearest_rank(self) -> None:
        self.assertIsNone(ci_metrics.percentile([], 50))
        self.assertEqual(ci_metrics.percentile([1, 2, 3, 4, 5], 50), 3)
        self.assertEqual(ci_metrics.percentile([1, 2, 3, 4, 5], 95), 5)
        self.assertEqual(ci_metrics.percentile([10, 20], 50), 10)
        self.assertEqual(ci_metrics.percentile([10, 20], 95), 20)

    def test_fixture_analysis_computes_expected_metrics(self) -> None:
        raw, receipts = ci_metrics.fixture_payload(clone := copy.deepcopy(self.fixture), ci_metrics.DEFAULT_WORKFLOWS)
        self.assertEqual(receipts, [])
        report = ci_metrics.analyze(raw, mode="fixture", receipts=receipts)
        self.assertEqual(report["sample_counts"]["workflow_runs"], 5)
        self.assertEqual(report["sample_counts"]["unique_run_ids"], 4)
        self.assertEqual(report["sample_counts"]["by_workflow"]["ci.yml"], 2)
        self.assertEqual(report["sample_counts"]["by_workflow_attempts"]["ci.yml"], 3)

        ci = report["metrics"]["workflows"]["ci.yml"]
        self.assertEqual(ci["samples"], 2)
        self.assertEqual(ci["unique_runs"], 2)
        self.assertEqual(ci["attempt_samples"], 3)
        self.assertEqual(ci["outcomes"]["success"], 2)
        self.assertEqual(ci["outcomes"]["failure"], 0)
        self.assertEqual(ci["outcomes"]["total"], 2)
        self.assertEqual(ci["outcomes"]["success_rate"], 1.0)
        self.assertEqual(ci["outcomes"]["failure_rate"], 0.0)
        self.assertEqual(ci["reruns"]["runs_with_attempt_gt_1"], 1)
        self.assertEqual(ci["reruns"]["failed_then_success_reruns"], 1)
        fast_gate = next(job for job in ci["jobs"] if job["name"] == "Fast Gate")
        self.assertEqual(fast_gate["samples"], 2)
        self.assertEqual(fast_gate["attempt_samples"], 3)
        self.assertEqual(fast_gate["outcomes"]["success"], 2)
        self.assertEqual(fast_gate["outcomes"]["failure"], 0)
        self.assertIsNotNone(ci["duration_seconds"]["p50"])
        self.assertIsNotNone(ci["duration_seconds"]["p95"])
        self.assertIsNotNone(ci["queue_seconds"]["p50"])

        cache = report["metrics"]["cache_hit"]
        self.assertEqual(cache["status"], "unavailable")
        self.assertIsNone(cache["value"])
        self.assertTrue(report["unavailable"])

        lead = report["metrics"]["lead_time"]
        self.assertEqual(lead["status"], "available")
        self.assertGreaterEqual(lead["samples"], 1)
        self.assertEqual(lead["by_target"]["sdk-release.yml"]["samples"], 1)

    def test_outcome_rate_handles_unknown_conclusion(self) -> None:
        result = ci_metrics._outcome_rate(
            [
                {"conclusion": "success"},
                {"conclusion": "failure"},
                {"conclusion": "cancelled"},
                {"conclusion": "skipped"},
                {"conclusion": None},
            ]
        )
        self.assertEqual(result["total"], 5)
        self.assertEqual(result["other"], 1)
        self.assertEqual(result["success_rate"], 0.2)
        self.assertEqual(result["failure_rate"], 0.2)
        self.assertEqual(result["cancel_rate"], 0.2)

    def test_empty_sample_produces_nulls_not_estimates(self) -> None:
        raw = {
            "repository": ci_metrics.REPO,
            "window_days": 30,
            "cutoff": "2026-11-19T00:00:00Z",
            "workflows": ["ci.yml"],
            "runs": [],
            "jobs": {},
        }
        report = ci_metrics.analyze(raw, mode="fixture", receipts=[])
        ci = report["metrics"]["workflows"]["ci.yml"]
        self.assertEqual(ci["samples"], 0)
        self.assertIsNone(ci["duration_seconds"]["p50"])
        self.assertIsNone(ci["outcomes"]["success_rate"])
        self.assertEqual(report["metrics"]["lead_time"]["status"], "unavailable")

    def test_blocked_fixture_is_structured_and_nonzero(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            path = pathlib.Path(temp_dir) / "blocked.json"
            out = pathlib.Path(temp_dir) / "out.json"
            path.write_text(
                json.dumps(
                    {
                        "repository": ci_metrics.REPO,
                        "runs": [],
                        "jobs": {},
                        "blocked": {
                            "reason": "gh is not authenticated",
                            "command": ["gh", "auth", "status"],
                            "exit_code": 1,
                        },
                    }
                ),
                encoding="utf-8",
            )
            proc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    "harness/ci_metrics.py",
                    "--fixture",
                    str(path),
                    "--json-out",
                    str(out),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc.returncode, 1)
            payload = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(payload["status"], "blocked")
            self.assertEqual(payload["blocked"]["exit_code"], 1)
            self.assertEqual(payload["blocked"]["command"], ["gh", "auth", "status"])

    def test_fixture_cli_pass_exit_zero(self) -> None:
        proc = subprocess.run(
            [
                sys.executable,
                "-B",
                "harness/ci_metrics.py",
                "--fixture",
                "harness/fixtures/ci-metrics-v1.json",
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        payload = json.loads(proc.stdout)
        self.assertEqual(payload["mode"], "fixture")
        self.assertEqual(payload["sample_counts"]["workflow_runs"], 5)
        self.assertIsNone(payload["blocked"])

    def test_live_collection_blocked_when_gh_missing(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            out = pathlib.Path(temp_dir) / "blocked.json"
            proc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    "harness/ci_metrics.py",
                    "--window",
                    "30",
                    "--gh",
                    str(pathlib.Path(temp_dir) / "missing-gh-binary"),
                    "--json-out",
                    str(out),
                ],
                cwd=ROOT,
                capture_output=True,
            )
            self.assertEqual(proc.returncode, 1)
            # CLI JSON must be UTF-8 even when Windows error text is localized.
            self.assertIn('"status": "blocked"', proc.stdout.decode("utf-8"))
            payload = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(payload["status"], "blocked")
            self.assertEqual(payload["blocked"]["exit_code"], 127)
            self.assertTrue(payload["blocked"]["reason"])
            self.assertTrue(payload["blocked"]["command"])

    def test_exact_workflow_filtering_does_not_mix_release_variants(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["runs"] = [
            {
                "_requested_workflow": "sdk-release.yml",
                "id": 4001,
                "run_attempt": 1,
                "name": "SDK Release",
                "path": ".github/workflows/sdk-release.yml",
                "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "status": "completed",
                "conclusion": "success",
                "created_at": "2026-12-04T10:00:00Z",
                "run_started_at": "2026-12-04T10:00:01Z",
                "updated_at": "2026-12-04T10:01:00Z",
            }
        ]
        fixture["jobs"] = {}
        raw, receipts = ci_metrics.fixture_payload(fixture, ["sdk-release.yml"])
        report = ci_metrics.analyze(raw, mode="fixture", receipts=receipts)
        self.assertEqual(list(report["metrics"]["workflows"]), ["sdk-release.yml"])
        self.assertEqual(report["sample_counts"]["workflow_runs"], 1)
        self.assertEqual(report["metrics"]["workflows"]["sdk-release.yml"]["samples"], 1)

    def test_failed_then_success_rerun_uses_unique_run_id_and_attempt_order(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["jobs"] = {}
        base = fixture["runs"][0]
        # The final attempt is a success, while an earlier attempt also failed.
        # Ordering must be by attempt number, not by JSON input order.
        fixture["runs"] = [
            {**base, "id": 5001, "run_attempt": 3, "conclusion": "success"},
            {**base, "id": 5001, "run_attempt": 1, "conclusion": "failure"},
            {**base, "id": 5001, "run_attempt": 2, "conclusion": "failure"},
        ]
        raw, receipts = ci_metrics.fixture_payload(fixture, ["ci.yml"])
        report = ci_metrics.analyze(raw, mode="fixture", receipts=receipts)
        reruns = report["metrics"]["workflows"]["ci.yml"]["reruns"]
        self.assertEqual(reruns["runs_with_attempt_gt_1"], 1)
        self.assertEqual(reruns["failed_then_success_reruns"], 1)
        self.assertEqual(reruns["max_attempt"], 3)

    def test_conclusive_rerun_counts_failure_then_success_once(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["jobs"] = {}
        base = fixture["runs"][0]
        fixture["runs"] = [
            {**base, "id": 5002, "run_attempt": 1, "conclusion": "failure"},
            {**base, "id": 5002, "run_attempt": 2, "conclusion": "success"},
            {**base, "id": 5002, "run_attempt": 3, "conclusion": "success"},
        ]
        raw, receipts = ci_metrics.fixture_payload(fixture, ["ci.yml"])
        report = ci_metrics.analyze(raw, mode="fixture", receipts=receipts)
        reruns = report["metrics"]["workflows"]["ci.yml"]["reruns"]
        self.assertEqual(reruns["runs_with_attempt_gt_1"], 1)
        self.assertEqual(reruns["failed_then_success_reruns"], 1)
        ci = report["metrics"]["workflows"]["ci.yml"]
        self.assertEqual(ci["samples"], 1)
        self.assertEqual(ci["attempt_samples"], 3)
        self.assertEqual(ci["outcomes"]["success"], 1)
        self.assertEqual(ci["outcomes"]["failure"], 0)

    def test_final_attempt_conclusion_wins_over_earlier_success(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["jobs"] = {}
        base = fixture["runs"][0]
        fixture["runs"] = [
            {**base, "id": 5003, "run_attempt": 1, "conclusion": "success"},
            {**base, "id": 5003, "run_attempt": 2, "conclusion": "failure"},
        ]
        raw, receipts = ci_metrics.fixture_payload(fixture, ["ci.yml"])
        report = ci_metrics.analyze(raw, mode="fixture", receipts=receipts)
        ci = report["metrics"]["workflows"]["ci.yml"]
        self.assertEqual(ci["samples"], 1)
        self.assertEqual(ci["attempt_samples"], 2)
        self.assertEqual(ci["outcomes"]["total"], 1)
        self.assertEqual(ci["outcomes"]["success"], 0)
        self.assertEqual(ci["outcomes"]["failure"], 1)
        self.assertEqual(ci["outcomes"]["success_rate"], 0.0)
        self.assertEqual(ci["outcomes"]["failure_rate"], 1.0)
        self.assertEqual(ci["reruns"]["runs_with_attempt_gt_1"], 1)

    def test_missing_run_field_blocks_instead_of_estimating(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["runs"][0].pop("updated_at")
        with tempfile.TemporaryDirectory() as temp_dir:
            fixture_path = pathlib.Path(temp_dir) / "missing-field.json"
            out = pathlib.Path(temp_dir) / "out.json"
            fixture_path.write_text(json.dumps(fixture), encoding="utf-8")
            proc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    "harness/ci_metrics.py",
                    "--fixture",
                    str(fixture_path),
                    "--json-out",
                    str(out),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc.returncode, 1)
            payload = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(payload["status"], "blocked")
            self.assertIn("updated_at", payload["blocked"]["reason"])

    def test_live_collection_supplements_historical_attempts(self) -> None:
        class FakeClient:
            def __init__(self) -> None:
                self.calls: list[str] = []
                self.receipts: list[dict] = []

            def api(self, endpoint: str, **_: object):
                self.calls.append(endpoint)
                if endpoint.endswith("/actions/workflows?per_page=100"):
                    return {"workflows": [
                        {"id": 11, "name": "CI", "path": ".github/workflows/ci.yml"},
                        {"id": 22, "name": "Release", "path": ".github/workflows/release.yml"},
                        {"id": 33, "name": "Auto Release", "path": ".github/workflows/auto-release.yml"},
                        {"id": 44, "name": "SDK Release", "path": ".github/workflows/sdk-release.yml"},
                    ]}
                if "/workflows/11/runs" in endpoint:
                    return {"total_count": 1, "workflow_runs": [{
                        "id": 9001, "run_attempt": 2, "name": "CI", "path": ".github/workflows/ci.yml",
                        "head_sha": "b" * 40, "status": "completed", "conclusion": "success",
                        "created_at": "2026-12-10T10:00:00Z", "run_started_at": "2026-12-10T10:00:05Z", "updated_at": "2026-12-10T10:10:05Z",
                    }]}
                if "/workflows/44/runs" in endpoint:
                    return {"total_count": 1, "workflow_runs": [{
                        "id": 9002, "run_attempt": 1, "name": "SDK Release", "path": ".github/workflows/sdk-release.yml",
                        "head_sha": "b" * 40, "status": "completed", "conclusion": "success",
                        "created_at": "2026-12-10T10:20:00Z", "run_started_at": "2026-12-10T10:20:05Z", "updated_at": "2026-12-10T10:30:05Z",
                    }]}
                if "/workflows/22/runs" in endpoint or "/workflows/33/runs" in endpoint:
                    return {"total_count": 0, "workflow_runs": []}
                if endpoint.endswith("/actions/runs/9001/attempts/1"):
                    return {
                        "id": 9001, "run_attempt": 1, "name": "CI", "path": ".github/workflows/ci.yml",
                        "head_sha": "b" * 40, "status": "completed", "conclusion": "failure",
                        "created_at": "2026-12-10T09:00:00Z", "run_started_at": "2026-12-10T09:00:05Z", "updated_at": "2026-12-10T09:10:05Z",
                    }
                if "/attempts/1/jobs" in endpoint:
                    return {"jobs": [{
                        "name": "Fast Gate", "status": "completed", "conclusion": "failure",
                        "created_at": "2026-12-10T09:00:10Z", "started_at": "2026-12-10T09:00:20Z", "completed_at": "2026-12-10T09:05:20Z",
                    }]}
                if "/attempts/2/jobs" in endpoint or "/attempts/1/jobs" in endpoint:
                    return {"jobs": [{
                        "name": "Fast Gate", "status": "completed", "conclusion": "success",
                        "created_at": "2026-12-10T10:00:10Z", "started_at": "2026-12-10T10:00:20Z", "completed_at": "2026-12-10T10:05:20Z",
                    }]}
                if endpoint.startswith("repos/5102a/aether-desk/commits/") and endpoint.endswith("/pulls"):
                    return [{"merged_at": "2026-12-10T08:50:00Z"}]
                raise AssertionError(f"unexpected endpoint: {endpoint}")

        client = FakeClient()
        raw = ci_metrics.collect_with_client(
            client,
            workflows=["ci.yml", "sdk-release.yml", "release.yml", "auto-release.yml"],
            window_days=30,
            now=ci_metrics._parse_timestamp("2026-12-19T00:00:00Z"),
            workers=1,
        )
        report = ci_metrics.analyze(raw, mode="live", receipts=raw.get("receipts", []))
        self.assertEqual(report["sample_counts"]["workflow_runs"], 3)
        self.assertEqual(report["sample_counts"]["unique_run_ids"], 2)
        ci = report["metrics"]["workflows"]["ci.yml"]
        self.assertEqual(ci["samples"], 1)
        self.assertEqual(ci["attempt_samples"], 2)
        self.assertEqual(ci["outcomes"]["success"], 1)
        self.assertEqual(ci["outcomes"]["failure"], 0)
        reruns = ci["reruns"]
        self.assertEqual(reruns["runs_with_attempt_gt_1"], 1)
        self.assertEqual(reruns["failed_then_success_reruns"], 1)
        self.assertTrue(any("/attempts/1" in endpoint for endpoint in client.calls))
        lead = report["metrics"]["lead_time"]
        self.assertEqual(lead["status"], "available")
        self.assertEqual(lead["by_target"]["sdk-release.yml"]["samples"], 1)

    def test_gh_client_invokes_read_only_api_and_strips_proxy_only_for_child(self) -> None:
        before = os.environ.get("HTTP_PROXY")
        completed = subprocess.CompletedProcess(
            args=["gh"],
            returncode=0,
            stdout=b'{"ok": true}',
            stderr=b"",
        )
        with mock.patch.dict(os.environ, {"HTTP_PROXY": "http://127.0.0.1:9", "HTTPS_PROXY": "http://127.0.0.1:9"}, clear=False):
            with mock.patch.object(ci_metrics.subprocess, "run", return_value=completed) as run_mock:
                client = ci_metrics.GhClient("gh", timeout=7, no_proxy=True)
                payload = client.api("repos/5102a/aether-desk/actions/workflows")
                self.assertEqual(payload, {"ok": True})
                called = run_mock.call_args
                self.assertEqual(called.args[0][:2], ["gh", "api"])
                self.assertEqual(called.args[0][-1], "repos/5102a/aether-desk/actions/workflows")
                self.assertNotIn("HTTP_PROXY", called.kwargs["env"])
                self.assertNotIn("HTTPS_PROXY", called.kwargs["env"])
                self.assertTrue(client.receipts[0]["read_only"])
                self.assertEqual(client.receipts[0]["exit_code"], 0)
        self.assertEqual(os.environ.get("HTTP_PROXY"), before)

    def test_gh_client_failure_is_structured_blocked(self) -> None:
        completed = subprocess.CompletedProcess(
            args=["gh"],
            returncode=1,
            stdout=b"",
            stderr=b"To get started with GitHub CLI, please run: gh auth login",
        )
        with mock.patch.object(ci_metrics.subprocess, "run", return_value=completed):
            client = ci_metrics.GhClient("gh")
            with self.assertRaises(ci_metrics.CollectorError) as caught:
                client.api("repos/5102a/aether-desk/actions/workflows")
            self.assertIn("not authenticated", str(caught.exception).lower())
            self.assertEqual(caught.exception.exit_code, 1)
            self.assertEqual(caught.exception.command[0], "gh")

    def test_structural_jobs_missing_field_blocks(self) -> None:
        fixture = copy.deepcopy(self.fixture)
        fixture["jobs"]["1001:1"]["jobs"][0].pop("started_at")
        raw, receipts = ci_metrics.fixture_payload(fixture, ["ci.yml"])
        with self.assertRaises(ci_metrics.CollectorError) as caught:
            ci_metrics.analyze(raw, mode="fixture", receipts=receipts)
        self.assertIn("started_at", str(caught.exception))

    def test_duplicate_json_key_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            path = pathlib.Path(temp_dir) / "dup.json"
            path.write_text('{"runs": [], "runs": []}', encoding="utf-8")
            with self.assertRaises(ci_metrics.CollectorError):
                ci_metrics.load_json(path)


if __name__ == "__main__":
    unittest.main()
