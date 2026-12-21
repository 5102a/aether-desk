#!/usr/bin/env python3
"""Compute KR3.4 release-efficiency evidence from a saved read-only snapshot.

Reads a JSON snapshot (default: harness/fixtures/kr34-release-evidence-20261221.json)
and never performs network, git, or subprocess calls. Computes:

  1. App release duration (caller run created_at -> GitHub Release published_at),
     nearest-rank P50/P95 vs 30/60 minute targets, with a small-sample guard.
  2. SDK stable/canary release durations and historical direct release.yml runs.
  3. No-op short-run skip-path statistics (context only for duplicate build cost).
  4. Release asset integrity: SHA256SUMS coverage vs GitHub release asset digests,
     latest.json consistency, and GitHub build attestation coverage when recorded.

Exit codes:
  0  report computed and all recorded asset checks passed
  1  malformed snapshot or asset/provenance verification failure
  2  --strict and at least one release-time gate verdict is not PASS
"""

from __future__ import annotations

import argparse
import copy
import json
import math
import pathlib
import re
import sys
from datetime import datetime, timezone
from typing import Any

DEFAULT_SNAPSHOT = (
    pathlib.Path(__file__).resolve().parents[1]
    / "harness"
    / "fixtures"
    / "kr34-release-evidence-20261221.json"
)
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


class SnapshotError(ValueError):
    """Raised when the snapshot is malformed or incomplete."""


class VerificationError(ValueError):
    """Raised when release assets, checksums, manifest, or attestations fail."""


def _require(condition: bool, message: str) -> None:
    if not condition:
        raise SnapshotError(message)


def parse_utc(value: Any, field: str) -> datetime:
    if not isinstance(value, str) or not value.endswith("Z"):
        raise SnapshotError(f"{field}: expected UTC timestamp ending in 'Z', got {value!r}")
    try:
        parsed = datetime.fromisoformat(value[:-1] + "+00:00")
    except ValueError as exc:
        raise SnapshotError(f"{field}: invalid ISO timestamp {value!r}") from exc
    if parsed.tzinfo is None:
        raise SnapshotError(f"{field}: timestamp is missing timezone {value!r}")
    return parsed.astimezone(timezone.utc)


def minutes_between(start: str, end: str, label: str) -> float:
    delta = (parse_utc(end, f"{label}.end") - parse_utc(start, f"{label}.start")).total_seconds() / 60.0
    if delta < 0:
        raise SnapshotError(f"{label}: end precedes start ({start} -> {end})")
    return delta


def seconds_between(start: str, end: str, label: str) -> float:
    return minutes_between(start, end, label) * 60.0


def nearest_rank(values: list[float], pct: float) -> float:
    if not 0 < pct <= 100:
        raise ValueError(f"percentile must be in (0, 100], got {pct}")
    if not values:
        raise SnapshotError("cannot compute percentile of an empty sample")
    ordered = sorted(values)
    rank = max(1, math.ceil(pct / 100.0 * len(ordered)))
    return float(ordered[rank - 1])


def summarize_minutes(
    samples: list[dict[str, Any]],
    p50_target: float,
    p95_target: float,
    min_samples: int,
) -> dict[str, Any]:
    if not samples:
        raise SnapshotError("cannot summarize an empty release sample")
    values = [float(item["minutes"]) for item in samples]
    p50 = nearest_rank(values, 50)
    p95 = nearest_rank(values, 95)
    n = len(values)
    within_targets = p50 <= p50_target and p95 <= p95_target
    if n < min_samples:
        verdict = "OBSERVED_PASS_SMALL_SAMPLE" if within_targets else "OBSERVED_FAIL_SMALL_SAMPLE"
    else:
        verdict = "PASS" if within_targets else "FAIL"
    return {
        "n": n,
        "p50_minutes": round(p50, 2),
        "p95_minutes": round(p95, 2),
        "min_minutes": round(min(values), 2),
        "max_minutes": round(max(values), 2),
        "p50_target_minutes": p50_target,
        "p95_target_minutes": p95_target,
        "min_samples_for_freeze": min_samples,
        "within_targets": within_targets,
        "verdict": verdict,
        "samples": sorted(samples, key=lambda item: item["minutes"]),
    }


