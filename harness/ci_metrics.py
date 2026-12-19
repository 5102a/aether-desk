#!/usr/bin/env python3
"""Read-only GitHub Actions metrics collector for OKR M3 (KR 3.4).

The live mode calls only read-only ``gh api`` GET endpoints for the selected
repository, workflow runs, historical attempts and run jobs.  It never changes
workflow, repository or release state.

All statistics come from the records returned by GitHub (or from the offline
fixture supplied on the command line).  Missing data is represented as ``null``
or ``unavailable``; a failed collection returns a structured ``blocked`` report
and exits non-zero.  Cache hit ratios are not exposed by the Actions run/job
APIs and are therefore reported as unavailable rather than estimated.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import copy
import datetime as dt
import json
import math
import os
import pathlib
import subprocess
import sys
import threading
import urllib.parse
from typing import Any, Callable

REPO = "5102a/aether-desk"
DEFAULT_WORKFLOWS = ["ci.yml", "sdk-release.yml", "release.yml", "auto-release.yml"]
LEAD_TARGET_WORKFLOWS = ("sdk-release.yml", "release.yml", "auto-release.yml")
MAX_PAGES = 20
PAGE_SIZE = 100
DEFAULT_TIMEOUT_SECONDS = 30
DEFAULT_WORKERS = 4

FAILURE_CONCLUSIONS = {"failure", "timed_out", "startup_failure"}
CANCEL_CONCLUSIONS = {"cancelled", "canceled"}
SUCCESS_CONCLUSIONS = {"success"}
SKIP_CONCLUSIONS = {"skipped"}

RUN_REQUIRED_FIELDS = (
    "id",
    "run_attempt",
    "path",
    "status",
    "conclusion",
    "created_at",
    "run_started_at",
    "updated_at",
)
JOB_REQUIRED_FIELDS = (
    "name",
    "conclusion",
    "created_at",
    "started_at",
    "completed_at",
)


def _configure_stdio_utf8() -> None:
    """Keep JSON output UTF-8 even when stdout is redirected on Windows."""

    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if callable(reconfigure):
            try:
                reconfigure(encoding="utf-8", errors="replace")
            except (AttributeError, OSError, ValueError):
                pass


class CollectorError(RuntimeError):
    """Structured failure raised when collection or parsing cannot complete."""

    def __init__(
        self,
        message: str,
        *,
        command: list[str] | str | None = None,
        exit_code: int | None = None,
        stderr: str | None = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.command = command
        self.exit_code = exit_code
        self.stderr = stderr


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise CollectorError("duplicate JSON key")
    return obj


def load_json(path: pathlib.Path) -> Any:
    try:
        with path.open("r", encoding="utf-8-sig") as handle:
            return json.load(handle, object_pairs_hook=_unique_object)
    except CollectorError:
        raise
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        raise CollectorError(f"cannot read JSON {path}: {exc}") from exc


def _utc_now() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc).replace(microsecond=0)


def _iso_utc(value: dt.datetime) -> str:
    return value.astimezone(dt.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


def _parse_timestamp(value: Any) -> dt.datetime | None:
    if not isinstance(value, str) or not value.strip():
        return None
    text = value.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    try:
        parsed = dt.datetime.fromisoformat(text)
    except ValueError:
        return None
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=dt.timezone.utc)
    return parsed.astimezone(dt.timezone.utc)


def _seconds_between(start: Any, end: Any) -> float | None:
    start_dt = _parse_timestamp(start)
    end_dt = _parse_timestamp(end)
    if start_dt is None or end_dt is None:
        return None
    seconds = (end_dt - start_dt).total_seconds()
    if seconds < 0:
        return None
    return round(seconds, 3)


def _workflow_from_path(path: Any) -> str | None:
    if not isinstance(path, str) or not path.strip():
        return None
    normalized = path.replace("\\", "/").rstrip("/")
    if not normalized:
        return None
    return normalized.rsplit("/", 1)[-1]


def _require_field(obj: dict[str, Any], field: str, label: str, *, command: list[str] | str | None = None) -> Any:
    if field not in obj:
        raise CollectorError(
            f"{label} is missing required field {field!r}",
            command=command or ["analyze", label],
            exit_code=2,
        )
    return obj[field]


def _normalize_run(
    item: Any,
    requested_workflow: str,
    *,
    expected_attempt: int | None = None,
    command: list[str] | str | None = None,
) -> dict[str, Any]:
    if not isinstance(item, dict):
        raise CollectorError(
            f"{requested_workflow}: run record must be an object",
            command=command or ["analyze", requested_workflow],
            exit_code=2,
        )
    label = f"{requested_workflow}: run {item.get('id', '?')}"
    for field in RUN_REQUIRED_FIELDS:
        _require_field(item, field, label, command=command)
    run_id = item["id"]
    run_attempt = item["run_attempt"]
    if not isinstance(run_id, int) or isinstance(run_id, bool) or run_id <= 0:
        raise CollectorError(f"{label}: invalid id", command=command or ["analyze", label], exit_code=2)
    if not isinstance(run_attempt, int) or isinstance(run_attempt, bool) or run_attempt <= 0:
        raise CollectorError(f"{label}: invalid run_attempt", command=command or ["analyze", label], exit_code=2)
    if expected_attempt is not None and run_attempt != expected_attempt:
        run_attempt = expected_attempt
    path = item["path"]
    if not isinstance(path, str) or not path.strip():
        raise CollectorError(f"{label}: invalid path", command=command or ["analyze", label], exit_code=2)
    path_workflow = _workflow_from_path(path)
    if path_workflow != requested_workflow:
        raise CollectorError(
            f"{label}: workflow path mismatch ({path!r} does not match {requested_workflow!r})",
            command=command or ["analyze", label],
            exit_code=2,
        )
    if not isinstance(item["status"], str) or not item["status"].strip():
        raise CollectorError(f"{label}: invalid status", command=command or ["analyze", label], exit_code=2)
    conclusion = item["conclusion"]
    if conclusion is not None and not isinstance(conclusion, str):
        raise CollectorError(f"{label}: invalid conclusion", command=command or ["analyze", label], exit_code=2)
    for field in ("created_at", "run_started_at", "updated_at"):
        value = item[field]
        if value is not None and _parse_timestamp(value) is None:
            raise CollectorError(
                f"{label}: invalid timestamp in {field}",
                command=command or ["analyze", label],
                exit_code=2,
            )
    head_sha = item.get("head_sha")
    if head_sha is not None and (not isinstance(head_sha, str) or not head_sha.strip()):
        head_sha = None
    return {
        "_requested_workflow": requested_workflow,
        "id": run_id,
        "run_attempt": run_attempt,
        "name": item.get("name") if isinstance(item.get("name"), str) else None,
        "path": path,
        "event": item.get("event") if isinstance(item.get("event"), str) else None,
        "head_sha": head_sha.strip() if isinstance(head_sha, str) else None,
        "status": item["status"],
        "conclusion": conclusion,
        "created_at": item["created_at"],
        "run_started_at": item["run_started_at"],
        "updated_at": item["updated_at"],
    }


def _normalize_job(item: Any, *, label: str, command: list[str] | str | None = None) -> dict[str, Any]:
    if not isinstance(item, dict):
        raise CollectorError(f"{label}: job must be an object", command=command, exit_code=2)
    for field in JOB_REQUIRED_FIELDS:
        _require_field(item, field, label, command=command)
    if not isinstance(item["name"], str) or not item["name"].strip():
        raise CollectorError(f"{label}: invalid job name", command=command, exit_code=2)
    status = item.get("status")
    if status is None:
        status = "completed" if item.get("conclusion") is not None else None
    if not isinstance(status, str) or not status.strip():
        raise CollectorError(f"{label}: invalid job status", command=command, exit_code=2)
    conclusion = item["conclusion"]
    if conclusion is not None and not isinstance(conclusion, str):
        raise CollectorError(f"{label}: invalid job conclusion", command=command, exit_code=2)
    for field in ("created_at", "started_at", "completed_at"):
        value = item[field]
        if value is not None and _parse_timestamp(value) is None:
            raise CollectorError(f"{label}: invalid timestamp in {field}", command=command, exit_code=2)
    return {
        "id": item.get("id") if isinstance(item.get("id"), int) else None,
        "name": item["name"],
        "status": status,
        "conclusion": conclusion,
        "created_at": item["created_at"],
        "started_at": item["started_at"],
        "completed_at": item["completed_at"],
    }


def percentile(values: list[float], p: float) -> float | None:
    """Nearest-rank percentile: rank = ceil(p/100 * N), clamped to 1..N."""

    if not values:
        return None
    if p <= 0:
        return None
    ordered = sorted(float(v) for v in values if math.isfinite(float(v)))
    if not ordered:
        return None
    rank = max(1, min(len(ordered), math.ceil((min(p, 100.0) / 100.0) * len(ordered))))
    return ordered[rank - 1]


def _distribution(values: list[float]) -> dict[str, Any]:
    cleaned = [float(v) for v in values if v is not None and math.isfinite(float(v))]
    return {
        "samples": len(cleaned),
        "p50": percentile(cleaned, 50),
        "p95": percentile(cleaned, 95),
        "min": min(cleaned) if cleaned else None,
        "max": max(cleaned) if cleaned else None,
    }


def _outcome_rate(records: list[Any]) -> dict[str, Any]:
    """Count terminal outcomes; rates always use all records as denominator."""

    counts = {"success": 0, "failure": 0, "cancelled": 0, "skipped": 0, "other": 0}
    for item in records:
        conclusion = item.get("conclusion") if isinstance(item, dict) else item
        normalized = conclusion.strip().casefold() if isinstance(conclusion, str) else ""
        if normalized in SUCCESS_CONCLUSIONS:
            counts["success"] += 1
        elif normalized in FAILURE_CONCLUSIONS:
            counts["failure"] += 1
        elif normalized in CANCEL_CONCLUSIONS:
            counts["cancelled"] += 1
        elif normalized in SKIP_CONCLUSIONS:
            counts["skipped"] += 1
        else:
            counts["other"] += 1
    total = len(records)
    return {
        "total": total,
        **counts,
        "success_rate": round(counts["success"] / total, 4) if total else None,
        "failure_rate": round(counts["failure"] / total, 4) if total else None,
        "cancel_rate": round(counts["cancelled"] / total, 4) if total else None,
    }


def _run_duration(run: dict[str, Any]) -> float | None:
    return _seconds_between(run.get("run_started_at") or run.get("created_at"), run.get("updated_at"))


def _run_queue(run: dict[str, Any]) -> float | None:
    return _seconds_between(run.get("created_at"), run.get("run_started_at"))


def _job_duration(job: dict[str, Any]) -> float | None:
    return _seconds_between(job.get("started_at"), job.get("completed_at"))


def _job_queue(job: dict[str, Any]) -> float | None:
    return _seconds_between(job.get("created_at"), job.get("started_at"))


def _rerun_metrics(runs: list[dict[str, Any]]) -> dict[str, Any]:
    by_run: dict[int, list[dict[str, Any]]] = {}
    for run in runs:
        by_run.setdefault(run["id"], []).append(run)
    rerun_ids: list[int] = []
    failed_then_success_ids: list[int] = []
    max_attempt = 0
    for run_id, records in by_run.items():
        ordered = sorted(records, key=lambda item: item["run_attempt"])
        highest = max(item["run_attempt"] for item in ordered)
        max_attempt = max(max_attempt, highest)
        if highest > 1:
            rerun_ids.append(run_id)
        had_failure = False
        recovered = False
        for item in ordered:
            conclusion = (item.get("conclusion") or "").casefold()
            if conclusion in {"failure", "cancelled", "timed_out", "startup_failure"}:
                had_failure = True
            elif conclusion == "success" and had_failure:
                recovered = True
        if recovered:
            failed_then_success_ids.append(run_id)
    return {
        "runs_with_attempt_gt_1": len(rerun_ids),
        "max_attempt": max_attempt,
        "failed_then_success_reruns": len(failed_then_success_ids),
        "flaky_proxy": len(failed_then_success_ids),
        "rerun_run_ids": sorted(rerun_ids),
        "failed_then_success_run_ids": sorted(failed_then_success_ids),
        "definition": (
            "runs_with_attempt_gt_1 counts unique run ids with max run_attempt > 1; "
            "failed_then_success_reruns counts unique run ids with a failed/cancelled "
            "attempt followed by a later successful attempt. flaky_proxy is this "
            "failed-then-success count and is a proxy, not proof of a test-level flake."
        ),
    }


def _empty_distribution() -> dict[str, Any]:
    return {"samples": 0, "p50": None, "p95": None, "min": None, "max": None}


def fixture_payload(fixture: dict[str, Any], workflows: list[str] | None = None) -> tuple[dict[str, Any], list[Any]]:
    """Validate and normalize an offline fixture without touching the network."""

    if not isinstance(fixture, dict):
        raise CollectorError("fixture root must be an object", command=["fixture"], exit_code=2)
    selected = list(dict.fromkeys(workflows or fixture.get("workflows") or DEFAULT_WORKFLOWS))
    runs = fixture.get("runs")
    if not isinstance(runs, list):
        raise CollectorError("fixture is missing a runs array", command=["fixture"], exit_code=2)
    jobs = fixture.get("jobs", {})
    if not isinstance(jobs, dict):
        raise CollectorError("fixture jobs must be an object", command=["fixture"], exit_code=2)
    normalized_runs: list[dict[str, Any]] = []
    for index, run in enumerate(runs):
        if not isinstance(run, dict):
            raise CollectorError(f"fixture runs[{index}] must be an object", command=["fixture"], exit_code=2)
        requested = run.get("_requested_workflow")
        if not isinstance(requested, str) or not requested.strip():
            requested = _workflow_from_path(run.get("path"))
        if requested not in selected:
            continue
        normalized_runs.append(
            _normalize_run(
                run,
                requested,
                command=["fixture", f"runs[{index}]"],
            )
        )
    allowed_keys = {f"{run['id']}:{run['run_attempt']}" for run in normalized_runs}
    normalized_jobs: dict[str, Any] = {}
    for key, value in jobs.items():
        if key not in allowed_keys or not isinstance(value, dict):
            continue
        workflow_name = value.get("workflow")
        if workflow_name is not None and workflow_name not in selected:
            continue
        normalized_jobs[key] = copy.deepcopy(value)
    raw = {
        "schema_version": fixture.get("schema_version", 1),
        "repository": fixture.get("repository", REPO),
        "window_days": fixture.get("window_days", 30),
        "cutoff": fixture.get("cutoff"),
        "workflows": selected,
        "runs": normalized_runs,
        "jobs": normalized_jobs,
        "receipts": [],
        "warnings": copy.deepcopy(fixture.get("warnings", [])),
    }
    if isinstance(fixture.get("cache"), dict):
        raw["cache"] = copy.deepcopy(fixture["cache"])
    if isinstance(fixture.get("pr_merge_times"), dict):
        raw["pr_merge_times"] = copy.deepcopy(fixture["pr_merge_times"])
    if isinstance(fixture.get("merge_lookup_failures"), list):
        raw["merge_lookup_failures"] = copy.deepcopy(fixture["merge_lookup_failures"])
    return raw, []


def _cache_metric(raw: dict[str, Any]) -> dict[str, Any]:
    explicit = raw.get("cache")
    if isinstance(explicit, dict):
        status = explicit.get("status")
        value = explicit.get("value")
        if status == "available" and isinstance(value, (int, float)) and not isinstance(value, bool):
            return {
                "status": "available",
                "value": float(value),
                "reason": explicit.get("reason"),
                "source": explicit.get("source", "fixture"),
            }
        if status == "unavailable":
            return {
                "status": "unavailable",
                "value": None,
                "reason": explicit.get("reason")
                or "GitHub Actions run and job list APIs do not expose cache hit ratios.",
            }
    return {
        "status": "unavailable",
        "value": None,
        "reason": (
            "GitHub Actions workflow-run, historical-attempt and job APIs do not expose "
            "per-run or per-job cache hit counts/ratios. No estimate is fabricated."
        ),
    }


def _lead_time_metric(raw: dict[str, Any], selected: list[str], runs: list[dict[str, Any]]) -> dict[str, Any]:
    ci_success_by_sha: dict[str, list[dt.datetime]] = {}
    for run in runs:
        if run["_requested_workflow"] != "ci.yml" or run.get("conclusion") != "success":
            continue
        sha = run.get("head_sha")
        ended = _parse_timestamp(run.get("updated_at"))
        if isinstance(sha, str) and sha and ended is not None:
            ci_success_by_sha.setdefault(sha, []).append(ended)
    for timestamps in ci_success_by_sha.values():
        timestamps.sort()

    pr_merge_times: dict[str, dt.datetime] = {}
    for sha, value in (raw.get("pr_merge_times") or {}).items():
        if isinstance(sha, str) and isinstance(value, str):
            parsed = _parse_timestamp(value)
            if parsed is not None:
                pr_merge_times[sha] = parsed

    target_workflows = [wf for wf in selected if wf in LEAD_TARGET_WORKFLOWS]
    ci_values: dict[str, list[float]] = {wf: [] for wf in target_workflows}
    merge_values: dict[str, list[float]] = {wf: [] for wf in target_workflows}
    for run in runs:
        workflow = run["_requested_workflow"]
        if workflow not in LEAD_TARGET_WORKFLOWS or run.get("conclusion") != "success":
            continue
        sha = run.get("head_sha")
        target_start = _parse_timestamp(run.get("run_started_at") or run.get("created_at"))
        if not isinstance(sha, str) or not sha or target_start is None:
            continue
        matching_ends = [end for end in ci_success_by_sha.get(sha, []) if end <= target_start]
        if matching_ends:
            ci_value = (target_start - matching_ends[-1]).total_seconds()
            if ci_value >= 0:
                ci_values[workflow].append(round(ci_value, 3))
        merged_at = pr_merge_times.get(sha)
        if merged_at is not None and target_start >= merged_at:
            merge_values[workflow].append(round((target_start - merged_at).total_seconds(), 3))

    all_ci = [value for values in ci_values.values() for value in values]
    by_target: dict[str, Any] = {}
    for workflow in target_workflows:
        item = _empty_distribution()
        values = ci_values[workflow]
        if values:
            item = _distribution(values)
        item["status"] = "available" if values else "unavailable"
        by_target[workflow] = item

    all_merge = [value for values in merge_values.values() for value in values]
    merge_by_target: dict[str, Any] = {}
    for workflow in target_workflows:
        values = merge_values[workflow]
        entry = _distribution(values) if values else _empty_distribution()
        entry["status"] = "available" if values else "unavailable"
        merge_by_target[workflow] = entry

    ci_distribution = _distribution(all_ci) if all_ci else _empty_distribution()
    merge_distribution = _distribution(all_merge) if all_merge else _empty_distribution()
    ci_reason = None
    if not all_ci:
        ci_reason = (
            "No successful release/SDK canary run could be paired with a successful "
            "same-commit ci.yml run in the selected sample."
        )
    merge_reason = None
    if not all_merge:
        merge_reason = (
            "No successful release/SDK canary run could be paired with a PR merge time "
            "from /commits/{sha}/pulls in the selected sample."
        )
    return {
        "status": "available" if all_ci else "unavailable",
        "samples": len(all_ci),
        **{key: ci_distribution[key] for key in ("p50", "p95", "min", "max")},
        "reason": ci_reason,
        "by_target": by_target,
        "definition": (
            "CI-to-release lead time: target run_start_at minus the latest successful "
            "same-commit ci.yml updated_at that completed no later than the target start."
        ),
        "merge_to_canary": {
            "status": "available" if all_merge else "unavailable",
            "samples": len(all_merge),
            **{key: merge_distribution[key] for key in ("p50", "p95", "min", "max")},
            "reason": merge_reason,
            "by_target": merge_by_target,
            "definition": (
                "PR merge-to-canary lead time: target run_start_at minus the earliest "
                "merged_at reported by /commits/{sha}/pulls for the same head_sha."
            ),
        },
    }


def analyze(raw: dict[str, Any], *, mode: str, receipts: list[Any] | None = None) -> dict[str, Any]:
    """Compute KR 3.4 metrics from normalized real or fixture records."""

    if not isinstance(raw, dict):
        raise CollectorError("raw payload must be an object", command=["analyze"], exit_code=2)
    selected = list(dict.fromkeys(raw.get("workflows") or DEFAULT_WORKFLOWS))
    raw_runs = raw.get("runs", [])
    if not isinstance(raw_runs, list):
        raise CollectorError("raw payload runs must be an array", command=["analyze", "runs"], exit_code=2)
    raw_jobs = raw.get("jobs", {})
    if not isinstance(raw_jobs, dict):
        raise CollectorError("raw payload jobs must be an object", command=["analyze", "jobs"], exit_code=2)

    runs_by_key: dict[tuple[int, int], dict[str, Any]] = {}
    for index, item in enumerate(raw_runs):
        if not isinstance(item, dict):
            raise CollectorError(f"runs[{index}] must be an object", command=["analyze", "runs"], exit_code=2)
        requested = item.get("_requested_workflow") or _workflow_from_path(item.get("path"))
        if requested not in selected:
            continue
        normalized = _normalize_run(item, requested, command=["analyze", f"runs[{index}]"])
        runs_by_key[(normalized["id"], normalized["run_attempt"])] = normalized
    runs = sorted(runs_by_key.values(), key=lambda item: (item["id"], item["run_attempt"]))
    run_key_strings = {f"{run['id']}:{run['run_attempt']}" for run in runs}

    jobs_by_workflow: dict[str, list[dict[str, Any]]] = {wf: [] for wf in selected}
    job_records: list[dict[str, Any]] = []
    job_groups: dict[str, dict[str, list[dict[str, Any]]]] = {
        wf: {} for wf in selected
    }
    for key, group in raw_jobs.items():
        if key not in run_key_strings or not isinstance(group, dict):
            continue
        group_runs = runs_by_key.get(
            (
                group.get("run_id", -1) if isinstance(group.get("run_id"), int) else -1,
                group.get("run_attempt", -1) if isinstance(group.get("run_attempt"), int) else -1,
            )
        )
        if group_runs is None:
            continue
        workflow = group_runs["_requested_workflow"]
        group_workflow = group.get("workflow")
        if group_workflow is not None and group_workflow != workflow:
            raise CollectorError(
                f"jobs[{key}] workflow mismatch: {group_workflow!r} != {workflow!r}",
                command=["analyze", f"jobs[{key}]"],
                exit_code=2,
            )
        items = group.get("jobs")
        if not isinstance(items, list):
            raise CollectorError(
                f"jobs[{key}].jobs must be an array",
                command=["analyze", f"jobs[{key}]"],
                exit_code=2,
            )
        for index, raw_job in enumerate(items):
            normalized_job = _normalize_job(
                raw_job,
                label=f"jobs[{key}].jobs[{index}]",
                command=["analyze", f"jobs[{key}]"],
            )
            normalized_job["_run_id"] = group_runs["id"]
            normalized_job["_run_attempt"] = group_runs["run_attempt"]
            normalized_job["_workflow"] = workflow
            job_records.append(normalized_job)
            jobs_by_workflow[workflow].append(normalized_job)
            job_groups[workflow].setdefault(normalized_job["name"], []).append(normalized_job)

    workflow_metrics: dict[str, Any] = {}
    by_workflow_counts: dict[str, int] = {}
    by_workflow_attempt_counts: dict[str, int] = {}
    final_runs_by_id: dict[int, dict[str, Any]] = {}
    for run in runs:
        current = final_runs_by_id.get(run["id"])
        if current is None or run["run_attempt"] > current["run_attempt"]:
            final_runs_by_id[run["id"]] = run
    final_runs_all = sorted(final_runs_by_id.values(), key=lambda item: item["id"])
    for workflow in selected:
        workflow_attempts = [run for run in runs if run["_requested_workflow"] == workflow]
        workflow_final_by_id: dict[int, dict[str, Any]] = {}
        for run in workflow_attempts:
            current = workflow_final_by_id.get(run["id"])
            if current is None or run["run_attempt"] > current["run_attempt"]:
                workflow_final_by_id[run["id"]] = run
        workflow_runs = sorted(workflow_final_by_id.values(), key=lambda item: item["id"])
        by_workflow_counts[workflow] = len(workflow_runs)
        by_workflow_attempt_counts[workflow] = len(workflow_attempts)
        durations = [value for run in workflow_runs if (value := _run_duration(run)) is not None]
        queues = [value for run in workflow_runs if (value := _run_queue(run)) is not None]
        job_entries: list[dict[str, Any]] = []
        final_attempt_by_run = {run["id"]: run["run_attempt"] for run in workflow_runs}
        for job_name, records in sorted(job_groups[workflow].items()):
            final_job_records = [
                job
                for job in records
                if final_attempt_by_run.get(job["_run_id"]) == job["_run_attempt"]
            ]
            job_durations = [
                value for job in final_job_records if (value := _job_duration(job)) is not None
            ]
            job_queues = [
                value for job in final_job_records if (value := _job_queue(job)) is not None
            ]
            job_entries.append(
                {
                    "name": job_name,
                    "samples": len(final_job_records),
                    "attempt_samples": len(records),
                    "duration_seconds": _distribution(job_durations),
                    "queue_seconds": _distribution(job_queues),
                    "outcomes": _outcome_rate(final_job_records),
                }
            )
        workflow_metrics[workflow] = {
            "samples": len(workflow_runs),
            "unique_runs": len(workflow_runs),
            "attempt_samples": len(workflow_attempts),
            "duration_seconds": _distribution(durations),
            "queue_seconds": _distribution(queues),
            "outcomes": _outcome_rate(workflow_runs),
            "reruns": _rerun_metrics(workflow_attempts),
            "jobs": job_entries,
        }

    jobs_metrics: dict[str, dict[str, Any]] = {
        workflow: {entry["name"]: entry for entry in data["jobs"]}
        for workflow, data in workflow_metrics.items()
    }
    cache = _cache_metric(raw)
    lead_time = _lead_time_metric(raw, selected, final_runs_all)

    unavailable: list[dict[str, Any]] = []
    if cache["status"] != "available":
        unavailable.append({"metric": "cache_hit", "reason": cache["reason"]})
    if lead_time["merge_to_canary"]["status"] != "available":
        unavailable.append(
            {
                "metric": "merge_to_canary_lead_time",
                "reason": lead_time["merge_to_canary"]["reason"],
            }
        )
    for failure in raw.get("merge_lookup_failures", []):
        unavailable.append({"metric": "merge_to_canary_sample", **failure})

    data_source = {
        "mode": mode,
        "provider": "GitHub Actions REST API via gh api (read-only)" if mode == "live" else "offline fixture",
        "repository": raw.get("repository", REPO),
        "window_days": raw.get("window_days"),
        "cutoff": raw.get("cutoff"),
        "workflows": selected,
        "read_only": True,
        "endpoints": sorted(
            {
                receipt.get("endpoint")
                for receipt in (receipts or [])
                if isinstance(receipt, dict) and isinstance(receipt.get("endpoint"), str)
            }
        ),
        "receipts": receipts or [],
    }
    warnings = list(raw.get("warnings") or [])
    return {
        "schema_version": 1,
        "status": "ok",
        "mode": mode,
        "generated_at": _iso_utc(_utc_now()),
        "repository": raw.get("repository", REPO),
        "window_days": raw.get("window_days"),
        "cutoff": raw.get("cutoff"),
        "data_source": data_source,
        "sample_counts": {
            "workflow_runs": len(runs),
            "unique_run_ids": len({run["id"] for run in runs}),
            "job_records": len(job_records),
            "by_workflow": by_workflow_counts,
            "by_workflow_attempts": by_workflow_attempt_counts,
        },
        "metrics": {
            "workflows": workflow_metrics,
            "jobs": jobs_metrics,
            "cache_hit": cache,
            "lead_time": lead_time,
        },
        "unavailable": unavailable,
        "warnings": warnings,
        "blocked": None,
    }


def blocked_report(
    *,
    repository: str,
    mode: str,
    workflows: list[str],
    window_days: int | None,
    cutoff: str | None,
    reason: str,
    command: list[str] | str | None,
    exit_code: int | None,
    receipts: list[Any] | None = None,
    stderr: str | None = None,
    unavailable: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    blocked: dict[str, Any] = {
        "reason": reason,
        "command": command,
        "exit_code": exit_code,
    }
    if stderr:
        blocked["stderr_excerpt"] = stderr[:500]
    return {
        "schema_version": 1,
        "status": "blocked",
        "mode": mode,
        "generated_at": _iso_utc(_utc_now()),
        "repository": repository,
        "window_days": window_days,
        "cutoff": cutoff,
        "data_source": {
            "mode": mode,
            "provider": "GitHub Actions REST API via gh api (read-only)" if mode == "live" else "offline fixture",
            "repository": repository,
            "workflows": workflows,
            "read_only": True,
            "receipts": receipts or [],
        },
        "sample_counts": None,
        "metrics": None,
        "unavailable": unavailable or [],
        "blocked": blocked,
    }


class GhClient:
    """Small read-only wrapper around ``gh api`` with auditable receipts."""

    def __init__(
        self,
        executable: str = "gh",
        *,
        timeout: int = DEFAULT_TIMEOUT_SECONDS,
        no_proxy: bool = False,
        cwd: pathlib.Path | None = None,
    ) -> None:
        self.executable = executable
        self.timeout = timeout
        self.no_proxy = no_proxy
        self.cwd = cwd
        self.receipts: list[dict[str, Any]] = []
        self._receipt_lock = threading.Lock()

    def _environment(self) -> dict[str, str]:
        env = os.environ.copy()
        if self.no_proxy:
            for key in (
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "http_proxy",
                "https_proxy",
                "all_proxy",
            ):
                env.pop(key, None)
        return env

    def api(
        self,
        endpoint: str,
        *,
        headers: dict[str, str] | None = None,
        allow_failure: bool = False,
    ) -> Any:
        command = [self.executable, "api"]
        for key, value in (headers or {}).items():
            command.extend(["-H", f"{key}: {value}"])
        command.append(endpoint)
        started = dt.datetime.now(dt.timezone.utc)
        receipt: dict[str, Any] = {
            "command": command,
            "endpoint": endpoint,
            "method": "GET",
            "started_at": _iso_utc(started),
            "read_only": True,
        }
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        try:
            proc = subprocess.run(
                command,
                cwd=self.cwd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=self.timeout,
                env=self._environment(),
                creationflags=creationflags,
            )
        except FileNotFoundError as exc:
            receipt.update(
                {
                    "ok": False,
                    "exit_code": 127,
                    "stdout_bytes": 0,
                    "stderr_excerpt": str(exc)[:500],
                }
            )
            self._record(receipt)
            error = CollectorError(
                f"gh executable not found: {self.executable}",
                command=command,
                exit_code=127,
                stderr=str(exc),
            )
            if allow_failure:
                return None
            raise error from exc
        except subprocess.TimeoutExpired as exc:
            stderr = (
                exc.stderr.decode("utf-8", "replace")
                if isinstance(exc.stderr, bytes)
                else (exc.stderr or "")
            )
            receipt.update(
                {
                    "ok": False,
                    "exit_code": 124,
                    "stdout_bytes": 0,
                    "stderr_excerpt": f"gh api timed out after {self.timeout}s; {stderr}"[:500],
                }
            )
            self._record(receipt)
            error = CollectorError(
                f"gh api timed out after {self.timeout}s: {endpoint}",
                command=command,
                exit_code=124,
                stderr=stderr,
            )
            if allow_failure:
                return None
            raise error from exc
        except OSError as exc:
            receipt.update(
                {
                    "ok": False,
                    "exit_code": 126,
                    "stdout_bytes": 0,
                    "stderr_excerpt": str(exc)[:500],
                }
            )
            self._record(receipt)
            error = CollectorError(
                f"cannot start gh: {exc}",
                command=command,
                exit_code=126,
                stderr=str(exc),
            )
            if allow_failure:
                return None
            raise error from exc

        stdout_text = (proc.stdout or b"").decode("utf-8", "replace")
        stderr_excerpt = (proc.stderr or b"").decode("utf-8", "replace").strip()[:500]
        receipt.update(
            {
                "ok": proc.returncode == 0,
                "exit_code": proc.returncode,
                "stdout_bytes": len(proc.stdout or b""),
                "stderr_excerpt": stderr_excerpt,
            }
        )
        self._record(receipt)
        if proc.returncode != 0:
            lowered = stderr_excerpt.casefold()
            if "rate limit" in lowered or proc.returncode == 429:
                reason = f"GitHub API rate limit or throttling (exit {proc.returncode})"
            elif "auth" in lowered or "login" in lowered or proc.returncode == 401:
                reason = f"gh is not authenticated or credentials were rejected (exit {proc.returncode})"
            else:
                reason = f"gh api failed with exit code {proc.returncode}"
            error = CollectorError(reason, command=command, exit_code=proc.returncode, stderr=stderr_excerpt)
            if allow_failure:
                return None
            raise error
        try:
            return json.loads(stdout_text)
        except (ValueError, json.JSONDecodeError) as exc:
            error = CollectorError(
                f"gh api returned invalid JSON for {endpoint}: {exc}",
                command=command,
                exit_code=proc.returncode or 2,
                stderr=stderr_excerpt,
            )
            if allow_failure:
                return None
            raise error from exc

    def _record(self, receipt: dict[str, Any]) -> None:
        with self._receipt_lock:
            self.receipts.append(receipt)


def _discover_workflows(client: GhClient, repo: str, requested: list[str]) -> dict[str, dict[str, Any]]:
    endpoint = f"repos/{repo}/actions/workflows?per_page={PAGE_SIZE}"
    payload = client.api(endpoint)
    if not isinstance(payload, dict) or not isinstance(payload.get("workflows"), list):
        raise CollectorError(
            "workflow inventory response is missing the workflows array",
            command=["gh", "api", endpoint],
            exit_code=2,
        )
    inventory: dict[str, dict[str, Any]] = {}
    for item in payload["workflows"]:
        if not isinstance(item, dict):
            continue
        name = _workflow_from_path(item.get("path"))
        if name:
            inventory[name] = item
    missing = [name for name in requested if name not in inventory]
    if missing:
        raise CollectorError(
            "requested workflow not found in repository inventory: " + ", ".join(missing),
            command=["gh", "api", endpoint],
            exit_code=2,
        )
    return inventory


def _list_workflow_runs(
    client: GhClient,
    repo: str,
    workflow: str,
    workflow_id: Any,
    cutoff: str,
    warnings: list[str],
) -> list[dict[str, Any]]:
    encoded_cutoff = urllib.parse.quote(cutoff, safe="")
    runs: list[dict[str, Any]] = []
    seen: set[tuple[int, int]] = set()
    total_count: int | None = None
    for page in range(1, MAX_PAGES + 1):
        endpoint = (
            f"repos/{repo}/actions/workflows/{workflow_id}/runs"
            f"?created=%3E%3D{encoded_cutoff}&per_page={PAGE_SIZE}&page={page}"
        )
        payload = client.api(endpoint)
        if not isinstance(payload, dict) or not isinstance(payload.get("workflow_runs"), list):
            raise CollectorError(
                f"{workflow}: response is missing workflow_runs array",
                command=["gh", "api", endpoint],
                exit_code=2,
            )
        if isinstance(payload.get("total_count"), int):
            total_count = payload["total_count"]
        items = payload["workflow_runs"]
        for raw_run in items:
            run = _normalize_run(
                raw_run,
                workflow,
                command=["gh", "api", endpoint],
            )
            key = (run["id"], run["run_attempt"])
            if key not in seen:
                seen.add(key)
                runs.append(run)
        if len(items) < PAGE_SIZE:
            break
        if page == MAX_PAGES:
            warnings.append(
                f"{workflow}: pagination reached {MAX_PAGES} pages; sample may be truncated"
            )
    if total_count is not None and len(runs) < total_count:
        warnings.append(
            f"{workflow}: collected {len(runs)} run records from listing, API total_count={total_count}"
        )
    return runs


def _supplement_historical_attempts(
    client: GhClient,
    repo: str,
    workflow: str,
    latest_runs: list[dict[str, Any]],
    warnings: list[str],
) -> list[dict[str, Any]]:
    collected: dict[tuple[int, int], dict[str, Any]] = {
        (run["id"], run["run_attempt"]): run for run in latest_runs
    }
    for run in latest_runs:
        attempt_count = run["run_attempt"]
        if attempt_count <= 1:
            continue
        for attempt in range(1, attempt_count):
            endpoint = f"repos/{repo}/actions/runs/{run['id']}/attempts/{attempt}"
            payload = client.api(endpoint)
            if not isinstance(payload, dict):
                raise CollectorError(
                    f"{workflow}: historical attempt {attempt} for run {run['id']} is not an object",
                    command=["gh", "api", endpoint],
                    exit_code=2,
                )
            historical = _normalize_run(
                payload,
                workflow,
                expected_attempt=attempt,
                command=["gh", "api", endpoint],
            )
            collected[(historical["id"], historical["run_attempt"])] = historical
        missing = [
            attempt
            for attempt in range(1, attempt_count + 1)
            if (run["id"], attempt) not in collected
        ]
        if missing:
            warnings.append(
                f"{workflow}: run {run['id']} missing attempts {missing}"
            )
    return sorted(collected.values(), key=lambda item: (item["id"], item["run_attempt"]))


def _fetch_run_jobs(
    client: GhClient,
    repo: str,
    key: tuple[int, int],
) -> tuple[tuple[int, int], dict[str, Any]]:
    run_id, attempt = key
    raw_jobs: list[dict[str, Any]] = []
    for page in range(1, MAX_PAGES + 1):
        endpoint = (
            f"repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs"
            f"?per_page={PAGE_SIZE}&page={page}"
        )
        payload = client.api(endpoint)
        if not isinstance(payload, dict) or not isinstance(payload.get("jobs"), list):
            raise CollectorError(
                f"run {run_id} attempt {attempt}: response is missing jobs array",
                command=["gh", "api", endpoint],
                exit_code=2,
            )
        items = payload["jobs"]
        for index, raw_job in enumerate(items):
            raw_jobs.append(
                _normalize_job(
                    raw_job,
                    label=f"run {run_id} attempt {attempt} jobs[{index}]",
                    command=["gh", "api", endpoint],
                )
            )
        if len(items) < PAGE_SIZE:
            break
    return key, raw_jobs


def _collect_optional_merge_times(
    client: GhClient,
    repo: str,
    runs: list[dict[str, Any]],
    *,
    max_shas: int = 50,
) -> tuple[dict[str, str], list[dict[str, Any]]]:
    target_shas: list[str] = []
    seen: set[str] = set()
    for run in runs:
        if run["_requested_workflow"] not in LEAD_TARGET_WORKFLOWS or run.get("conclusion") != "success":
            continue
        sha = run.get("head_sha")
        if not isinstance(sha, str) or not sha or sha in seen:
            continue
        seen.add(sha)
        target_shas.append(sha)
    merge_times: dict[str, str] = {}
    failures: list[dict[str, Any]] = []
    for index, sha in enumerate(target_shas):
        if index >= max_shas:
            failures.append(
                {
                    "sha": sha,
                    "reason": f"merge lookup capped at {max_shas} unique SHAs",
                    "exit_code": None,
                }
            )
            continue
        endpoint = f"repos/{repo}/commits/{sha}/pulls"
        try:
            payload = client.api(
                endpoint,
                headers={"Accept": "application/vnd.github+json"},
            )
        except CollectorError as exc:
            failures.append(
                {
                    "sha": sha,
                    "reason": exc.message,
                    "exit_code": exc.exit_code,
                }
            )
            if exc.exit_code in (124, 127, 401, 403, 429):
                break
            continue
        if not isinstance(payload, list):
            failures.append({"sha": sha, "reason": "PR response is not an array", "exit_code": 2})
            continue
        merged_times = [
            item.get("merged_at")
            for item in payload
            if isinstance(item, dict) and isinstance(item.get("merged_at"), str)
        ]
        valid = sorted(
            value
            for value in merged_times
            if value and _parse_timestamp(value) is not None
        )
        if valid:
            merge_times[sha] = valid[0]
    return merge_times, failures


def collect_with_client(
    client: GhClient,
    *,
    repo: str = REPO,
    workflows: list[str] | None = None,
    window_days: int = 30,
    now: dt.datetime | None = None,
    workers: int = DEFAULT_WORKERS,
    include_merge_lookup: bool = True,
) -> dict[str, Any]:
    """Collect normalized run/job records using an injected read-only client."""

    if window_days <= 0:
        raise CollectorError("window_days must be positive", command=["collect"], exit_code=2)
    selected = list(dict.fromkeys(workflows or DEFAULT_WORKFLOWS))
    if not selected:
        raise CollectorError("at least one workflow is required", command=["collect"], exit_code=2)
    current = now or _utc_now()
    cutoff_dt = current.astimezone(dt.timezone.utc) - dt.timedelta(days=window_days)
    cutoff = _iso_utc(cutoff_dt)
    warnings: list[str] = []
    inventory = _discover_workflows(client, repo, selected)

    all_runs: list[dict[str, Any]] = []
    for workflow in selected:
        latest = _list_workflow_runs(
            client,
            repo,
            workflow,
            inventory[workflow].get("id", workflow),
            cutoff,
            warnings,
        )
        all_runs.extend(_supplement_historical_attempts(client, repo, workflow, latest, warnings))
    all_runs.sort(key=lambda item: (item["id"], item["run_attempt"]))

    jobs: dict[str, dict[str, Any]] = {}
    keys = [(run["id"], run["run_attempt"]) for run in all_runs]
    if keys:
        if workers <= 1:
            fetched = [_fetch_run_jobs(client, repo, key) for key in keys]
        else:
            with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, workers)) as pool:
                futures = [pool.submit(_fetch_run_jobs, client, repo, key) for key in keys]
                fetched = []
                first_error: BaseException | None = None
                for future in concurrent.futures.as_completed(futures):
                    try:
                        fetched.append(future.result())
                    except BaseException as exc:  # re-raise after all workers settle
                        if first_error is None:
                            first_error = exc
                if first_error is not None:
                    raise first_error
        workflow_by_key = {(run["id"], run["run_attempt"]): run["_requested_workflow"] for run in all_runs}
        for (run_id, attempt), job_list in sorted(fetched):
            jobs[f"{run_id}:{attempt}"] = {
                "run_id": run_id,
                "run_attempt": attempt,
                "workflow": workflow_by_key[(run_id, attempt)],
                "jobs": job_list,
            }

    merge_times: dict[str, str] = {}
    merge_failures: list[dict[str, Any]] = []
    if include_merge_lookup and all_runs:
        merge_times, merge_failures = _collect_optional_merge_times(client, repo, all_runs)
        if merge_failures:
            warnings.append(
                f"PR merge lookup was unavailable for {len(merge_failures)} commit(s); "
                "merge-to-canary lead time is partial."
            )
    return {
        "schema_version": 1,
        "repository": repo,
        "window_days": window_days,
        "cutoff": cutoff,
        "workflows": selected,
        "runs": all_runs,
        "jobs": jobs,
        "pr_merge_times": merge_times,
        "merge_lookup_failures": merge_failures,
        "warnings": warnings,
        "receipts": list(client.receipts),
    }


def collect_live(
    *,
    repo: str = REPO,
    workflows: list[str] | None = None,
    window_days: int = 30,
    gh: str = "gh",
    timeout: int = DEFAULT_TIMEOUT_SECONDS,
    no_proxy: bool = False,
    workers: int = DEFAULT_WORKERS,
    include_merge_lookup: bool = True,
    now: dt.datetime | None = None,
) -> dict[str, Any]:
    """Collect live data read-only from GitHub; raises CollectorError if blocked."""

    client = GhClient(gh, timeout=timeout, no_proxy=no_proxy)
    try:
        raw = collect_with_client(
            client,
            repo=repo,
            workflows=workflows,
            window_days=window_days,
            now=now,
            workers=workers,
            include_merge_lookup=include_merge_lookup,
        )
    except CollectorError as exc:
        exc.receipts = list(client.receipts)  # type: ignore[attr-defined]
        raise
    raw["receipts"] = list(client.receipts)
    return raw


def _workflow_list(raw_workflows: list[str] | None) -> list[str]:
    if not raw_workflows:
        return list(DEFAULT_WORKFLOWS)
    expanded: list[str] = []
    for value in raw_workflows:
        for part in value.split(","):
            name = part.strip()
            if name and name not in expanded:
                expanded.append(name)
    return expanded or list(DEFAULT_WORKFLOWS)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--workflow",
        action="append",
        help="workflow file name (repeatable or comma-separated); defaults to the four OKR workflows",
    )
    parser.add_argument("--window", type=int, default=30, help="lookback window in days")
    parser.add_argument("--json-out", type=pathlib.Path, help="write the JSON report to this path")
    parser.add_argument("--repo", default=REPO, help=f"owner/repository (default: {REPO})")
    parser.add_argument("--fixture", type=pathlib.Path, help="offline fixture JSON instead of live GitHub API")
    parser.add_argument("--gh", default="gh", help="gh executable path")
    parser.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_SECONDS, help="per-request gh timeout")
    parser.add_argument(
        "--no-proxy",
        action="store_true",
        help="remove HTTP(S)/ALL proxy variables only from this script's gh child processes",
    )
    parser.add_argument("--workers", type=int, default=DEFAULT_WORKERS, help="bounded job-fetch worker count (1..8)")
    parser.add_argument(
        "--skip-merge-lookup",
        action="store_true",
        help="skip optional /commits/{sha}/pulls calls used for merge-to-canary lead time",
    )
    args = parser.parse_args(argv)

    if args.window <= 0:
        parser.error("--window must be a positive integer")
    if args.workers < 1 or args.workers > 8:
        parser.error("--workers must be between 1 and 8")
    workflows = _workflow_list(args.workflow)
    cutoff = _iso_utc(_utc_now() - dt.timedelta(days=args.window))
    report: dict[str, Any]
    exit_code = 0
    try:
        if args.fixture is not None:
            fixture = load_json(args.fixture)
            if not isinstance(fixture, dict):
                raise CollectorError("fixture root must be an object", command=["fixture"], exit_code=2)
            if fixture.get("blocked"):
                blocked = fixture["blocked"]
                if not isinstance(blocked, dict):
                    raise CollectorError("fixture blocked must be an object", command=["fixture"], exit_code=2)
                report = blocked_report(
                    repository=fixture.get("repository", args.repo),
                    mode="fixture",
                    workflows=workflows,
                    window_days=fixture.get("window_days", args.window),
                    cutoff=fixture.get("cutoff", cutoff),
                    reason=str(blocked.get("reason") or "fixture reported a blocked collection"),
                    command=blocked.get("command"),
                    exit_code=blocked.get("exit_code"),
                    receipts=fixture.get("receipts") if isinstance(fixture.get("receipts"), list) else [],
                    unavailable=[{"metric": "collection", "reason": str(blocked.get("reason") or "blocked")}],
                )
                exit_code = 1
            else:
                raw, receipts = fixture_payload(fixture, workflows)
                report = analyze(raw, mode="fixture", receipts=receipts)
        else:
            cutoff = _iso_utc(_utc_now() - dt.timedelta(days=args.window))
            raw = collect_live(
                repo=args.repo,
                workflows=workflows,
                window_days=args.window,
                gh=args.gh,
                timeout=args.timeout,
                no_proxy=args.no_proxy,
                workers=args.workers,
                include_merge_lookup=not args.skip_merge_lookup,
            )
            report = analyze(raw, mode="live", receipts=raw.get("receipts", []))
    except CollectorError as exc:
        report = blocked_report(
            repository=args.repo,
            mode="fixture" if args.fixture is not None else "live",
            workflows=workflows,
            window_days=args.window,
            cutoff=cutoff,
            reason=exc.message,
            command=exc.command,
            exit_code=exc.exit_code,
            receipts=getattr(exc, "receipts", []),
            stderr=exc.stderr,
            unavailable=[{"metric": "collection", "reason": exc.message}],
        )
        exit_code = 1

    rendered = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return exit_code


if __name__ == "__main__":
    _configure_stdio_utf8()
    raise SystemExit(main())
