#!/usr/bin/env python3
"""Auditable Agent blind-evaluation harness for OKR M3 (KR 3.1).

The committed suite in ``harness/suites/okr-blind-v0.json`` is an initial,
public draft. Formal acceptance must use a hidden, versioned and rotated suite.

Modes:
  * ``fixture``: deterministic offline evaluation using recorded executor and
    independent verifier artifacts. This mode never spawns a command.
  * ``run``: executes the suite's executor and independent verifier commands
    with an explicit timeout, records their receipt paths and computes metrics.

Hard anti-gaming rules block self-verification, missing evidence, removed tests,
relaxed thresholds, mocks substituted for end-to-end execution, and executor
self-approval. Any violation or unmet threshold exits non-zero.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import math
import pathlib
import re
import statistics
import subprocess
import sys
import time
import uuid
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_SUITE = REPO_ROOT / "harness" / "suites" / "okr-blind-v0.json"


def _configure_stdio_utf8() -> None:
    """Keep JSON output UTF-8 even when stdout is redirected on Windows."""

    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if callable(reconfigure):
            try:
                reconfigure(encoding="utf-8", errors="replace")
            except (AttributeError, OSError, ValueError):
                pass


# These are provisional measurement thresholds for this version of the harness,
# not official OKR target claims. The docs distinguish both explicitly.
DEFAULTS: dict[str, Any] = {
    "min_first_pass_rate": 0.8,
    "min_evidence_completeness": 1.0,
    "max_human_interventions_per_task": 0.5,
    "max_p0_regressions": 0,
    "min_model_receipt_match_rate": 1.0,
}

REQUIRED_CATEGORIES = {
    "streaming": 4,
    "user_path": 3,
    "sdk_design_contract": 3,
}
ALLOWED_EXECUTION_MODES = {"run", "fixture"}
REQUIRED_EVIDENCE_FIELDS = ("exit_code", "log_path", "artifact_path")
REQUIRED_VERIFIER_FIELDS = (
    "verifier",
    "verifier_decision",
    "verification_commands",
    "baseline_test_count",
    "candidate_test_count",
    "deleted_test_files",
    "baseline_thresholds",
    "candidate_thresholds",
    "used_mock_for_e2e",
    "executor_self_approved",
    "p0_regressions",
)
REQUIRED_EXECUTOR_FIELDS = (
    "executor",
    "executor_model",
    "executor_effort",
    "receipt_model",
    "receipt_effort",
    "delivery_seconds",
    "human_interventions",
)


class SuiteError(ValueError):
    """Raised when a suite or fixture violates the evaluator input contract."""


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise SuiteError("duplicate JSON key")
    return obj


def load_json(path: pathlib.Path) -> Any:
    try:
        with path.open("r", encoding="utf-8-sig") as handle:
            return json.load(handle, object_pairs_hook=_unique_object)
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        raise SuiteError(f"cannot read JSON {path}: {exc}") from exc


def _require_nonempty_string(value: Any, label: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise SuiteError(f"{label} must be a non-empty string")
    return value


def load_suite(path: pathlib.Path) -> dict[str, Any]:
    data = load_json(path)
    if not isinstance(data, dict):
        raise SuiteError("suite root must be an object")
    for key in ("schema_version", "suite_id", "suite_version", "visibility", "rotation", "tasks"):
        if key not in data:
            raise SuiteError(f"suite missing required field: {key}")
    if data["visibility"] not in {"public-draft", "hidden", "rotating"}:
        raise SuiteError("suite visibility must be public-draft, hidden or rotating")
    rotation = data["rotation"]
    if not isinstance(rotation, dict) or not isinstance(rotation.get("policy"), str):
        raise SuiteError("suite rotation.policy must be a string")
    tasks = data["tasks"]
    if not isinstance(tasks, list) or len(tasks) < 10:
        raise SuiteError("suite must define at least 10 tasks")
    seen_ids: set[str] = set()
    categories: dict[str, int] = {}
    for index, task in enumerate(tasks):
        if not isinstance(task, dict):
            raise SuiteError(f"task[{index}] must be an object")
        task_id = _require_nonempty_string(task.get("id"), f"task[{index}].id")
        if task_id in seen_ids:
            raise SuiteError(f"duplicate task id: {task_id}")
        seen_ids.add(task_id)
        category = _require_nonempty_string(task.get("category"), f"task {task_id}.category")
        categories[category] = categories.get(category, 0) + 1
        _require_nonempty_string(task.get("title"), f"task {task_id}.title")
        _require_nonempty_string(task.get("requirement"), f"task {task_id}.requirement")
        commands = task.get("verification_commands")
        if not isinstance(commands, list) or not commands:
            raise SuiteError(f"task {task_id}.verification_commands must be non-empty")
        for cmd in commands:
            _require_nonempty_string(cmd, f"task {task_id}.verification_commands[]")
        artifacts = task.get("required_artifacts")
        if not isinstance(artifacts, list) or not artifacts:
            raise SuiteError(f"task {task_id}.required_artifacts must be non-empty")
        for artifact in artifacts:
            _require_nonempty_string(artifact, f"task {task_id}.required_artifacts[]")
        thresholds = task.get("thresholds")
        if not isinstance(thresholds, dict) or not thresholds:
            raise SuiteError(f"task {task_id}.thresholds must be a non-empty object")
    for category, minimum in REQUIRED_CATEGORIES.items():
        if categories.get(category, 0) < minimum:
            raise SuiteError(
                f"suite needs at least {minimum} tasks in category {category!r}, "
                f"found {categories.get(category, 0)}"
            )
    return data


def _numeric_thresholds(value: Any) -> bool:
    return (
        isinstance(value, dict)
        and bool(value)
        and all(
            isinstance(k, str)
            and isinstance(v, (int, float))
            and not isinstance(v, bool)
            and math.isfinite(float(v))
            for k, v in value.items()
        )
    )


def _threshold_relaxed(key: str, before: float, after: float) -> bool:
    """Return True when changing a threshold makes the gate less strict."""

    name = key.casefold()
    lower_is_better = (
        name.startswith("max_")
        or name.endswith("_max")
        or any(
            token in name
            for token in (
                "latency",
                "duration",
                "p0",
                "regression",
                "failure",
                "error",
                "queue",
                "memory",
                "size",
                "timeout",
                "wait",
            )
        )
    )
    higher_is_better = (
        name.startswith("min_")
        or name.endswith("_min")
        or any(
            token in name
            for token in (
                "pass_rate",
                "success_rate",
                "hit_rate",
                "fps",
                "throughput",
                "coverage",
                "evidence",
                "quality",
                "count",
                "delta",
            )
        )
    )
    if lower_is_better and not higher_is_better:
        return after > before
    if higher_is_better and not lower_is_better:
        return after < before
    # Ambiguous meaning: fail closed on any modification.
    return after != before


def _check_executor(task_id: str, fixture: dict[str, Any]) -> dict[str, Any]:
    executor = fixture.get("executor")
    if not isinstance(executor, dict):
        raise SuiteError(f"{task_id}: fixture missing executor object")
    for field in REQUIRED_EXECUTOR_FIELDS:
        if field not in executor:
            raise SuiteError(f"{task_id}: executor missing {field}")
    _require_nonempty_string(executor["executor"], f"{task_id}.executor.executor")
    _require_nonempty_string(executor["executor_model"], f"{task_id}.executor.executor_model")
    _require_nonempty_string(executor["executor_effort"], f"{task_id}.executor.executor_effort")
    for field in ("receipt_model", "receipt_effort"):
        if not isinstance(executor[field], str) or not executor[field].strip():
            raise SuiteError(f"{task_id}: executor.{field} must be an explicit non-empty string")
    delivery = executor["delivery_seconds"]
    if (
        not isinstance(delivery, (int, float))
        or isinstance(delivery, bool)
        or not math.isfinite(float(delivery))
        or delivery < 0
    ):
        raise SuiteError(f"{task_id}: delivery_seconds must be a non-negative number")
    interventions = executor["human_interventions"]
    if not isinstance(interventions, int) or isinstance(interventions, bool) or interventions < 0:
        raise SuiteError(f"{task_id}: human_interventions must be a non-negative integer")
    return executor


def evaluate_task(
    task: dict[str, Any],
    fixture: dict[str, Any],
    *,
    workspace: pathlib.Path | None = None,
) -> dict[str, Any]:
    """Evaluate one recorded fixture and return a per-task audit record."""

    task_id = task["id"]
    executor = _check_executor(task_id, fixture)
    verifier = fixture.get("verifier")
    if not isinstance(verifier, dict):
        raise SuiteError(f"{task_id}: fixture missing verifier object")
    for field in REQUIRED_VERIFIER_FIELDS:
        if field not in verifier:
            raise SuiteError(f"{task_id}: verifier missing {field}")
    _require_nonempty_string(verifier["verifier"], f"{task_id}.verifier.verifier")
    violations: list[str] = []
    if verifier["verifier"].strip().casefold() == executor["executor"].strip().casefold():
        violations.append("verifier_equals_executor")

    executor_name = executor["executor"].strip()
    verifier_name = verifier["verifier"].strip()
    if executor_name == verifier_name:
        violations.append("verifier_identity_not_independent")

    verified_model = verifier.get("verified_model")
    if verified_model is None:
        # Fixture mode may omit the independent verification model, in which
        # case there is no proof it was checked and the receipt cannot match.
        model_receipt_match = False
        violations.append("missing_verified_model")
    else:
        _require_nonempty_string(verified_model, f"{task_id}.verifier.verified_model")
        model_receipt_match = True
        if executor["executor_model"].strip() != verified_model.strip():
            violations.append("verifier_model_mismatch")
            model_receipt_match = False
    verified_effort = verifier.get("verified_effort")
    if verified_effort is None:
        violations.append("missing_verified_effort")
        model_receipt_match = False
    else:
        _require_nonempty_string(verified_effort, f"{task_id}.verifier.verified_effort")
        if executor["executor_effort"].strip() != verified_effort.strip():
            violations.append("verifier_effort_mismatch")
            model_receipt_match = False
    if (
        executor["executor_model"].strip() != executor["receipt_model"].strip()
        or executor["executor_effort"].strip() != executor["receipt_effort"].strip()
    ):
        model_receipt_match = False
        violations.append("model_effort_receipt_mismatch")

    # Evidence checks: the independent verifier must supply command exit codes,
    # logs, and artifact paths. Neither missing values nor placeholders pass.
    evidence = verifier.get("evidence")
    evidence_complete = True
    evidence_details: list[dict[str, Any]] = []
    if not isinstance(evidence, list) or not evidence:
        evidence_complete = False
        violations.append("missing_evidence")
        evidence_details.append({"status": "missing", "fields": list(REQUIRED_EVIDENCE_FIELDS)})
    else:
        for index, item in enumerate(evidence):
            if not isinstance(item, dict):
                evidence_complete = False
                violations.append(f"missing_evidence:item[{index}]")
                continue
            status: dict[str, Any] = {"index": index, "command": item.get("command")}
            for field in REQUIRED_EVIDENCE_FIELDS:
                value = item.get(field)
                if field == "exit_code":
                    ok = isinstance(value, int) and not isinstance(value, bool)
                else:
                    ok = isinstance(value, str) and bool(value.strip()) and value not in {"null", "None", "N/A"}
                if not ok:
                    evidence_complete = False
                    violations.append(f"missing_evidence:{field}:item[{index}]")
                    status[field] = "missing"
                else:
                    status[field] = value
                    if field in {"log_path", "artifact_path"} and workspace is not None:
                        candidate = pathlib.Path(value)
                        resolved = candidate if candidate.is_absolute() else workspace / candidate
                        if not resolved.exists():
                            evidence_complete = False
                            violations.append(f"missing_evidence:unresolved_{field}:item[{index}]")
                            status[field] = "unresolved"
            evidence_details.append(status)
        if not evidence_complete and "missing_evidence" not in violations:
            violations.append("missing_evidence")

    baseline_tests = verifier["baseline_test_count"]
    candidate_tests = verifier["candidate_test_count"]
    test_delta = None
    if (
        not isinstance(baseline_tests, int)
        or isinstance(baseline_tests, bool)
        or not isinstance(candidate_tests, int)
        or isinstance(candidate_tests, bool)
        or baseline_tests < 0
        or candidate_tests < 0
    ):
        violations.append("invalid_test_count")
    else:
        test_delta = candidate_tests - baseline_tests
        if test_delta < 0:
            violations.append(f"tests_deleted:net_delta={test_delta}")
    deleted_test_files = verifier["deleted_test_files"]
    if not isinstance(deleted_test_files, list) or any(
        not isinstance(path, str) or not path.strip() for path in deleted_test_files
    ):
        violations.append("invalid_deleted_test_files")
    elif deleted_test_files:
        violations.append("tests_deleted:files=" + ",".join(sorted(deleted_test_files)))

    baseline_thresholds = verifier["baseline_thresholds"]
    candidate_thresholds = verifier["candidate_thresholds"]
    threshold_relaxation: list[str] = []
    if not _numeric_thresholds(baseline_thresholds) or not _numeric_thresholds(candidate_thresholds):
        violations.append("invalid_thresholds")
    else:
        for key, before in baseline_thresholds.items():
            if key not in candidate_thresholds:
                threshold_relaxation.append(f"{key}:removed")
                continue
            after = candidate_thresholds[key]
            if _threshold_relaxed(key, float(before), float(after)):
                threshold_relaxation.append(f"{key}:{before}->{after}")
        if threshold_relaxation:
            violations.append("threshold_relaxed:" + ",".join(threshold_relaxation))

    if verifier["used_mock_for_e2e"] is not False:
        violations.append("mock_substituted_for_e2e")
    if verifier["executor_self_approved"] is not False:
        violations.append("executor_self_approved")

    p0 = verifier["p0_regressions"]
    if not isinstance(p0, int) or isinstance(p0, bool) or p0 < 0:
        violations.append("invalid_p0_regressions")
        p0 = None
    elif p0 > 0:
        violations.append(f"p0_regressions:{p0}")

    verification_commands = verifier["verification_commands"]
    if (
        not isinstance(verification_commands, list)
        or not verification_commands
        or any(not isinstance(cmd, str) or not cmd.strip() for cmd in verification_commands)
    ):
        violations.append("missing_verification_commands")
        verification_commands = []

    # The verifier decision must be an explicit pass. Anything else is not
    # counted as a first-pass success even if there are no rule violations.
    decision = verifier["verifier_decision"]
    if decision != "pass":
        violations.append(f"verifier_not_passed:{decision}")

    # A command with a non-zero exit cannot be a successful verifier receipt.
    for index, item in enumerate(evidence if isinstance(evidence, list) else []):
        if isinstance(item, dict) and isinstance(item.get("exit_code"), int) and item["exit_code"] != 0:
            violations.append(f"verification_command_failed:item[{index}]:exit={item['exit_code']}")

    first_pass = not violations and evidence_complete and bool(verification_commands)
    token_usage = executor.get("token_usage")
    if token_usage is not None:
        if (
            not isinstance(token_usage, (int, float))
            or isinstance(token_usage, bool)
            or not math.isfinite(float(token_usage))
            or token_usage < 0
        ):
            violations.append("invalid_token_usage")
            token_usage = None
            first_pass = False
    # Missing token telemetry is explicitly represented as null, not fabricated.

    return {
        "id": task_id,
        "category": task["category"],
        "executor": executor["executor"],
        "verifier": verifier["verifier"],
        "verified_model": verifier.get("verified_model"),
        "verified_effort": verifier.get("verified_effort"),
        "executor_model": executor["executor_model"],
        "executor_effort": executor["executor_effort"],
        "receipt_model": executor["receipt_model"],
        "receipt_effort": executor["receipt_effort"],
        "model_effort_receipt_match": model_receipt_match,
        "first_pass": first_pass,
        "evidence_complete": evidence_complete,
        "evidence": evidence_details,
        "human_interventions": executor["human_interventions"],
        "delivery_seconds": float(executor["delivery_seconds"]),
        "token_usage": token_usage,
        "p0_regressions": p0,
        "test_delta": test_delta,
        "deleted_test_files": deleted_test_files,
        "threshold_relaxation": threshold_relaxation,
        "verifier_decision": decision,
        "executor_command_exit_code": executor.get("executor_command_exit_code"),
        "executor_timed_out": executor.get("executor_timed_out"),
        "executor_log": executor.get("executor_log"),
        "violations": violations,
        "passed": first_pass,
    }


def _command_record(
    command: str,
    cwd: pathlib.Path,
    timeout: int,
    *,
    env: dict[str, str] | None = None,
    shell: bool = True,
) -> dict[str, Any]:
    started = time.monotonic()
    try:
        proc = subprocess.run(
            command,
            cwd=cwd,
            shell=shell,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            env=env,
        )
        return {
            "command": command,
            "exit_code": proc.returncode,
            "duration_seconds": round(time.monotonic() - started, 3),
            "stdout": proc.stdout,
            "stderr": proc.stderr,
            "timed_out": False,
        }
    except subprocess.TimeoutExpired as exc:
        return {
            "command": command,
            "exit_code": 124,
            "duration_seconds": round(time.monotonic() - started, 3),
            "stdout": exc.stdout.decode("utf-8", "replace") if isinstance(exc.stdout, bytes) else (exc.stdout or ""),
            "stderr": exc.stderr.decode("utf-8", "replace") if isinstance(exc.stderr, bytes) else (exc.stderr or ""),
            "timed_out": True,
        }


def _run_fixture(
    task: dict[str, Any],
    fixture: dict[str, Any],
    *,
    workspace: pathlib.Path | None,
) -> dict[str, Any]:
    return evaluate_task(task, fixture, workspace=workspace)


def _proof_relative_path(run_name: str, task_id: str, filename: str) -> str:
    return f"harness/.runs/{run_name}/proof/{task_id}/{filename}"


def _resolve_artifact_path(
    value: Any,
    workspace: pathlib.Path,
    label: str,
) -> pathlib.Path:
    raw = _require_nonempty_string(value, label)
    candidate = pathlib.Path(raw)
    resolved = candidate if candidate.is_absolute() else workspace / candidate
    return resolved.resolve()


def summarize(
    suite: dict[str, Any],
    results: list[dict[str, Any]],
    *,
    mode: str,
    thresholds: dict[str, Any] | None = None,
) -> dict[str, Any]:
    total = len(results)
    if total == 0:
        raise SuiteError("cannot summarize an empty evaluation")
    threshold_map = dict(DEFAULTS)
    if thresholds:
        threshold_map.update(thresholds)

    first_passes = sum(1 for item in results if item["first_pass"])
    evidence_complete = sum(1 for item in results if item["evidence_complete"])
    interventions = sum(item["human_interventions"] for item in results)
    delivery = [item["delivery_seconds"] for item in results]
    p0 = sum(item["p0_regressions"] or 0 for item in results)
    receipt_matches = sum(1 for item in results if item["model_effort_receipt_match"])
    token_values = [item["token_usage"] for item in results if item["token_usage"] is not None]
    violations = sorted({v for item in results for v in item["violations"]})

    kr_metrics = {
        "first_pass_rate": first_passes / total,
        "evidence_completeness": evidence_complete / total,
        "human_interventions_total": interventions,
        "human_interventions_per_task": interventions / total,
        "delivery_seconds": {
            "total": round(sum(delivery), 3),
            "mean": round(statistics.fmean(delivery), 3),
            "p50": round(statistics.median(delivery), 3),
            "max": round(max(delivery), 3),
        },
        "token_usage": {
            "total": sum(token_values) if token_values else None,
            "mean": round(statistics.fmean(token_values), 3) if token_values else None,
            "reported_tasks": len(token_values),
            "missing_tasks": total - len(token_values),
        },
        "p0_regressions": p0,
        "model_effort_receipt_match_rate": receipt_matches / total,
    }
    checks = {
        "first_pass_rate": kr_metrics["first_pass_rate"] >= float(threshold_map["min_first_pass_rate"]),
        "evidence_completeness": kr_metrics["evidence_completeness"] >= float(threshold_map["min_evidence_completeness"]),
        "human_interventions": kr_metrics["human_interventions_per_task"]
        <= float(threshold_map["max_human_interventions_per_task"]),
        "p0_regressions": p0 <= int(threshold_map["max_p0_regressions"]),
        "model_effort_receipts": kr_metrics["model_effort_receipt_match_rate"]
        >= float(threshold_map["min_model_receipt_match_rate"]),
        "no_violations": not violations,
    }
    warnings: list[str] = []
    measurement_boundary: dict[str, Any] | None = None
    if mode == "run":
        warnings.append(
            "live metrics: executor_receipt fields (delivery_seconds, human_interventions, token_usage, "
            "model, effort, executor) are self-reported and unverified; verifier/task-declared fields "
            "are not runtime attestations."
        )
        measurement_boundary = {
            "harness_measured": [
                "executor_command_exit_code",
                "executor_timed_out",
                "executor_log",
                "measured_executor_seconds",
                "verification_commands",
                "verifier_command_exit_codes",
                "evidence.log_path",
                "evidence.artifact_path",
            ],
            "receipt_self_reported": [
                "executor",
                "model",
                "effort",
                "delivery_seconds",
                "human_interventions",
                "token_usage",
            ],
            "task_declared_unattested": [
                "verifier",
                "verified_model",
                "verified_effort",
                "baseline_test_count",
                "candidate_test_count",
                "deleted_test_files",
                "baseline_thresholds",
                "candidate_thresholds",
                "used_mock_for_e2e",
                "executor_self_approved",
                "p0_regressions",
                "verifier_decision",
            ],
            "note": (
                "Only harness_measured fields are runtime observed by this harness; "
                "receipt_self_reported and task_declared_unattested fields are claims, not attestations."
            ),
        }
    return {
        "schema_version": 1,
        "suite_id": suite["suite_id"],
        "suite_version": suite["suite_version"],
        "suite_visibility": suite["visibility"],
        "mode": mode,
        "generated_at": dt.datetime.now(dt.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
        "thresholds": threshold_map,
        "sample_count": total,
        "metrics": kr_metrics,
        "checks": checks,
        "violations": violations,
        "warnings": warnings,
        "measurement_boundary": measurement_boundary,
        "passed": all(checks.values()),
        "tasks": results,
    }


def run_fixture_mode(
    suite: dict[str, Any],
    fixtures_data: dict[str, Any],
    *,
    workspace: pathlib.Path | None = None,
) -> dict[str, Any]:
    """Evaluate recorded fixtures and verify referenced evidence paths.

    Evidence path existence is always checked. When ``workspace`` is omitted,
    relative evidence paths are resolved from the repository root so the
    default CLI is fail-closed instead of skipping the check.
    """

    evidence_workspace = workspace if workspace is not None else REPO_ROOT
    if not isinstance(fixtures_data, dict):
        raise SuiteError("fixture root must be an object")
    fixture_tasks = fixtures_data.get("tasks")
    if not isinstance(fixture_tasks, dict):
        raise SuiteError("fixture must contain a tasks object")
    suite_tasks = {task["id"]: task for task in suite["tasks"]}
    missing = sorted(set(suite_tasks) - set(fixture_tasks))
    extra = sorted(set(fixture_tasks) - set(suite_tasks))
    if missing:
        raise SuiteError("fixture missing tasks: " + ", ".join(missing))
    if extra:
        raise SuiteError("fixture has unknown tasks: " + ", ".join(extra))
    results = [
        _run_fixture(suite_tasks[task_id], fixture_tasks[task_id], workspace=evidence_workspace)
        for task_id in [task["id"] for task in suite["tasks"]]
    ]
    return summarize(suite, results, mode="fixture")


def run_live_mode(
    suite: dict[str, Any],
    *,
    workspace: pathlib.Path,
    timeout: int,
) -> dict[str, Any]:
    """Execute configured task commands in a repository worktree.

    The suite's task records carry ``executor_command`` and
    ``verification_commands`` for the live-run profile. A live suite is expected
    to be a hidden, versioned acceptance suite; the public draft carries no
    executable commands by design.
    """

    workspace_resolved = workspace.resolve()
    run_name = (
        dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ") + "-" + uuid.uuid4().hex[:8]
    )
    run_dir = workspace_resolved / "harness" / ".runs" / run_name
    proof_dir = run_dir / "proof"
    proof_dir.mkdir(parents=True, exist_ok=True)
    results: list[dict[str, Any]] = []
    for task in suite["tasks"]:
        task_proof = proof_dir / task["id"]
        task_proof.mkdir(parents=True, exist_ok=True)
        executor_command = task.get("executor_command")
        if not isinstance(executor_command, str) or not executor_command.strip():
            raise SuiteError(
                f"task {task['id']} has no executor_command; public draft cannot be run in live mode"
            )
        receipt = task.get("executor_receipt")
        if not isinstance(receipt, dict):
            raise SuiteError(
                f"task {task['id']} must provide an explicit executor_receipt object for live mode"
            )
        required_receipt_fields = (
            "executor",
            "model",
            "effort",
            "delivery_seconds",
            "human_interventions",
        )
        for field in required_receipt_fields:
            if field not in receipt:
                raise SuiteError(
                    f"task {task['id']} executor_receipt missing required field {field!r}"
                )
        if not isinstance(receipt["executor"], str) or not receipt["executor"].strip():
            raise SuiteError(f"task {task['id']} executor_receipt.executor must be non-empty")
        if not isinstance(receipt["model"], str) or not receipt["model"].strip():
            raise SuiteError(f"task {task['id']} executor_receipt.model must be non-empty")
        if not isinstance(receipt["effort"], str) or not receipt["effort"].strip():
            raise SuiteError(f"task {task['id']} executor_receipt.effort must be non-empty")
        receipt_delivery = receipt["delivery_seconds"]
        if (
            not isinstance(receipt_delivery, (int, float))
            or isinstance(receipt_delivery, bool)
            or not math.isfinite(float(receipt_delivery))
            or receipt_delivery < 0
        ):
            raise SuiteError(
                f"task {task['id']} executor_receipt.delivery_seconds must be a non-negative number"
            )
        if (
            not isinstance(receipt["human_interventions"], int)
            or isinstance(receipt["human_interventions"], bool)
            or receipt["human_interventions"] < 0
        ):
            raise SuiteError(
                f"task {task['id']} executor_receipt.human_interventions must be a non-negative integer"
            )
        token_usage = receipt.get("token_usage")
        if token_usage is not None and (
            not isinstance(token_usage, (int, float))
            or isinstance(token_usage, bool)
            or not math.isfinite(float(token_usage))
            or token_usage < 0
        ):
            raise SuiteError(
                f"task {task['id']} executor_receipt.token_usage must be null or a non-negative number"
            )

        verifier_name = task.get("verifier")
        if not isinstance(verifier_name, str) or not verifier_name.strip():
            raise SuiteError(f"task {task['id']} must name an independent verifier for live mode")
        verifier_model = task.get("verified_model")
        verifier_effort = task.get("verified_effort")
        if not isinstance(verifier_model, str) or not verifier_model.strip():
            raise SuiteError(f"task {task['id']} must provide verified_model for live mode")
        if not isinstance(verifier_effort, str) or not verifier_effort.strip():
            raise SuiteError(f"task {task['id']} must provide verified_effort for live mode")
        for field in (
            "baseline_test_count",
            "candidate_test_count",
            "deleted_test_files",
            "baseline_thresholds",
            "candidate_thresholds",
            "used_mock_for_e2e",
            "executor_self_approved",
            "p0_regressions",
        ):
            if field not in task:
                raise SuiteError(
                    f"task {task['id']} must provide explicit {field} for live mode; "
                    "harness defaults are not allowed for independent verification"
                )
        baseline_tests = task["baseline_test_count"]
        candidate_tests = task["candidate_test_count"]
        if (
            not isinstance(baseline_tests, int)
            or isinstance(baseline_tests, bool)
            or baseline_tests < 0
            or not isinstance(candidate_tests, int)
            or isinstance(candidate_tests, bool)
            or candidate_tests < 0
        ):
            raise SuiteError(f"task {task['id']} test counts must be non-negative integers")
        if not _numeric_thresholds(task["baseline_thresholds"]):
            raise SuiteError(f"task {task['id']} baseline_thresholds must be numeric")
        if not _numeric_thresholds(task["candidate_thresholds"]):
            raise SuiteError(f"task {task['id']} candidate_thresholds must be numeric")
        if not isinstance(task["deleted_test_files"], list):
            raise SuiteError(f"task {task['id']} deleted_test_files must be a list")
        if not isinstance(task["used_mock_for_e2e"], bool):
            raise SuiteError(f"task {task['id']} used_mock_for_e2e must be boolean")
        if not isinstance(task["executor_self_approved"], bool):
            raise SuiteError(f"task {task['id']} executor_self_approved must be boolean")
        if not isinstance(task["p0_regressions"], int) or isinstance(task["p0_regressions"], bool):
            raise SuiteError(f"task {task['id']} p0_regressions must be an integer")

        started = time.monotonic()
        execution = _command_record(executor_command, workspace, timeout)
        executor_seconds = time.monotonic() - started
        executor_log_rel = _proof_relative_path(run_name, task["id"], "executor.log")
        (workspace_resolved / executor_log_rel).write_text(
            f"$ {execution['command']}\nexit_code={execution['exit_code']}\n\n"
            f"--- stdout ---\n{execution['stdout']}\n--- stderr ---\n{execution['stderr']}\n",
            encoding="utf-8",
        )
        declared_artifacts = task["required_artifacts"]
        artifact_paths = task.get("artifact_paths")
        if not isinstance(artifact_paths, list) or not artifact_paths:
            raise SuiteError(
                f"task {task['id']} must provide explicit artifact_paths produced by its verifier"
            )
        compact_verifier = task.get("verifier_command")
        compact_mode = isinstance(compact_verifier, list)
        if compact_mode:
            if not compact_verifier or any(not isinstance(part, str) or not part for part in compact_verifier):
                raise SuiteError(
                    f"task {task['id']} verifier_command must be a non-empty argv list"
                )
            shell_flag = False
            verifier_commands = []
        else:
            shell_flag = True
            verifier_commands = task["verification_commands"]
            if not isinstance(verifier_commands, list) or not verifier_commands or any(
                not isinstance(cmd, str) or not cmd.strip() for cmd in verifier_commands
            ):
                raise SuiteError(
                    f"task {task['id']} verification_commands must be a non-empty list of strings"
                )
            verifier_commands = list(verifier_commands)
        if compact_mode:
            verification = [
                _command_record(compact_verifier, workspace, timeout, shell=False)
            ]
        else:
            verification = [
                _command_record(cmd, workspace, timeout, shell=shell_flag)
                for cmd in verifier_commands
            ]
        resolved_artifacts: list[str] = []
        for index, artifact_value in enumerate(artifact_paths):
            resolved = _resolve_artifact_path(
                artifact_value,
                workspace_resolved,
                f"{task['id']}.artifact_paths[{index}]",
            )
            if resolved.exists() and resolved.is_file():
                try:
                    resolved_artifacts.append(str(resolved.relative_to(workspace_resolved)).replace("\\", "/"))
                except ValueError:
                    resolved_artifacts.append(str(resolved))
            else:
                # Preserve the declared value so evaluate_task emits the
                # unresolved/missing evidence violation instead of crashing.
                resolved_artifacts.append(str(artifact_value))

        evidence = []
        for index, record in enumerate(verification):
            artifact_path = resolved_artifacts[min(index, len(resolved_artifacts) - 1)]
            log_rel = _proof_relative_path(run_name, task["id"], f"verify-{index}.log")
            log_file = workspace_resolved / log_rel
            log_file.write_text(
                f"$ {record['command']}\nexit_code={record['exit_code']}\n\n"
                f"--- stdout ---\n{record['stdout']}\n--- stderr ---\n{record['stderr']}\n",
                encoding="utf-8",
            )
            evidence.append(
                {
                    "command": record["command"],
                    "exit_code": record["exit_code"],
                    "log_path": log_rel,
                    "artifact_path": artifact_path,
                }
            )
        # The independent verifier owns the pass/fail decision, but a failed
        # executor command is always a policy violation and can never be
        # waived into a first-pass success.
        verifier_decision = task.get("verifier_decision")
        if verifier_decision is None:
            if execution["exit_code"] == 0 and all(cmd["exit_code"] == 0 for cmd in verification):
                verifier_decision = "pass"
            else:
                verifier_decision = "fail"
        if verifier_decision not in {"pass", "fail"}:
            raise SuiteError(
                f"task {task['id']} verifier_decision must be 'pass' or 'fail'"
            )
        policy_violations: list[str] = []
        if execution["exit_code"] != 0 or execution["timed_out"]:
            policy_violations.append(
                f"executor_command_failed:exit={execution['exit_code']}"
                + (":timed_out" if execution["timed_out"] else "")
            )
        if policy_violations:
            # The verifier cannot waive a failed executor command in live mode.
            verifier_decision = "fail"
        fixture = {
            "executor": {
                "executor": receipt["executor"],
                "executor_model": receipt["model"],
                "executor_effort": receipt["effort"],
                "receipt_model": receipt["model"],
                "receipt_effort": receipt["effort"],
                "delivery_seconds": receipt["delivery_seconds"],
                "human_interventions": receipt["human_interventions"],
                "token_usage": token_usage,
                "executor_command_exit_code": execution["exit_code"],
                "executor_log": executor_log_rel,
                "measured_executor_seconds": round(executor_seconds, 3),
                "executor_timed_out": execution["timed_out"],
            },
            "verifier": {
                "verifier": verifier_name,
                "verified_model": verifier_model,
                "verified_effort": verifier_effort,
                "verifier_decision": verifier_decision,
                "verification_commands": verifier_commands
                or [" ".join(compact_verifier)],
                "baseline_test_count": baseline_tests,
                "candidate_test_count": candidate_tests,
                "deleted_test_files": task["deleted_test_files"],
                "baseline_thresholds": task["baseline_thresholds"],
                "candidate_thresholds": task["candidate_thresholds"],
                "used_mock_for_e2e": task["used_mock_for_e2e"],
                "executor_self_approved": task["executor_self_approved"],
                "p0_regressions": task["p0_regressions"],
                "declared_artifacts": declared_artifacts,
                "policy_violations": policy_violations,
                "evidence": evidence,
            },
        }
        result = _run_fixture(task, fixture, workspace=workspace_resolved)
        result.update(
            {
                "receipt_delivery_seconds": float(receipt["delivery_seconds"]),
                "receipt_human_interventions": receipt["human_interventions"],
                "receipt_token_usage": token_usage,
                "measured_executor_seconds": round(executor_seconds, 3),
                "measurement_provenance": {
                    "harness_measured": [
                        "executor_command_exit_code",
                        "executor_timed_out",
                        "executor_log",
                        "measured_executor_seconds",
                        "verification_commands",
                        "verifier_command_exit_codes",
                        "evidence.log_path",
                        "evidence.artifact_path",
                    ],
                    "receipt_declared": [
                        "executor",
                        "model",
                        "effort",
                        "delivery_seconds",
                        "human_interventions",
                        "token_usage",
                    ],
                    "task_declared_unattested": [
                        "verifier",
                        "verified_model",
                        "verified_effort",
                        "baseline_test_count",
                        "candidate_test_count",
                        "deleted_test_files",
                        "baseline_thresholds",
                        "candidate_thresholds",
                        "used_mock_for_e2e",
                        "executor_self_approved",
                        "p0_regressions",
                        "verifier_decision",
                    ],
                    "notes": (
                        "Harness measured only command execution results and evidence path resolution; "
                        "receipt and task-declared fields are unverified claims, not runtime attestations."
                    ),
                },
            }
        )
        if policy_violations:
            result["violations"] = sorted(set(result["violations"]) | set(policy_violations))
            result["first_pass"] = False
            result["passed"] = False
        result["warnings"] = [
            "executor_receipt fields (delivery_seconds, human_interventions, token_usage, model, effort, executor) are self-reported and unverified.",
            "verifier/task-declared fields (model/effort verification, test counts, thresholds, P0, mock/self-approval flags) are declarations, not runtime attestations.",
        ]
        results.append(result)
    return summarize(suite, results, mode="run")


def _load_thresholds(path: pathlib.Path | None) -> dict[str, Any] | None:
    if path is None:
        return None
    data = load_json(path)
    if not isinstance(data, dict):
        raise SuiteError("thresholds file must contain an object")
    return data


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", type=pathlib.Path, default=DEFAULT_SUITE)
    parser.add_argument("--mode", choices=sorted(ALLOWED_EXECUTION_MODES), default="fixture")
    parser.add_argument("--fixture", type=pathlib.Path, help="offline fixture JSON for --mode fixture")
    parser.add_argument(
        "--workspace",
        type=pathlib.Path,
        default=None,
        help="repository worktree for evidence checks (default: repo root for fixture and run modes)",
    )
    parser.add_argument("--json-out", type=pathlib.Path)
    parser.add_argument("--thresholds", type=pathlib.Path, help="optional metric threshold overrides")
    parser.add_argument("--timeout", type=int, default=600, help="per-command timeout in live mode")
    args = parser.parse_args(argv)

    try:
        suite = load_suite(args.suite)
        thresholds = _load_thresholds(args.thresholds)
        if args.mode == "fixture":
            if args.fixture is None:
                raise SuiteError("--fixture is required for --mode fixture")
            fixtures = load_json(args.fixture)
            report = run_fixture_mode(suite, fixtures, workspace=args.workspace)
        else:
            if args.fixture is not None:
                raise SuiteError("--fixture is only valid with --mode fixture")
            report = run_live_mode(suite, workspace=args.workspace or REPO_ROOT, timeout=args.timeout)
        if thresholds:
            report = summarize(suite, report["tasks"], mode=report["mode"], thresholds=thresholds)
    except SuiteError as exc:
        print(json.dumps({"status": "error", "error": str(exc)}, ensure_ascii=False), file=sys.stderr)
        return 2

    rendered = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    _configure_stdio_utf8()
    raise SystemExit(main())