def _load_snapshot(path: pathlib.Path) -> dict[str, Any]:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except OSError as exc:
        raise SnapshotError(f"cannot read snapshot {path}: {exc}") from exc
    except json.JSONDecodeError as exc:
        raise SnapshotError(f"snapshot {path} is not valid JSON: {exc}") from exc
    _require(isinstance(data, dict), "snapshot root must be a JSON object")
    _require(data.get("schema") == "aetherdesk.kr34-release-evidence/v1", "unsupported snapshot schema")
    return data


def _samples(entries: Any, name: str, *, require_publish_success: bool = False) -> list[dict[str, Any]]:
    _require(isinstance(entries, list) and entries, f"{name}: expected non-empty list")
    result: list[dict[str, Any]] = []
    for index, entry in enumerate(entries):
        _require(isinstance(entry, dict), f"{name}[{index}]: expected object")
        for key in ("tag", "run_id", "run_created_at", "published_at"):
            _require(key in entry, f"{name}[{index}]: missing {key}")
        if require_publish_success:
            _require(
                entry.get("publish_job_conclusion") == "success",
                f"{name}[{index}]: Publish GitHub Release job is not success",
            )
        minutes = minutes_between(
            entry["run_created_at"],
            entry["published_at"],
            f"{name}[{entry['tag']}]",
        )
        result.append(
            {
                "tag": entry["tag"],
                "run_id": entry["run_id"],
                "minutes": round(minutes, 2),
            }
        )
    return result


def _verify_release(entry: Any) -> dict[str, Any]:
    _require(isinstance(entry, dict), "releases_verified entry must be an object")
    tag = entry.get("tag")
    _require(isinstance(tag, str) and tag, "releases_verified entry missing tag")
    suffix = str(entry.get("kind", tag))
    assets = entry.get("assets")
    sums = entry.get("sums_entries")
    _require(isinstance(assets, list) and assets, f"{suffix}: assets must be a non-empty list")
    _require(isinstance(sums, dict) and sums, f"{suffix}: sums_entries must be a non-empty object")

    asset_map: dict[str, str] = {}
    attestation_values: list[int | None] = []
    for asset in assets:
        _require(isinstance(asset, dict), f"{suffix}: asset entry must be an object")
        name = asset.get("name")
        digest = asset.get("sha256")
        _require(isinstance(name, str) and name, f"{suffix}: asset missing name")
        _require(
            isinstance(digest, str) and SHA256_RE.match(digest) is not None,
            f"{suffix}: asset {name} has invalid sha256",
        )
        if name in asset_map:
            raise VerificationError(f"{suffix}: duplicate asset name {name}")
        asset_map[name] = digest
        attestations = asset.get("attestations")
        if attestations is not None and (not isinstance(attestations, int) or isinstance(attestations, bool)):
            raise VerificationError(f"{suffix}: asset {name} attestations must be int or null")
        attestation_values.append(attestations)

    if "SHA256SUMS.txt" not in asset_map:
        raise VerificationError(f"{suffix}: SHA256SUMS.txt asset missing")
    if entry.get("sums_file_sha256") != asset_map["SHA256SUMS.txt"]:
        raise VerificationError(f"{suffix}: SHA256SUMS.txt digest does not match release asset digest")

    for name, digest in sums.items():
        if not isinstance(digest, str) or SHA256_RE.match(digest) is None:
            raise VerificationError(f"{suffix}: SHA256SUMS entry {name} has invalid digest")
        if name not in asset_map:
            raise VerificationError(f"{suffix}: SHA256SUMS lists unknown asset {name}")
        if digest != asset_map[name]:
            raise VerificationError(f"{suffix}: SHA256SUMS digest mismatch for {name}")

    expected_sum_names = set(asset_map) - {"SHA256SUMS.txt"}
    missing = sorted(expected_sum_names - set(sums))
    if missing:
        raise VerificationError(f"{suffix}: SHA256SUMS is missing assets: {', '.join(missing)}")

    provenance_checked = any(value is not None for value in attestation_values)
    if provenance_checked:
        unchecked = [asset["name"] for asset, value in zip(assets, attestation_values) if value is None]
        if unchecked:
            raise VerificationError(
                f"{suffix}: incomplete attestation records: {', '.join(sorted(unchecked))}"
            )
        missing_attestation = [
            asset["name"] for asset, value in zip(assets, attestation_values) if value < 1
        ]
        if missing_attestation:
            raise VerificationError(
                f"{suffix}: assets without build attestation: {', '.join(sorted(missing_attestation))}"
            )

    covered_assets = len(sums) + 1  # sums entries + SHA256SUMS.txt itself (digest checked above)
    returned = {
        "tag": tag,
        "kind": entry.get("kind"),
        "assets": len(assets),
        "checksum_covered": covered_assets,
        "checksum_coverage_pct": 100.0 if covered_assets == len(assets) else round(covered_assets * 100.0 / len(assets), 2),
        "provenance_checked": provenance_checked,
        "attested_assets": sum(1 for v in attestation_values if v is not None and v >= 1) if provenance_checked else None,
    }
    if provenance_checked:
        returned["provenance_coverage_pct"] = round(returned["attested_assets"] * 100.0 / len(assets), 2)
    return returned


