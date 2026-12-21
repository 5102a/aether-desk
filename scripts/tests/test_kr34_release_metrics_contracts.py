"""Contract tests for scripts/kr34_release_metrics.py (stdlib only, offline)."""

from __future__ import annotations

import copy
import json
import pathlib
import runpy
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts" / "kr34_release_metrics.py"
FIXTURE = REPO_ROOT / "harness" / "fixtures" / "kr34-release-evidence-20261221.json"


def load_module():
    return runpy.run_path(str(SCRIPT))


class Kr34ReleaseMetricsContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.mod = load_module()
        cls.snapshot = cls.mod["_load_snapshot"](FIXTURE)

    def test_fixture_checksum_and_provenance_are_fully_covered(self) -> None:
        report = self.mod["build_report"](self.snapshot)
        assets = report["assets"]
        self.assertEqual(
            assets["checksum_totals"],
            {"covered_assets": 49, "total_assets": 49, "coverage_pct": 100.0},
        )
        self.assertEqual(
            assets["provenance_totals"]["tags"], ["v0.8.5", "sdk-v0.8.5", "v0.8.4"]
        )
        self.assertEqual(assets["provenance_totals"]["attested_assets"], 49)
        self.assertEqual(assets["provenance_totals"]["total_assets"], 49)
        self.assertEqual(assets["provenance_totals"]["coverage_pct"], 100.0)
        by_tag = {item["tag"]: item for item in assets["releases"]}
        self.assertEqual(by_tag["v0.8.5"]["assets"], 18)
        self.assertEqual(by_tag["v0.8.5"]["attested_assets"], 18)
        self.assertEqual(by_tag["sdk-v0.8.5"]["assets"], 13)
        self.assertEqual(by_tag["sdk-v0.8.5"]["attested_assets"], 13)
        self.assertEqual(by_tag["v0.8.4"]["assets"], 18)
        self.assertEqual(by_tag["v0.8.4"]["attested_assets"], 18)
        latest_tags = {item["tag"] for item in assets["latest_manifests"]}
        self.assertEqual(latest_tags, {"v0.8.5", "v0.8.4"})

    def test_app_release_metrics_use_nearest_rank_and_small_sample_verdict(self) -> None:
        report = self.mod["build_report"](self.snapshot)
        app = report["timings"]["app_releases"]
        self.assertEqual(app["n"], 6)
        self.assertEqual(app["p50_minutes"], 25.63)
        self.assertEqual(app["p95_minutes"], 30.77)
        self.assertTrue(app["within_targets"])
        self.assertEqual(app["verdict"], "OBSERVED_PASS_SMALL_SAMPLE")
        strict = report["timings"]["app_releases_strict_success"]
        self.assertEqual(strict["n"], 4)
        self.assertEqual(strict["verdict"], "OBSERVED_PASS_SMALL_SAMPLE")

    def test_percentiles_and_sample_guards(self) -> None:
        nearest_rank = self.mod["nearest_rank"]
        self.assertEqual(nearest_rank([10, 20, 30, 40, 50], 50), 30)
        self.assertEqual(nearest_rank([10, 20, 30, 40, 50], 95), 50)
        self.assertEqual(nearest_rank([7], 95), 7)
        summarize = self.mod["summarize_minutes"]
        passed = summarize([{"minutes": 1.0, "tag": "t"}] * 20, 2, 2, 20)
        self.assertEqual(passed["verdict"], "PASS")
        failed = summarize([{"minutes": 3.0, "tag": "t"}] * 20, 2, 2, 20)
        self.assertEqual(failed["verdict"], "FAIL")
        with self.assertRaises(self.mod["SnapshotError"]):
            summarize([], 2, 2, 20)
        with self.assertRaises(self.mod["SnapshotError"]):
            nearest_rank([], 50)

    def test_fixture_records_real_attempts_and_current_provenance_summary(self) -> None:
        app_attempts = {
            item["run_id"]: item["attempt"] for item in self.snapshot["app_releases"]
        }
        self.assertEqual(
            app_attempts,
            {
                50231988133: 1,
                50295670510: 1,
                50303600154: 3,
                50327843922: 2,
                50344357732: 2,
                50582374805: 1,
            },
        )
        sdk_attempts = {
            item["tag"]: item["attempt"] for item in self.snapshot["sdk_releases"]
        }
        self.assertEqual(
            {tag: sdk_attempts[tag] for tag in ("sdk-v0.8.2", "sdk-v0.8.3", "sdk-v0.8.4")},
            {"sdk-v0.8.2": 3, "sdk-v0.8.3": 2, "sdk-v0.8.4": 2},
        )
        report = self.mod["build_report"](self.snapshot)
        provenance = report["assets"]["provenance_totals"]
        summary = report["signing_surfaces"]["github_attest_build_provenance"]
        self.assertIn(
            f"{provenance['attested_assets']}/{provenance['total_assets']}",
            summary,
        )
        self.assertNotIn("31/31", summary)

    def test_tampered_checksum_entry_fails_closed(self) -> None:
        snapshot = copy.deepcopy(self.snapshot)
        snapshot["releases_verified"][0]["sums_entries"]["latest.json"] = "0" * 64
        with self.assertRaises(self.mod["VerificationError"]):
            self.mod["build_report"](snapshot)

    def test_missing_checksum_entry_fails_closed(self) -> None:
        snapshot = copy.deepcopy(self.snapshot)
        del snapshot["releases_verified"][0]["sums_entries"]["LICENSE-MIT"]
        with self.assertRaises(self.mod["VerificationError"]):
            self.mod["build_report"](snapshot)

    def test_unattested_asset_fails_closed(self) -> None:
        snapshot = copy.deepcopy(self.snapshot)
        for asset in snapshot["releases_verified"][0]["assets"]:
            if asset["name"].endswith(".apk"):
                asset["attestations"] = 0
        with self.assertRaises(self.mod["VerificationError"]):
            self.mod["build_report"](snapshot)

    def test_latest_manifest_commit_mismatch_fails_closed(self) -> None:
        snapshot = copy.deepcopy(self.snapshot)
        snapshot["latest_manifests"]["v0.8.5"]["commit"] = "0" * 40
        with self.assertRaises(self.mod["VerificationError"]):
            self.mod["build_report"](snapshot)

    def test_non_utc_timestamp_fails_closed(self) -> None:
        with self.assertRaises(self.mod["SnapshotError"]):
            self.mod["parse_utc"]("2026-12-20T05:10:33", "field")
        with self.assertRaises(self.mod["SnapshotError"]):
            self.mod["minutes_between"](
                "2026-12-20T05:10:33Z", "2026-12-20T05:10:32Z", "negative"
            )

    def test_cli_self_test_and_tampered_snapshot_exit_codes(self) -> None:
        ok = subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), "--self-test"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("SELF-TEST PASS", ok.stdout)

        with tempfile.TemporaryDirectory() as tmp:
            tampered = copy.deepcopy(self.snapshot)
            tampered["releases_verified"][0]["sums_entries"]["latest.json"] = "f" * 64
            path = pathlib.Path(tmp) / "tampered.json"
            path.write_text(json.dumps(tampered), encoding="utf-8")
            bad = subprocess.run(
                [sys.executable, "-I", "-B", str(SCRIPT), "--snapshot", str(path)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(bad.returncode, 1)
            self.assertIn("FAIL:", bad.stderr)


if __name__ == "__main__":
    unittest.main()
