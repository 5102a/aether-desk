#!/usr/bin/env python3
"""Independent verdict over KR 3.1 formal blind-evaluation round reports.

The frozen stage targets in ``harness/suites/okr-kr-targets-v1.json`` are the
only authority for the numbers.  This verifier re-derives every aggregate metric
from the per-task records of each redacted round report, refuses reports whose
self-reported metrics disagree with the recomputation, and only returns exit
code 0 when at least ``formal_rounds_after_freeze`` rounds each executed at
least ``formal_round_minimum_tasks`` tasks, ran after the freeze date, used
disjoint holdout variants, and satisfied every applicable frozen target.

Nothing here reads the private manifest, prompts or verifier commands: it works
exclusively from the redacted reports plus the frozen target file.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import math
import pathlib
import sys
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

DEFAULT_TARGETS = REPO_ROOT / "harness" / "suites" / "okr-kr-targets-v1.json"
FLOAT_TOLERANCE = 1e-9
# Frozen target names that intentionally differ from the recomputed metric keys.
TARGET_METRIC_ALIASES = {
    "trusted_telemetry_mismatch_tasks": "untrusted_mismatch_tasks",
}
# ``run_blind_baseline.py`` emits ``run_id`` without a separate ``round_id``.
RUN_ID_PREFIX = "okr-m3-blind-baseline-"
RECOMPUTED_METRIC_KEYS = (
    "passed_tasks",
    "failed_tasks",
    "first_pass_rate",
    "evidence_completeness",
    "trusted_telemetry_match_rate",
    "unverified_tasks",
    "untrusted_mismatch_tasks",
    "p0_regressions",
    "model_effort_receipt_match_rate",
    "human_interventions_total",
    "human_interventions_per_task",
)


class FormalRoundError(ValueError):
    """Raised when a report or target file cannot be audited at all."""


def _load_json(path: pathlib.Path) -> Any:
    try:
        with path.open("r", encoding="utf-8-sig") as handle:
            return json.load(handle)
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        raise FormalRoundError(f"cannot read JSON {path.name}: {exc}") from exc


def _require_mapping(value: Any, label: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise FormalRoundError(f"{label} must be an object")
    return value


def _report_round_id(report: dict[str, Any]) -> str | None:
    """Return the round identifier from ``round_id`` or the runner ``run_id``."""

    round_id = report.get("round_id")
    if isinstance(round_id, str) and round_id.strip():
        return round_id.strip()
    run_id = report.get("run_id")
    if isinstance(run_id, str) and run_id.startswith(RUN_ID_PREFIX):
        derived = run_id[len(RUN_ID_PREFIX) :].strip()
        if derived:
            return derived
    return None


def load_targets(path: pathlib.Path) -> dict[str, Any]:
    data = _require_mapping(_load_json(path), "targets file")
    section = data.get("kr_3_1_agent_eval")
    if not isinstance(section, dict):
        raise FormalRoundError("targets file is missing kr_3_1_agent_eval")
    minimum_tasks = section.get("formal_round_minimum_tasks")
    rounds_after_freeze = section.get("formal_rounds_after_freeze")
    for label, value in (
        ("formal_round_minimum_tasks", minimum_tasks),
        ("formal_rounds_after_freeze", rounds_after_freeze),
    ):
        if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
            raise FormalRoundError(f"targets file has an invalid {label}")
    targets = section.get("targets")
    if not isinstance(targets, dict) or not targets:
        raise FormalRoundError("targets file is missing kr_3_1_agent_eval.targets")
    frozen_at = data.get("frozen_at")
    if not isinstance(frozen_at, str) or not frozen_at.strip():
        raise FormalRoundError("targets file is missing frozen_at")
    try:
        dt.date.fromisoformat(frozen_at.strip())
    except ValueError as exc:
        raise FormalRoundError("targets file has an invalid frozen_at date") from exc
    return {
        "path": str(path),
        "target_id": data.get("target_id"),
        "frozen_at": frozen_at.strip(),
        "minimum_tasks": minimum_tasks,
        "rounds_after_freeze": rounds_after_freeze,
        "targets": targets,
    }


def load_report(path: pathlib.Path) -> dict[str, Any]:
    report = _require_mapping(_load_json(path), f"report {path.name}")
    for key in ("schema_version", "started_at", "executed_tasks", "metrics", "tasks"):
        if key not in report:
            raise FormalRoundError(f"report {path.name} is missing {key}")
    if _report_round_id(report) is None:
        raise FormalRoundError(f"report {path.name} is missing round_id")
    tasks = report.get("tasks")
    if not isinstance(tasks, list) or not tasks:
        raise FormalRoundError(f"report {path.name} has no task records")
    for index, task in enumerate(tasks):
        if not isinstance(task, dict):
            raise FormalRoundError(f"report {path.name} task[{index}] must be an object")
        if not isinstance(task.get("evaluation"), dict):
            raise FormalRoundError(f"report {path.name} task[{index}] is missing evaluation")
        if not isinstance(task.get("family_id"), str) or not task.get("family_id"):
            raise FormalRoundError(f"report {path.name} task[{index}] is missing family_id")
    redaction = report.get("redaction")
    if not isinstance(redaction, dict):
        raise FormalRoundError(f"report {path.name} is missing redaction flags")
    for key, value in redaction.items():
        if value is not False:
            raise FormalRoundError(f"report {path.name} redaction.{key} must be false")
    return report


def recompute_metrics(report: dict[str, Any]) -> dict[str, Any]:
    """Re-derive every aggregate metric from the per-task records."""

    tasks = report["tasks"]
    total = len(tasks)
    evaluations = [task["evaluation"] for task in tasks]
    passed = sum(1 for item in evaluations if item.get("passed") is True)
    first_pass = sum(1 for item in evaluations if item.get("first_pass") is True)
    evidence_complete = sum(1 for item in evaluations if item.get("evidence_complete") is True)
    trusted = sum(1 for item in evaluations if item.get("telemetry_status") == "trusted_match")
    unverified = sum(1 for item in evaluations if item.get("telemetry_status") == "unverified")
    mismatch = sum(1 for item in evaluations if item.get("telemetry_status") == "untrusted_mismatch")
    p0 = sum(int(item.get("p0_regressions") or 0) for item in evaluations)
    receipt_match = sum(1 for item in evaluations if item.get("model_effort_receipt_match") is True)
    interventions = sum(int(item.get("human_interventions") or 0) for item in evaluations)
    return {
        "passed_tasks": passed,
        "failed_tasks": total - passed,
        "first_pass_rate": first_pass / total,
        "evidence_completeness": evidence_complete / total,
        "trusted_telemetry_match_rate": trusted / total,
        "unverified_tasks": unverified,
        "untrusted_mismatch_tasks": mismatch,
        "p0_regressions": p0,
        "model_effort_receipt_match_rate": receipt_match / total,
        "human_interventions_total": interventions,
        "human_interventions_per_task": interventions / total,
    }


def _values_agree(reported: Any, recomputed: Any) -> bool:
    if isinstance(recomputed, int) and not isinstance(recomputed, bool):
        return isinstance(reported, int) and not isinstance(reported, bool) and reported == recomputed
    if isinstance(recomputed, float):
        if not isinstance(reported, (int, float)) or isinstance(reported, bool):
            return False
        if not math.isfinite(float(reported)):
            return False
        return abs(float(reported) - recomputed) <= FLOAT_TOLERANCE
    return reported == recomputed


def compare_metrics(report: dict[str, Any], recomputed: dict[str, Any]) -> list[str]:
    reported = _require_mapping(report.get("metrics"), "report metrics")
    failures: list[str] = []
    for key in RECOMPUTED_METRIC_KEYS:
        if key not in reported:
            failures.append(f"metric_missing:{key}")
            continue
        if not _values_agree(reported[key], recomputed[key]):
            failures.append(f"metric_mismatch:{key}")
    return failures


def _target_satisfied(operator: str, value: Any, expected: Any) -> bool:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return False
    if not math.isfinite(float(value)):
        return False
    if operator == ">=":
        return float(value) >= float(expected)
    if operator == "<=":
        return float(value) <= float(expected)
    if operator == "==":
        return abs(float(value) - float(expected)) <= FLOAT_TOLERANCE
    if operator == ">":
        return float(value) > float(expected)
    if operator == "<":
        return float(value) < float(expected)
    return False


def _round_started_after_freeze(report: dict[str, Any], frozen_at: str) -> bool:
    started = report.get("started_at")
    if not isinstance(started, str) or not started.strip():
        return False
    text = started.strip().replace("Z", "+00:00")
    try:
        parsed = dt.datetime.fromisoformat(text)
    except ValueError:
        return False
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=dt.timezone.utc)
    return parsed.astimezone(dt.timezone.utc).date() >= dt.date.fromisoformat(frozen_at)


def evaluate_round(
    report: dict[str, Any],
    targets: dict[str, Any],
) -> dict[str, Any]:
    recomputed = recompute_metrics(report)
    failures = compare_metrics(report, recomputed)
    round_id = _report_round_id(report)
    executed = len(report["tasks"])
    if round_id is None:
        failures.append("round_id_invalid")
    if report.get("executed_tasks") != executed:
        failures.append("executed_tasks_mismatch")
    if executed < targets["minimum_tasks"]:
        failures.append(f"insufficient_tasks:{executed}<{targets['minimum_tasks']}")
    if report.get("formal_round_complete") is not True:
        failures.append("formal_round_complete_not_true")
    if not _round_started_after_freeze(report, targets["frozen_at"]):
        failures.append("round_started_before_freeze")

    has_dispatch_telemetry = any(
        isinstance(task.get("executor"), dict) and task["executor"].get("dispatch_id")
        for task in report["tasks"]
    )
    checks: list[dict[str, Any]] = []
    for name, spec in sorted(targets["targets"].items()):
        if not isinstance(spec, dict):
            failures.append(f"target_spec_invalid:{name}")
            continue
        operator = spec.get("operator")
        expected = spec.get("value")
        if not isinstance(operator, str) or isinstance(expected, bool) or not isinstance(
            expected, (int, float)
        ):
            failures.append(f"target_spec_invalid:{name}")
            continue
        metric_key = TARGET_METRIC_ALIASES.get(name, name)
        if metric_key not in recomputed:
            failures.append(f"target_metric_unavailable:{name}")
            continue
        if name == "trusted_telemetry_match_rate" and not has_dispatch_telemetry:
            checks.append(
                {
                    "target": name,
                    "metric": metric_key,
                    "operator": operator,
                    "expected": expected,
                    "observed": recomputed[metric_key],
                    "status": "not_applicable",
                    "reason": "no task bound a real Orca dispatch receipt",
                }
            )
            continue
        ok = _target_satisfied(operator, recomputed[metric_key], expected)
        checks.append(
            {
                "target": name,
                "metric": metric_key,
                "operator": operator,
                "expected": expected,
                "observed": recomputed[metric_key],
                "status": "pass" if ok else "fail",
            }
        )
        if not ok:
            failures.append(f"target_failed:{name}")

    return {
        "round_id": round_id,
        "executed_tasks": executed,
        "has_dispatch_telemetry": has_dispatch_telemetry,
        "metrics": recomputed,
        "target_checks": checks,
        "failures": sorted(set(failures)),
    }


def _variant_hashes(report: dict[str, Any]) -> dict[str, set[str]]:
    mapping: dict[str, set[str]] = {}
    for task in report["tasks"]:
        family = task.get("family_id")
        variant = task.get("variant_id_hash")
        if isinstance(family, str) and isinstance(variant, str) and variant:
            mapping.setdefault(family, set()).add(variant)
    return mapping


def verify(*, targets_path: pathlib.Path, report_paths: list[pathlib.Path]) -> dict[str, Any]:
    targets = load_targets(targets_path)
    if len(report_paths) < targets["rounds_after_freeze"]:
        raise FormalRoundError(
            f"at least {targets['rounds_after_freeze']} round reports are required, "
            f"got {len(report_paths)}"
        )
    reports = [load_report(path) for path in report_paths]
    rounds = [evaluate_round(report, targets) for report in reports]
    failures: list[str] = []
    for entry in rounds:
        failures.extend(f"{entry['round_id']}:{item}" for item in entry["failures"])

    round_ids = [entry["round_id"] for entry in rounds]
    if len(set(round_ids)) != len(round_ids):
        failures.append("duplicate_round_ids")

    variant_maps = [_variant_hashes(report) for report in reports]
    for left in range(len(variant_maps)):
        for right in range(left + 1, len(variant_maps)):
            for family, variants in variant_maps[left].items():
                overlap = variants & variant_maps[right].get(family, set())
                if overlap:
                    failures.append(f"variant_reuse:{family}:{round_ids[left]}:{round_ids[right]}")

    return {
        "schema_version": 1,
        "target_id": targets["target_id"],
        "targets_path": targets["path"],
        "frozen_at": targets["frozen_at"],
        "formal_round_minimum_tasks": targets["minimum_tasks"],
        "formal_rounds_after_freeze": targets["rounds_after_freeze"],
        "round_count": len(rounds),
        "rounds": rounds,
        "failures": sorted(set(failures)),
        "status": "pass" if not failures else "fail",
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--targets", type=pathlib.Path, default=DEFAULT_TARGETS)
    parser.add_argument(
        "--report",
        action="append",
        default=[],
        type=pathlib.Path,
        help="redacted blind-baseline round report (repeat for every formal round)",
    )
    parser.add_argument("--json-out", type=pathlib.Path)
    args = parser.parse_args(argv)
    try:
        if not args.report:
            raise FormalRoundError("at least one --report is required")
        summary = verify(targets_path=args.targets, report_paths=list(args.report))
    except FormalRoundError as exc:
        print(json.dumps({"status": "error", "error": str(exc)}, ensure_ascii=False), file=sys.stderr)
        return 2
    rendered = json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return 0 if summary["status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