def verify_assets(snapshot: dict[str, Any]) -> dict[str, Any]:
    releases = snapshot.get("releases_verified")
    _require(isinstance(releases, list) and releases, "releases_verified: expected non-empty list")
    release_reports: list[dict[str, Any]] = []
    by_tag: dict[str, dict[str, Any]] = {}
    for entry in releases:
        report = _verify_release(entry)
        if report["tag"] in by_tag:
            raise VerificationError(f"duplicate releases_verified tag {report['tag']}")
        by_tag[report["tag"]] = entry
        release_reports.append(report)

    manifests = snapshot.get("latest_manifests")
    _require(isinstance(manifests, dict) and manifests, "latest_manifests: expected non-empty object")
    manifest_reports: list[dict[str, Any]] = []
    for tag, manifest in manifests.items():
        if tag not in by_tag:
            raise VerificationError(f"latest manifest {tag} has no matching release_verified entry")
        entry = by_tag[tag]
        if entry.get("kind") != "app":
            raise VerificationError(f"latest manifest {tag} is not an app release")
        sums = entry["sums_entries"]
        if manifest.get("sha256") != sums.get("latest.json"):
            raise VerificationError(f"latest.json ({tag}): manifest digest mismatch against SHA256SUMS")
        if manifest.get("tag") != tag:
            raise VerificationError(f"latest.json ({tag}): tag field mismatch")
        if manifest.get("version") != tag.removeprefix("v"):
            raise VerificationError(f"latest.json ({tag}): version field mismatch")
        if manifest.get("commit") != entry.get("tag_commit"):
            raise VerificationError(f"latest.json ({tag}): commit does not match peeled tag commit")
        asset_digests = manifest.get("asset_digests")
        if not isinstance(asset_digests, dict) or not asset_digests:
            raise VerificationError(f"latest.json ({tag}): asset_digests missing")
        for name, digest in asset_digests.items():
            if sums.get(name) != digest:
                raise VerificationError(f"latest.json ({tag}): asset digest mismatch for {name}")
        manifest_reports.append(
            {
                "tag": tag,
                "commit": manifest["commit"],
                "version": manifest["version"],
                "verified_asset_digests": len(asset_digests),
            }
        )

    checksum_assets = sum(r["assets"] for r in release_reports)
    checksum_covered = sum(r["checksum_covered"] for r in release_reports)
    provenance_reports = [r for r in release_reports if r["provenance_checked"]]
    provenance_assets = sum(r["assets"] for r in provenance_reports)
    provenance_attested = sum(r["attested_assets"] for r in provenance_reports)
    return {
        "releases": release_reports,
        "latest_manifests": manifest_reports,
        "checksum_totals": {
            "covered_assets": checksum_covered,
            "total_assets": checksum_assets,
            "coverage_pct": round(checksum_covered * 100.0 / checksum_assets, 2),
        },
        "provenance_totals": {
            "tags": [r["tag"] for r in provenance_reports],
            "attested_assets": provenance_attested,
            "total_assets": provenance_assets,
            "coverage_pct": round(provenance_attested * 100.0 / provenance_assets, 2) if provenance_assets else None,
        },
    }


def build_report(snapshot: dict[str, Any]) -> dict[str, Any]:
    targets = snapshot.get("targets")
    _require(isinstance(targets, dict), "targets: expected object")
    p50_target = float(targets["app_release_p50_minutes_lte"])
    p95_target = float(targets["app_release_p95_minutes_lte"])
    min_samples = int(targets["min_samples_for_freeze"])
    duplicate_target = float(targets["duplicate_build_saving_pct_gte"])

    app_samples = _samples(snapshot.get("app_releases"), "app_releases", require_publish_success=True)
    app_summary = summarize_minutes(app_samples, p50_target, p95_target, min_samples)

    app_strict_entries = [
        entry for entry in snapshot["app_releases"] if entry.get("conclusion") == "success"
    ]
    app_strict = summarize_minutes(
        _samples(app_strict_entries, "app_releases[success]", require_publish_success=True),
        p50_target,
        p95_target,
        min_samples,
    )

    historical = summarize_minutes(
        _samples(snapshot.get("historical_direct_release_runs"), "historical_direct_release_runs"),
        p50_target,
        p95_target,
        min_samples,
    )
    sdk = summarize_minutes(
        _samples(snapshot.get("sdk_releases"), "sdk_releases"),
        p50_target,
        p95_target,
        min_samples,
    )
    canary = summarize_minutes(
        _samples(snapshot.get("sdk_canary_releases"), "sdk_canary_releases"),
        p50_target,
        p95_target,
        min_samples,
    )

    noop_entries = snapshot.get("noop_runs")
    _require(isinstance(noop_entries, list) and noop_entries, "noop_runs: expected non-empty list")
    noop_seconds: list[float] = []
    for index, run in enumerate(noop_entries):
        _require(isinstance(run, dict), f"noop_runs[{index}]: expected object")
        noop_seconds.append(
            seconds_between(run["created_at"], run["updated_at"], f"noop_runs[{run.get('run_id')}]")
        )
    noop_median = nearest_rank(noop_seconds, 50)
    noop_p95 = nearest_rank(noop_seconds, 95)
    skip_saving_pct = None
    if app_summary["p50_minutes"] > 0:
        skip_saving_pct = round((1.0 - (noop_median / 60.0) / app_summary["p50_minutes"]) * 100.0, 2)
    duplicate_build = {
        "target_saving_pct_gte": duplicate_target,
        "noop_skip_runs": {
            "n": len(noop_seconds),
            "p50_seconds": round(noop_median, 2),
            "p95_seconds": round(noop_p95, 2),
        },
        "skip_path_vs_app_p50_saving_pct": skip_saving_pct,
        "verdict": "UNVERIFIED",
        "reason": (
            "GitHub Actions API exposes no cache hit/miss telemetry and no cold-vs-warm "
            "same-commit duplicate build pair was executed; short no-op runs only show the "
            "auto-release skip path, not duplicate build cost reduction"
        ),
    }

    assets = verify_assets(snapshot)
    attestation = snapshot.get("attestation_verify", {})
    return {
        "snapshot": {
            "schema": snapshot["schema"],
            "repo": snapshot.get("repo"),
            "collected_at": snapshot.get("collected_at"),
            "duration_definition": snapshot.get("duration_definition"),
        },
        "timings": {
            "app_releases": app_summary,
            "app_releases_strict_success": app_strict,
            "historical_direct_release_runs": historical,
            "sdk_releases": sdk,
            "sdk_canary_releases": canary,
        },
        "duplicate_build": duplicate_build,
        "assets": assets,
        "attestation_verify": attestation,
        "signing_surfaces": snapshot.get("signing_surfaces", {}),
    }


def _print_report(report: dict[str, Any]) -> None:
    print(f"Repo: {report['snapshot']['repo']} (snapshot collected {report['snapshot']['collected_at']})")
    print("\n== Release durations (minutes, nearest-rank) ==")
    for key, label in (
        ("app_releases", "App releases (Publish GitHub Release job success)"),
        ("app_releases_strict_success", "App releases (caller run conclusion=success)"),
        ("historical_direct_release_runs", "Historical direct release.yml runs"),
        ("sdk_releases", "Stable SDK releases"),
        ("sdk_canary_releases", "SDK canary releases"),
    ):
        item = report["timings"][key]
        print(
            f"{label}: n={item['n']} P50={item['p50_minutes']} P95={item['p95_minutes']} "
            f"min={item['min_minutes']} max={item['max_minutes']} "
            f"targets=P50<={item['p50_target_minutes']}/P95<={item['p95_target_minutes']} "
            f"verdict={item['verdict']}"
        )
    print("\n== App release samples ==")
    for sample in report["timings"]["app_releases"]["samples"]:
        print(f"  {sample['tag']}: {sample['minutes']} min (run {sample['run_id']})")
    dup = report["duplicate_build"]
    print(
        "\n== Duplicate build cost =="
        f"\n  no-op skip runs: n={dup['noop_skip_runs']['n']} "
        f"P50={dup['noop_skip_runs']['p50_seconds']}s P95={dup['noop_skip_runs']['p95_seconds']}s"
        f"\n  skip path vs app P50 saving: {dup['skip_path_vs_app_p50_saving_pct']}% "
        f"(target >= {dup['target_saving_pct_gte']}%)"
        f"\n  verdict: {dup['verdict']} ({dup['reason']})"
    )
    assets = report["assets"]
    print("\n== Release asset integrity ==")
    for item in assets["releases"]:
        provenance = (
            f"attested={item['attested_assets']}/{item['assets']}"
            if item["provenance_checked"]
            else "attestation=not-checked"
        )
        print(
            f"  {item['tag']}: checksum_covered={item['checksum_covered']}/{item['assets']} "
            f"({item['checksum_coverage_pct']}%) {provenance}"
        )
    print(
        "  checksum totals: "
        f"{assets['checksum_totals']['covered_assets']}/{assets['checksum_totals']['total_assets']} "
        f"({assets['checksum_totals']['coverage_pct']}%)"
    )
    prov = assets["provenance_totals"]
    print(
        "  provenance totals: "
        f"{prov['attested_assets']}/{prov['total_assets']} ({prov['coverage_pct']}%) "
        f"tags={','.join(prov['tags'])}"
    )
    for manifest in assets["latest_manifests"]:
        print(
            f"  latest.json {manifest['tag']}: commit={manifest['commit']} "
            f"verified_asset_digests={manifest['verified_asset_digests']}"
        )


def _self_test() -> None:
    assert nearest_rank([10, 20, 30, 40, 50], 50) == 30
    assert nearest_rank([10, 20, 30, 40, 50], 95) == 50
    assert nearest_rank([1, 2, 3, 4], 50) == 2
    assert nearest_rank([1, 2, 3, 4], 95) == 4
    assert nearest_rank([7], 50) == 7

    small = summarize_minutes([{"minutes": 10.0, "tag": "a"}], 20, 30, 20)
    assert small["verdict"] == "OBSERVED_PASS_SMALL_SAMPLE", small
    frozen = summarize_minutes(
        [{"minutes": float(i), "tag": f"t{i}"} for i in range(1, 21)], 25, 30, 20
    )
    assert frozen["verdict"] == "PASS", frozen
    failed = summarize_minutes([{"minutes": 40.0, "tag": "a"}], 30, 60, 20)
    assert failed["verdict"] == "OBSERVED_FAIL_SMALL_SAMPLE", failed

    for bad in (("not-a-date", "2026-01-01T00:00:00Z"), ("2026-01-01T00:00:00Z", "not-a-date")):
        try:
            minutes_between(bad[0], bad[1], "self-test")
        except SnapshotError:
            pass
        else:
            raise AssertionError("malformed timestamp should fail closed")
    try:
        minutes_between("2026-01-02T00:00:00Z", "2026-01-01T00:00:00Z", "self-test")
    except SnapshotError:
        pass
    else:
        raise AssertionError("negative duration should fail closed")

    snapshot = _load_snapshot(DEFAULT_SNAPSHOT)
    report = build_report(snapshot)
    asserts = report["assets"]
    assert asserts["checksum_totals"] == {"covered_assets": 49, "total_assets": 49, "coverage_pct": 100.0}, asserts
    assert asserts["provenance_totals"]["tags"] == ["v0.8.5", "sdk-v0.8.5", "v0.8.4"], asserts
    assert asserts["provenance_totals"]["attested_assets"] == 49, asserts
    assert asserts["provenance_totals"]["total_assets"] == 49, asserts
    app = report["timings"]["app_releases"]
    assert app["n"] == 6 and app["p50_minutes"] == 25.63 and app["p95_minutes"] == 30.77, app
    assert app["verdict"] == "OBSERVED_PASS_SMALL_SAMPLE", app

    tampered = copy.deepcopy(snapshot)
    tampered["releases_verified"][0]["sums_entries"]["latest.json"] = "0" * 64
    try:
        build_report(tampered)
    except VerificationError:
        pass
    else:
        raise AssertionError("tampered SHA256SUMS digest should fail verification")

    missing = copy.deepcopy(snapshot)
    del missing["releases_verified"][0]["sums_entries"]["LICENSE-MIT"]
    try:
        build_report(missing)
    except VerificationError:
        pass
    else:
        raise AssertionError("missing SHA256SUMS entry should fail verification")

    unattested = copy.deepcopy(snapshot)
    for asset in unattested["releases_verified"][0]["assets"]:
        if asset["name"].endswith(".apk"):
            asset["attestations"] = 0
    try:
        build_report(unattested)
    except VerificationError:
        pass
    else:
        raise AssertionError("asset without attestation should fail verification")

    bad_manifest = copy.deepcopy(snapshot)
    bad_manifest["latest_manifests"]["v0.8.5"]["commit"] = "0" * 40
    try:
        build_report(bad_manifest)
    except VerificationError:
        pass
    else:
        raise AssertionError("latest.json commit mismatch should fail verification")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--snapshot", type=pathlib.Path, default=DEFAULT_SNAPSHOT)
    parser.add_argument("--json", action="store_true", help="emit JSON report only")
    parser.add_argument("--strict", action="store_true", help="exit 2 if any timing gate verdict is not PASS")
    parser.add_argument("--self-test", action="store_true", help="run built-in positive/negative checks")
    args = parser.parse_args(argv)

    if args.self_test:
        _self_test()
        print("SELF-TEST PASS")
        return 0

    try:
        snapshot = _load_snapshot(args.snapshot)
        report = build_report(snapshot)
    except (SnapshotError, VerificationError, KeyError, TypeError) as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        return 1

    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        _print_report(report)

    if args.strict:
        for name, summary in report["timings"].items():
            if summary["verdict"] != "PASS":
                print(f"STRICT FAIL: {name} verdict={summary['verdict']}", file=sys.stderr)
                return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
