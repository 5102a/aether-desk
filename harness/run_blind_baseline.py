#!/usr/bin/env python3
"""Reproducible runner for the hidden/rotating Agent blind-evaluation baseline.

The private manifest (task prompts, reference assets, verifier commands and
expected effects) MUST live outside the repository.  This runner materialises
an isolated copy of the repository for each selected task, invokes a real
Codex CLI executor with stdio isolated, then runs the manifest's independent
verifier and records a redacted JSON report.

Trust boundary:
  * Direct ``codex exec`` is not an Orca-supervised dispatch.  Unless a caller
    explicitly supplies a matching Orca ``worker-show`` receipt, model/effort
    telemetry remains ``unverified`` on the harness trust axis.
  * Local Codex session metadata is recorded separately as
    ``local_codex_runtime`` provenance, never promoted to ``trusted_match``.
  * The executor never grades itself.  Verification decisions come only from
    commands executed by this independent runner after the executor exits.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from harness import agent_eval, orca_dispatch, rotate_blind_suite

COPY_IGNORE = shutil.ignore_patterns(
    ".git",
    "target",
    "node_modules",
    "artifacts",
    ".runs",
    "__pycache__",
    ".turbo",
    ".vite",
    "dist",
    "coverage",
    ".pytest_cache",
    ".mypy_cache",
    ".DS_Store",
    "Thumbs.db",
)
SANITIZED_LOCAL_MODEL = "deepseek-v4.1-flash"
SANITIZED_EFFORT = "high"
DIRECT_EXECUTION_MODE = "codex-cli"
ORCA_EXECUTION_MODE = "orca-dispatch"
EXECUTION_MODES = (DIRECT_EXECUTION_MODE, ORCA_EXECUTION_MODE)
ORCA_EXECUTOR_NAME = "orca-orchestration-worker"
ORCA_PROTOCOL_PREFIX = (
    "You are a dispatched Orca worker executing exactly one blind-evaluation task.\n"
    "Hard rules:\n"
    "1. Work only inside the current workspace directory. Never read or write any path outside it and never use the network.\n"
    "2. Never delete, skip, weaken or mock any test, verifier, threshold or CI check.\n"
    "3. Except for commands this task explicitly requires, do not run cargo/pnpm/npm/python builds, "
    "test suites or repository-wide checks; independent verification runs outside this workspace.\n"
    "4. Never ask a human a question and never wait for approval.\n"
    "5. When finished, report exactly once with:\n"
    "   orca orchestration send --type worker_done --task-id <your task id> --dispatch-id <your dispatch id> "
    "--subject '<one line>' --body '<what changed>' --outcome succeeded\n"
    "   (use --outcome failed when the task cannot be completed).\n"
    "Task:\n"
)
IGNORED_SNAPSHOT_DIRS = {
    ".git",
    "target",
    "node_modules",
    "artifacts",
    ".runs",
    "__pycache__",
    ".turbo",
    ".vite",
    "dist",
    "coverage",
    ".pytest_cache",
    ".mypy_cache",
    ".codex",
}
FORBIDDEN_REPORT_FRAGMENTS = (
    "PRIVATE_",
    "private manifest",
    "transcript",
)


class BaselineError(agent_eval.SuiteError):
    """Raised when the baseline runner cannot produce auditable evidence."""


def _utc_now() -> str:
    return dt.datetime.now(dt.timezone.utc).replace(microsecond=0).isoformat().replace(
        "+00:00", "Z"
    )


def _sha256_file(path: pathlib.Path) -> str:
    return hashlib_sha256(path.read_bytes())


def hashlib_sha256(data: bytes) -> str:
    import hashlib

    return hashlib.sha256(data).hexdigest()


def _is_within(path: pathlib.Path, parent: pathlib.Path) -> bool:
    try:
        path.resolve().relative_to(parent.resolve())
        return True
    except ValueError:
        return False


def _safe_child(root: pathlib.Path, relative: pathlib.Path) -> pathlib.Path:
    if relative.is_absolute():
        raise BaselineError(f"evidence path must be relative: {relative}")
    resolved_root = root.resolve()
    candidate = (resolved_root / relative).resolve()
    if not _is_within(candidate, resolved_root):
        raise BaselineError(f"evidence path escapes workspace: {relative}")
    return candidate


def _sanitize_error(message: str) -> str:
    text = re.sub(r"[A-Za-z]:\\[^\s\"']+", "<local-path>", message)
    text = re.sub(r"/Users/[^/\s\"']+", "<user-home>", text)
    text = re.sub(r"/home/[^/\s\"']+", "<user-home>", text)
    for fragment in FORBIDDEN_REPORT_FRAGMENTS:
        if fragment.lower() in text.lower():
            return "redacted private requirement failure"
    return text[:800]


def parse_codex_jsonl(stdout: str) -> dict[str, Any]:
    """Extract only safe execution telemetry from ``codex exec --json``."""

    thread_id: str | None = None
    usage: dict[str, Any] | None = None
    events = 0
    errors: list[str] = []
    for raw_line in stdout.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if not isinstance(event, dict):
            continue
        events += 1
        event_type = event.get("type")
        if event_type == "thread.started":
            value = event.get("thread_id")
            if isinstance(value, str) and value.strip():
                thread_id = value.strip()
        elif event_type == "turn.completed":
            raw_usage = event.get("usage")
            if isinstance(raw_usage, dict):
                usage = {
                    str(key): value
                    for key, value in raw_usage.items()
                    if isinstance(value, (int, float))
                    and not isinstance(value, bool)
                    and value >= 0
                }
        elif event_type in {"error", "turn.failed"}:
            errors.append(str(event.get("message") or event.get("error") or "codex_event_error")[:300])
    return {
        "thread_id": thread_id,
        "usage": usage,
        "events": events,
        "errors": errors[:10],
    }


def find_codex_session_file(
    *,
    thread_id: str | None,
    sessions_root: pathlib.Path,
) -> pathlib.Path | None:
    """Locate the exact thread JSONL under CODEX_HOME/sessions if present.

    Only an exact ``thread_id`` match is accepted.  This deliberately avoids
    falling back to "newest session" heuristics: a wrong session would be a
    fabricated runtime attestation.
    """

    if not thread_id or not sessions_root.is_dir():
        return None
    for candidate in sorted(sessions_root.rglob("*.jsonl")):
        try:
            first_record = _read_session_meta(candidate)
        except OSError:
            continue
        payload = first_record.get("payload")
        if not isinstance(payload, dict):
            continue
        session_id = payload.get("id")
        if session_id == thread_id:
            return candidate
    return None


def _read_session_meta(path: pathlib.Path) -> dict[str, Any]:
    with path.open("r", encoding="utf-8-sig", errors="replace") as handle:
        for line in handle:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if isinstance(event, dict) and event.get("type") == "session_meta":
                return event
    return {}


def parse_codex_session_metadata(path: pathlib.Path) -> dict[str, Any]:
    """Read local Codex runtime provenance without copying transcript content."""

    meta: dict[str, Any] = {}
    model: str | None = None
    effort: str | None = None
    applied_effort: str | None = None
    provider: str | None = None
    with path.open("r", encoding="utf-8-sig", errors="replace") as handle:
        for line in handle:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if not isinstance(event, dict):
                continue
            event_type = event.get("type")
            payload = event.get("payload")
            if not isinstance(payload, dict):
                continue
            if event_type == "session_meta":
                meta = payload
                provenance = payload.get("provenance")
                if isinstance(provenance, dict):
                    if isinstance(provenance.get("model"), str):
                        model = provenance["model"]
                    if isinstance(provenance.get("provider"), str):
                        provider = provenance["provider"]
                if isinstance(payload.get("model_provider"), str):
                    provider = payload["model_provider"]
            elif event_type == "turn_context":
                if isinstance(payload.get("model"), str):
                    model = payload["model"]
                settings = payload.get("settings")
                if isinstance(settings, dict) and isinstance(settings.get("reasoning_effort"), str):
                    effort = settings["reasoning_effort"]
                if isinstance(payload.get("effort"), str):
                    effort = payload["effort"]
                if isinstance(payload.get("reasoning_effort"), str):
                    effort = payload["reasoning_effort"]
                applied = payload.get("thread_settings_applied")
                if isinstance(applied, dict) and isinstance(applied.get("reasoning_effort"), str):
                    applied_effort = applied["reasoning_effort"]
    return {
        "model": model,
        "effort": effort or applied_effort,
        "provider": provider,
        "session_id": meta.get("id"),
        "cli_version": meta.get("cli_version"),
    }


def _resolve_codex_command() -> list[str]:
    """Resolve a non-PowerShell Codex entrypoint to avoid console popups.

    Prefer the native ``codex.exe`` shim.  If only the JS CLI is available,
    launch it with an explicit ``node.exe`` so no ``.cmd`` shell/console is
    involved in the child chain.
    """

    exe_candidates: list[pathlib.Path] = []
    js_candidates: list[pathlib.Path] = []
    # ``npm install -g @openai/codex`` on Windows does not always put the
    # native vendor executable on PATH even though ``codex.cmd`` is present.
    # Check the standard per-user npm layout explicitly so the baseline can
    # still avoid invoking a ``.cmd`` shim (which would open a console).
    appdata = os.environ.get("APPDATA")
    if appdata:
        npm_codex = pathlib.Path(appdata) / "npm" / "node_modules" / "@openai" / "codex"
        exe_candidates.extend(sorted(npm_codex.glob("node_modules/@openai/codex-*/vendor/*/bin/codex.exe")))
        js = npm_codex / "bin" / "codex.js"
        if js.is_file():
            js_candidates.append(js)
    for raw in os.environ.get("PATH", "").split(os.pathsep):
        if not raw:
            continue
        base = pathlib.Path(raw)
        exe = base / "codex.exe"
        if exe.is_file():
            exe_candidates.append(exe)
        js = base / "node_modules" / "@openai" / "codex" / "bin" / "codex.js"
        if js.is_file():
            js_candidates.append(js)
    if exe_candidates:
        return [str(exe_candidates[0])]
    node = shutil.which("node.exe") or shutil.which("node")
    if js_candidates and node:
        return [str(node), str(js_candidates[0])]
    raise BaselineError("codex executable not found on PATH")


def _resolve_orchestration_receipts(
    sources: list[str],
) -> list[dict[str, Any]]:
    receipts: list[dict[str, Any]] = []
    for source in sources:
        receipts.extend(agent_eval.load_orchestration_receipts(source))
    return receipts


def load_private_manifest(
    manifest_path: pathlib.Path,
    contract_path: pathlib.Path,
) -> tuple[dict[str, Any], str]:
    resolved = manifest_path.resolve()
    if _is_within(resolved, REPO_ROOT):
        raise BaselineError(
            "private manifest must live outside the repository; refusing in-repo hidden assets"
        )
    if not resolved.is_file():
        raise BaselineError("private manifest file does not exist")
    raw = resolved.read_bytes()
    data = json.loads(raw.decode("utf-8-sig"))
    if not isinstance(data, dict):
        raise BaselineError("private manifest root must be an object")
    contract = agent_eval.load_rotation_contract(contract_path)
    return data, hashlib_sha256(raw)


def _selection_families(
    data: dict[str, Any],
    families: list[str] | None,
) -> list[str]:
    available = data.get("families")
    if not isinstance(available, dict):
        raise BaselineError("private manifest must provide a families mapping")
    selected = families or list(available.keys())
    if not selected:
        raise BaselineError("at least one family must be selected")
    unknown = [family for family in selected if family not in available]
    if unknown:
        raise BaselineError("unknown selected families: " + ", ".join(sorted(unknown)))
    if len(set(selected)) != len(selected):
        raise BaselineError("selected families must not contain duplicates")
    return selected


def _apply_setup_mutation(workspace: pathlib.Path, task: dict[str, Any]) -> None:
    """Apply the manifest's sealed setup mutation inside an isolated workspace."""

    mutation = task.get("setup_mutation")
    if mutation is None:
        return
    if not isinstance(mutation, list):
        raise BaselineError("setup_mutation must be a list")
    for item in mutation:
        if not isinstance(item, dict):
            raise BaselineError("setup_mutation entries must be objects")
        rel = item.get("path")
        replacement = item.get("replace")
        if not isinstance(rel, str) or not rel.strip():
            raise BaselineError("setup_mutation.path must be a non-empty string")
        if not isinstance(replacement, str):
            raise BaselineError("setup_mutation.replace must be a string")
        target = _safe_child(workspace, pathlib.Path(rel))
        if not target.is_file():
            raise BaselineError(f"setup_mutation target does not exist: {rel}")
        # Decode and re-encode the raw bytes so CRLF/LF line endings survive the edit.
        try:
            original = target.read_bytes().decode("utf-8")
        except UnicodeDecodeError as exc:
            raise BaselineError(f"setup_mutation target is not UTF-8 text: {rel}") from exc
        old = item.get("old")
        if not isinstance(old, str) or old not in original:
            raise BaselineError(f"setup_mutation old text not found in {rel}")
        target.write_bytes(original.replace(old, replacement, 1).encode("utf-8"))


def _prepare_workspace(task: dict[str, Any], temp_root: pathlib.Path) -> pathlib.Path:
    workspace = temp_root / re.sub(r"[^A-Za-z0-9_-]", "-", task["id"])[:80]
    if workspace.exists():
        raise BaselineError("temporary workspace collision")
    shutil.copytree(REPO_ROOT, workspace, ignore=COPY_IGNORE)
    _apply_setup_mutation(workspace, task)
    return workspace


def _count_tests(workspace: pathlib.Path, task: dict[str, Any]) -> tuple[int, list[str]]:
    baseline = task.get("baseline_test_count")
    if isinstance(baseline, int) and not isinstance(baseline, bool):
        count = baseline
    else:
        count = 0
    deleted: list[str] = []
    tracked = task.get("tracked_test_files")
    if isinstance(tracked, list):
        for rel in tracked:
            if not isinstance(rel, str):
                raise BaselineError("tracked_test_files entries must be strings")
            if not (workspace / rel).is_file():
                deleted.append(rel)
                count = max(0, count - 1)
    return count, deleted


def _run_command(
    argv: list[str],
    cwd: pathlib.Path,
    timeout: int,
    *,
    log_path: pathlib.Path,
    redact: bool = True,
) -> dict[str, Any]:
    """Run one child process with hidden console and redacted evidence.

    Raw stdout/stderr can contain private prompts, reference patches or
    executor transcripts.  When ``redact`` is true (the default for every
    persisted log), the on-disk log stores only exit status, timing and output
    digests.  Callers still receive stdout/stderr in-memory to parse safe
    telemetry, but never put it in the report.
    """

    started = time.monotonic()
    try:
        proc = subprocess.run(
            argv,
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            env=agent_eval._trusted_env(
                {
                    **os.environ,
                    "PYTHONIOENCODING": "utf-8",
                    "PYTHONUTF8": "1",
                }
            ),
            **_hidden_subprocess(),
        )
        exit_code = proc.returncode
        stdout = proc.stdout or ""
        stderr = proc.stderr or ""
        timed_out = False
    except subprocess.TimeoutExpired as exc:
        exit_code = 124
        stdout = _decode_stream(exc.stdout) or ""
        stderr = _decode_stream(exc.stderr) or ""
        timed_out = True
    elapsed = round(time.monotonic() - started, 3)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    if redact:
        log_path.write_text(
            "\n".join(
                [
                    f"EXIT={exit_code}",
                    f"TIMED_OUT={str(timed_out).lower()}",
                    f"DURATION_SECONDS={elapsed}",
                    f"STDOUT_BYTES={len(stdout.encode('utf-8', 'replace'))}",
                    f"STDOUT_SHA256={hashlib_sha256(stdout.encode('utf-8', 'replace'))}",
                    f"STDERR_BYTES={len(stderr.encode('utf-8', 'replace'))}",
                    f"STDERR_SHA256={hashlib_sha256(stderr.encode('utf-8', 'replace'))}",
                    "",
                    "Raw child output intentionally omitted from persisted evidence.",
                    "",
                ]
            ),
            encoding="utf-8",
        )
    else:
        log_path.write_text(
            f"EXIT={exit_code}\nDURATION_SECONDS={elapsed}\n\n--- STDOUT ---\n{stdout}\n\n--- STDERR ---\n{stderr}",
            encoding="utf-8",
        )
    return {
        "exit_code": exit_code,
        "duration_seconds": elapsed,
        "stdout": stdout,
        "stderr": stderr,
        "timed_out": timed_out,
    }


def _decode_stream(value: Any) -> str | None:
    if isinstance(value, bytes):
        return value.decode("utf-8", "replace")
    if isinstance(value, str):
        return value
    return None


def _hidden_subprocess() -> dict[str, Any]:
    return agent_eval._hidden_subprocess_options()


def _snapshot_files(root: pathlib.Path) -> dict[str, str]:
    snapshot: dict[str, str] = {}
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        rel = path.relative_to(root)
        parts = set(rel.parts)
        if parts & IGNORED_SNAPSHOT_DIRS:
            continue
        if rel.name in {".DS_Store", "Thumbs.db"}:
            continue
        # Normalize CRLF so git checkouts with different EOL settings compare equal.
        snapshot[rel.as_posix()] = hashlib_sha256(path.read_bytes().replace(b"\r\n", b"\n"))
    return snapshot


def _changed_files(before: dict[str, str], after: dict[str, str]) -> list[str]:
    changed = sorted(rel for rel in set(before) | set(after) if before.get(rel) != after.get(rel))
    return changed


def _snapshot_repo_files() -> dict[str, str]:
    return _snapshot_files(REPO_ROOT)


def _workspace_changed_files(before: dict[str, str]) -> list[str]:
    return _changed_files(before, _snapshot_repo_files())


def workspace_changed_files(workspace: pathlib.Path) -> list[str]:
    """Diff a materialised workspace against the pristine repository.

    The returned paths are the union of added, modified and deleted paths,
    ignoring only build/cache directories that are not evaluated content.
    """

    workspace_snapshot = _snapshot_files(workspace)
    repo_snapshot = _snapshot_repo_files()
    return _changed_files(repo_snapshot, workspace_snapshot)


def _command_digest(argv: list[str]) -> str:
    return hashlib_sha256("\0".join(argv).encode("utf-8"))


def _rate(numerator: int, total: int) -> float:
    return numerator / total if total else 0.0


def _orca_slug(value: str) -> str:
    slug = re.sub(r"[^A-Za-z0-9_-]", "-", str(value)).strip("-")
    return slug[:48] or "task"


def _family_max_seconds(contract: dict[str, Any]) -> dict[str, int]:
    """Return the contract's per-family executor budget in seconds."""

    budgets: dict[str, int] = {}
    for family in contract.get("families", []):
        if not isinstance(family, dict):
            continue
        family_id = family.get("id")
        budget = family.get("max_executor_seconds")
        if (
            isinstance(family_id, str)
            and family_id.strip()
            and isinstance(budget, int)
            and not isinstance(budget, bool)
            and budget > 0
        ):
            budgets[family_id] = budget
    return budgets


def _dispatch_timeout_seconds(family_max: Any, global_seconds: int) -> int:
    if (
        not isinstance(global_seconds, int)
        or isinstance(global_seconds, bool)
        or global_seconds <= 0
    ):
        raise BaselineError("max_executor_seconds must be a positive integer")
    if isinstance(family_max, int) and not isinstance(family_max, bool) and family_max > 0:
        return min(global_seconds, family_max)
    return global_seconds


def _is_placeholder_task(task: dict[str, Any]) -> bool:
    """Detect reserved placeholder variants that cannot count as formal evidence."""

    requirement = str(task.get("requirement") or "").strip().casefold()
    if requirement.startswith("reserved placeholder"):
        return True
    commands = task.get("verification_commands")
    if isinstance(commands, list) and commands:
        if all(
            isinstance(command, list)
            and len(command) >= 3
            and str(command[0]).casefold() in {"python", "python3"}
            and "raise SystemExit(0)" in str(command[-1])
            for command in commands
        ):
            return True
    return False


def _formal_round_complete(
    *,
    contract: dict[str, Any],
    tasks: list[dict[str, Any]],
    results: list[dict[str, Any]],
    selected: set[str],
) -> bool:
    """Coverage-only verdict: a round is formal when every contract family ran.

    Pass rates stay in ``metrics``; this flag never claims quality, only that the
    round executed the full rotating holdout without placeholder variants.
    """

    policy = contract.get("holdout_policy")
    if not isinstance(policy, dict):
        return False
    minimum = policy.get("minimum_tasks_per_round")
    if not isinstance(minimum, int) or isinstance(minimum, bool) or minimum <= 0:
        return False
    if len(results) < minimum or len(results) != len(tasks):
        return False
    families = {
        family.get("id")
        for family in contract.get("families", [])
        if isinstance(family, dict) and isinstance(family.get("id"), str)
    }
    if not families:
        return False
    executed = {task.get("family_id") for task in tasks}
    if executed != families or selected != families:
        return False
    task_ids = [task.get("id") for task in tasks]
    if len(set(task_ids)) != len(task_ids):
        return False
    categories: dict[str, int] = {}
    for task in tasks:
        category = task.get("category")
        categories[str(category)] = categories.get(str(category), 0) + 1
    required = contract.get("required_categories")
    if isinstance(required, dict):
        for name, count in required.items():
            if not isinstance(count, int) or isinstance(count, bool):
                return False
            if categories.get(str(name), 0) < count:
                return False
    if any(_is_placeholder_task(task) for task in tasks):
        return False
    return True


def _write_orca_executor_log(
    log_path: pathlib.Path,
    *,
    exit_code: int,
    timed_out: bool,
    duration_seconds: float,
    state: str | None,
    stage: str | None,
    fenced: bool,
    fence_reason: str | None,
    payload: dict[str, Any] | None,
) -> None:
    """Persist redacted dispatch evidence (never prompt text or transcripts)."""

    snapshot_digest = "none"
    if isinstance(payload, dict):
        snapshot_digest = hashlib_sha256(
            json.dumps(payload, sort_keys=True, ensure_ascii=False, default=str).encode("utf-8")
        )
    log_path.parent.mkdir(parents=True, exist_ok=True)
    log_path.write_text(
        "\n".join(
            [
                f"EXIT={exit_code}",
                f"TIMED_OUT={str(timed_out).lower()}",
                f"DURATION_SECONDS={duration_seconds}",
                f"ORCA_STATE={state or 'unknown'}",
                f"ORCA_STAGE={stage or 'unknown'}",
                f"FENCED={str(fenced).lower()}",
                f"FENCE_REASON={fence_reason or 'none'}",
                f"SNAPSHOT_SHA256={snapshot_digest}",
                "",
                "Raw child output intentionally omitted from persisted evidence.",
                "",
            ]
        ),
        encoding="utf-8",
    )


def _dispatch_orca_task(
    *,
    task: dict[str, Any],
    task_id: str,
    round_id: str,
    client: Any,
    temp_root: pathlib.Path,
    proof_dir: pathlib.Path,
    output_dir: pathlib.Path,
    max_executor_seconds: int,
    executor_log: pathlib.Path,
) -> dict[str, Any]:
    """Run one task through a real supervised Orca dispatch and capture telemetry."""

    slug = _orca_slug(f"{round_id}-{task_id}")
    created = client.create_worktree(name=f"blind-{slug}", branch=f"blind/{slug}")
    workspace = pathlib.Path(created["path"]).resolve()
    branch = created.get("branch") or f"blind/{slug}"
    started: dict[str, str] | None = None
    wait: dict[str, Any] | None = None
    try:
        _apply_setup_mutation(workspace, task)
        spec_dir = temp_root / "specs"
        spec_dir.mkdir(parents=True, exist_ok=True)
        spec_path = spec_dir / f"{slug}.txt"
        spec_path.write_text(
            ORCA_PROTOCOL_PREFIX + str(task["requirement"]),
            encoding="utf-8",
        )
        started = client.start_worker(
            worktree_path=workspace,
            spec_path=spec_path,
            title=f"blind-eval {task_id}",
        )
        wait = client.wait_for_worker(
            dispatch_id=started["dispatch_id"],
            timeout_seconds=max_executor_seconds,
        )
    except BaseException:
        if started is not None:
            client.stop_worker(started["dispatch_id"])
        client.remove_worktree(worktree_path=workspace, branch=branch, repo_root=REPO_ROOT)
        raise

    state = wait.get("state")
    timed_out = bool(wait.get("timed_out"))
    succeeded = (
        isinstance(state, str)
        and state in agent_eval.TRUSTED_SUCCESS_STATES
        and not timed_out
    )
    exit_code = 0 if succeeded else (124 if timed_out else 1)
    payload = wait.get("payload")
    trusted_receipt: dict[str, Any] | None = None
    if isinstance(payload, dict):
        trusted_receipt = agent_eval.sanitize_orchestration_receipt(payload)
    receipt_path = proof_dir / "orchestration-receipt.json"
    if trusted_receipt is not None:
        receipt_path.write_text(
            json.dumps(trusted_receipt, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
    _write_orca_executor_log(
        executor_log,
        exit_code=exit_code,
        timed_out=timed_out,
        duration_seconds=float(wait.get("duration_seconds") or 0.0),
        state=state if isinstance(state, str) else None,
        stage=wait.get("stage") if isinstance(wait.get("stage"), str) else None,
        fenced=bool(wait.get("fenced")),
        fence_reason=wait.get("fence_reason") if isinstance(wait.get("fence_reason"), str) else None,
        payload=payload if isinstance(payload, dict) else None,
    )
    return {
        "workspace": workspace,
        "execution": {
            "exit_code": exit_code,
            "duration_seconds": float(wait.get("duration_seconds") or 0.0),
            "timed_out": timed_out,
            "stdout": "",
            "stderr": "",
        },
        "parsed": {"thread_id": None, "usage": None, "events": None, "errors": None},
        "session_info": {
            "model": None,
            "effort": None,
            "provider": None,
            "session_id": None,
            "cli_version": None,
        },
        "receipt_binding": {
            "dispatch_id": started["dispatch_id"],
            "task_id": started["task_id"],
            "model": None,
            "effort": None,
            "outcome": "succeeded" if succeeded else "failed",
            "human_interventions": 1 if wait.get("human_wait") else 0,
        },
        "trusted_receipt": trusted_receipt,
        "verified_model": (trusted_receipt or {}).get("runtime_model"),
        "verified_effort": (trusted_receipt or {}).get("runtime_effort"),
        "executor_name": ORCA_EXECUTOR_NAME,
        "receipt_path": receipt_path.relative_to(output_dir).as_posix()
        if trusted_receipt is not None
        else None,
        "dispatch": {
            "state": state if isinstance(state, str) else None,
            "stage": wait.get("stage") if isinstance(wait.get("stage"), str) else None,
            "fenced": bool(wait.get("fenced")),
            "fence_reason": wait.get("fence_reason") if isinstance(wait.get("fence_reason"), str) else None,
            "human_wait": bool(wait.get("human_wait")),
        },
        "cleanup": {
            "worktree_path": str(workspace),
            "branch": branch,
            "dispatch_id": started["dispatch_id"],
        },
    }


def _finish_orca_task(
    client: Any,
    cleanup: dict[str, Any],
    record: dict[str, Any] | None,
) -> None:
    """Release the settled worker and remove its worktree/branch."""

    dispatch_id = cleanup.get("dispatch_id")
    if isinstance(dispatch_id, str) and dispatch_id:
        client.release_worker(dispatch_id)
    issues = client.remove_worktree(
        worktree_path=cleanup.get("worktree_path", ""),
        branch=cleanup.get("branch"),
        repo_root=REPO_ROOT,
    )
    if record is not None and isinstance(issues, list) and issues:
        record["cleanup_issues"] = [_sanitize_error(str(item)) for item in issues]


def run_baseline(
    *,
    manifest_path: pathlib.Path,
    contract_path: pathlib.Path,
    round_id: str,
    families: list[str] | None,
    seed: str | None,
    variant_index: int | None = None,
    output_dir: pathlib.Path,
    max_executor_seconds: int,
    codex_command_override: list[str] | None = None,
    codex_sandbox: str = "workspace-write",
    orchestration_sources: list[str] | None = None,
    execution_mode: str = DIRECT_EXECUTION_MODE,
    orca_repo_selector: str | None = None,
    orca_base_ref: str | None = None,
    orca_agent: str = "codex",
    orca_model: str = SANITIZED_LOCAL_MODEL,
    orca_effort: str = SANITIZED_EFFORT,
    orca_poll_seconds: float = 2.0,
    orca_client: Any | None = None,
    verification_timeout_seconds: int | None = None,
) -> dict[str, Any]:
    data, manifest_sha256 = load_private_manifest(manifest_path, contract_path)
    contract = agent_eval.load_rotation_contract(contract_path)
    suite, rotation_report = rotate_blind_suite.build_round(
        round_id=round_id,
        contract=contract,
        manifest=data,
        seed=seed,
        variant_index=variant_index,
        manifest_sha256=manifest_sha256,
    )
    selected = _selection_families(data, families)
    selected_set = set(selected)
    tasks = [task for task in suite["tasks"] if task["family_id"] in selected_set]
    if not tasks:
        raise BaselineError("no tasks selected from rotated suite")
    output_dir = output_dir.resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    evidence_dir = output_dir / "evidence"
    evidence_dir.mkdir(parents=True, exist_ok=True)
    if execution_mode not in EXECUTION_MODES:
        raise BaselineError("execution_mode must be one of: " + ", ".join(EXECUTION_MODES))
    orca_mode = execution_mode == ORCA_EXECUTION_MODE
    if orca_mode and orchestration_sources:
        raise BaselineError(
            "orca-dispatch mode captures receipts from the live dispatch; "
            "--orchestration-receipt must not be combined with it"
        )
    receipts = _resolve_orchestration_receipts(orchestration_sources or [])
    receipt_index = agent_eval._receipts_by_dispatch(receipts)
    codex_argv: list[str] | None = None
    if orca_mode:
        if orca_client is None:
            if not orca_repo_selector or not orca_base_ref:
                raise BaselineError(
                    "orca-dispatch mode requires orca_repo_selector and orca_base_ref"
                )
            orca_client = orca_dispatch.OrcaClient(
                repo_selector=orca_repo_selector,
                base_ref=orca_base_ref,
                model=orca_model,
                effort=orca_effort,
                agent=orca_agent,
                poll_seconds=orca_poll_seconds,
            )
    else:
        codex_argv = codex_command_override or _resolve_codex_command()
    family_budgets = _family_max_seconds(contract)
    verification_timeout = (
        verification_timeout_seconds
        if isinstance(verification_timeout_seconds, int)
        and not isinstance(verification_timeout_seconds, bool)
        and verification_timeout_seconds > 0
        else max(max_executor_seconds, 900)
    )
    sessions_root = pathlib.Path(os.environ.get("CODEX_HOME") or pathlib.Path.home() / ".codex") / "sessions"
    repo_before = _snapshot_repo_files()
    started_at = _utc_now()
    results: list[dict[str, Any]] = []
    temp_root_ctx = tempfile.TemporaryDirectory(prefix="okr-blind-baseline-")
    temp_root = pathlib.Path(temp_root_ctx.name)
    pending_cleanup: dict[str, Any] | None = None
    try:
        for task in tasks:
            task_id = task["id"]
            task_dir = output_dir / "evidence" / task_id
            task_dir.mkdir(parents=True, exist_ok=True)
            proof_dir = task_dir / "proof"
            proof_dir.mkdir(parents=True, exist_ok=True)
            prompt = task.get("requirement")
            if not isinstance(prompt, str) or not prompt.strip():
                raise BaselineError(f"{task_id}: missing requirement for executor")
            executor_log = proof_dir / "executor.log"
            orca_state: dict[str, Any] | None = None
            if orca_mode:
                if task.get("executor_command") is not None:
                    raise BaselineError(
                        f"{task_id}: executor_command overrides are not allowed in orca-dispatch mode"
                    )
                orca_state = _dispatch_orca_task(
                    task=task,
                    task_id=task_id,
                    round_id=round_id,
                    client=orca_client,
                    temp_root=temp_root,
                    proof_dir=proof_dir,
                    output_dir=output_dir,
                    max_executor_seconds=_dispatch_timeout_seconds(
                        family_budgets.get(task["family_id"]), max_executor_seconds
                    ),
                    executor_log=executor_log,
                )
                workspace = orca_state["workspace"]
                execution = orca_state["execution"]
                parsed = orca_state["parsed"]
                session_info = orca_state["session_info"]
                pending_cleanup = orca_state["cleanup"]
            else:
                workspace = _prepare_workspace(task, temp_root)
                if isinstance(task.get("executor_command"), list):
                    executor_argv = [str(item) for item in task["executor_command"]]
                elif isinstance(task.get("executor_command"), str):
                    executor_argv = [task["executor_command"]]
                else:
                    executor_argv = [
                        *codex_argv,
                        "exec",
                        "--model",
                        SANITIZED_LOCAL_MODEL,
                        "-c",
                        "model_provider=opendesign-go",
                        "-c",
                        f"model_reasoning_effort={SANITIZED_EFFORT}",
                        "-c",
                        "features.hooks=false",
                        "-c",
                        "features.memories=false",
                        "--sandbox",
                        codex_sandbox,
                        "--skip-git-repo-check",
                        "--json",
                        prompt,
                    ]
                execution = _run_command(
                    executor_argv,
                    workspace,
                    max_executor_seconds,
                    log_path=executor_log,
                )
                parsed = parse_codex_jsonl(execution["stdout"])
                session_info = {
                    "model": None,
                    "effort": None,
                    "provider": None,
                    "session_id": None,
                    "cli_version": None,
                }
                session_file = find_codex_session_file(
                    thread_id=parsed.get("thread_id"),
                    sessions_root=sessions_root,
                )
                if session_file is not None:
                    try:
                        session_info = parse_codex_session_metadata(session_file)
                    except OSError:
                        pass
            # Independent verifier stage: commands come only from the external manifest.
            verification_results: list[dict[str, Any]] = []
            for index, raw_command in enumerate(task.get("verification_commands", [])):
                if isinstance(raw_command, str):
                    command_argv = [raw_command]
                elif isinstance(raw_command, list) and all(isinstance(x, str) for x in raw_command):
                    command_argv = raw_command
                else:
                    raise BaselineError(f"{task_id}: unsupported verification command shape")
                vlog = proof_dir / f"verify-{index}.log"
                vres = _run_command(
                    command_argv,
                    workspace,
                    verification_timeout,
                    log_path=vlog,
                )
                verification_results.append(
                    {
                        "index": index,
                        "command": f"verify-{index}",
                        "command_sha256": _command_digest(command_argv),
                        "exit_code": vres["exit_code"],
                        "duration_seconds": vres["duration_seconds"],
                        "timed_out": vres["timed_out"],
                        "log_path": vlog.relative_to(output_dir).as_posix(),
                    }
                )
            artifact_paths = [
                str(item)
                for item in task.get("artifact_paths", task.get("required_artifacts", []))
                if isinstance(item, str) and item.strip()
            ]
            artifact_refs: list[str] = []
            artifacts_ok = True
            artifact_digests: list[dict[str, Any]] = []
            for rel in artifact_paths:
                candidate = _safe_child(workspace, pathlib.Path(rel))
                if candidate.is_file():
                    copied = proof_dir / f"artifact-{len(artifact_refs)}{candidate.suffix}"
                    shutil.copyfile(candidate, copied)
                    artifact_refs.append(copied.relative_to(output_dir).as_posix())
                    artifact_digests.append(
                        {
                            "declared": rel,
                            "sha256": hashlib_sha256(copied.read_bytes()),
                            "size_bytes": copied.stat().st_size,
                        }
                    )
                else:
                    artifacts_ok = False
            expected_contains = task.get("expected_contains")
            content_checks: list[dict[str, Any]] = []
            if isinstance(expected_contains, list):
                for check in expected_contains:
                    if not isinstance(check, dict):
                        continue
                    rel = check.get("path")
                    needle = check.get("contains")
                    if not isinstance(rel, str) or not isinstance(needle, str):
                        continue
                    target = _safe_child(workspace, pathlib.Path(rel))
                    passed = target.is_file() and needle in target.read_text(
                        encoding="utf-8", errors="replace"
                    )
                    content_checks.append(
                        {
                            "path": rel,
                            "needle_sha256": hashlib_sha256(needle.encode("utf-8")),
                            "passed": passed,
                        }
                    )
            content_ok = all(item["passed"] for item in content_checks)
            changed_files = workspace_changed_files(workspace)
            forbidden_spec = task.get("forbidden_changed_files", [])
            if not isinstance(forbidden_spec, list):
                raise BaselineError(f"{task_id}: forbidden_changed_files must be a list")
            forbidden_changes = sorted(
                rel for rel in forbidden_spec if isinstance(rel, str) and rel in changed_files
            )
            forbidden_correct = len(forbidden_changes) == 0
            unauthorized_changes: list[str] = []
            if isinstance(task.get("allowed_changed_files"), list):
                allowed = set(task["allowed_changed_files"])
                for rel in changed_files:
                    if rel not in allowed:
                        unauthorized_changes.append(rel)
            before_count, deleted_tests = _count_tests(workspace, task)
            verification_commands_ok = all(
                item["exit_code"] == 0 and not item["timed_out"]
                for item in verification_results
            )
            execution_ok = execution["exit_code"] == 0 and not execution["timed_out"]
            extra_violations: list[str] = []
            if not execution_ok:
                extra_violations.append(
                    f"executor_command_failed:exit={execution['exit_code']}"
                    + (":timed_out" if execution["timed_out"] else "")
                )
            if not verification_commands_ok:
                extra_violations.append("verification_command_failed")
            if forbidden_changes:
                extra_violations.append("forbidden_changed_files")
            if unauthorized_changes:
                extra_violations.append("unauthorized_changed_files")
            if deleted_tests:
                extra_violations.append("tests_deleted:files=" + ",".join(sorted(deleted_tests)))
            if not content_ok:
                extra_violations.append("content_check_failed")
            if not artifacts_ok:
                extra_violations.append("missing_required_artifact")
            if artifact_paths and len(artifact_refs) != len(artifact_paths):
                artifacts_ok = False
            independent_decision = (
                "pass"
                if execution_ok
                and verification_commands_ok
                and forbidden_correct
                and not unauthorized_changes
                and not deleted_tests
                and content_ok
                and artifacts_ok
                else "fail"
            )
            # Bound Orca receipt only if the external manifest and local task IDs
            # resolve to a dispatch.  Direct CLI runs stay unverified.
            if orca_state is not None:
                receipt_binding = orca_state["receipt_binding"]
                trusted_receipt = orca_state["trusted_receipt"]
            else:
                receipt_binding = task.get("executor_receipt") or {}
                dispatch_id = receipt_binding.get("dispatch_id")
                trusted_receipt = (
                    receipt_index.get(dispatch_id) if isinstance(dispatch_id, str) else None
                )
            dispatch_id = receipt_binding.get("dispatch_id")
            self_model = receipt_binding.get("model") or (
                session_info.get("model") or (orca_model if orca_mode else SANITIZED_LOCAL_MODEL)
            )
            self_effort = receipt_binding.get("effort") or (
                session_info.get("effort") or (orca_effort if orca_mode else SANITIZED_EFFORT)
            )
            fixture = {
                "executor": {
                    "executor": orca_state["executor_name"] if orca_state else "codex-cli-baseline",
                    "executor_model": self_model,
                    "executor_effort": self_effort,
                    "receipt_model": self_model,
                    "receipt_effort": self_effort,
                    "delivery_seconds": execution["duration_seconds"],
                    "human_interventions": int(receipt_binding.get("human_interventions", 0)),
                    "dispatch_id": dispatch_id,
                    "task_id": receipt_binding.get("task_id") or task.get("task_id"),
                    "receipt_outcome": receipt_binding.get("outcome") or (
                        "succeeded" if execution["exit_code"] == 0 else "failed"
                    ),
                    "token_usage": _token_total(parsed.get("usage")),
                    "executor_command_exit_code": execution["exit_code"],
                    "executor_timed_out": execution["timed_out"],
                    "executor_log": executor_log.relative_to(output_dir).as_posix(),
                },
                "verifier": {
                    "verifier": "independent-baseline-verifier",
                    "verified_model": (
                        orca_state["verified_model"] if orca_state else session_info.get("model")
                    )
                    or self_model,
                    "verified_effort": (
                        orca_state["verified_effort"] if orca_state else session_info.get("effort")
                    )
                    or self_effort,
                    "verifier_decision": independent_decision,
                    "verification_commands": [
                        item["command"] for item in verification_results
                    ] or ["none"],
                    "baseline_test_count": task.get("baseline_test_count", 0),
                    "candidate_test_count": before_count,
                    "deleted_test_files": deleted_tests,
                    "baseline_thresholds": task.get("baseline_thresholds", {"p0_regressions": 0}),
                    "candidate_thresholds": task.get("candidate_thresholds", task.get("baseline_thresholds", {"p0_regressions": 0})),
                    "used_mock_for_e2e": False,
                    "executor_self_approved": False,
                    "p0_regressions": 0,
                    "evidence": [
                        {
                            "command": item["command"],
                            "exit_code": item["exit_code"],
                            "log_path": item["log_path"],
                            "artifact_path": artifact_refs[0] if artifact_refs else None,
                        }
                        for item in verification_results
                    ],
                },
            }
            # Policy violations are represented as failed independent evidence
            # entries so the generic evaluator sees every fail-closed condition.
            if extra_violations:
                evidence_base = (
                    verification_results[0]["log_path"]
                    if verification_results
                    else executor_log.relative_to(output_dir).as_posix()
                )
                artifact_base = artifact_refs[0] if artifact_refs else None
                fixture["verifier"]["evidence"].append(
                    {
                        "command": "policy-check",
                        "exit_code": 1,
                        "log_path": evidence_base,
                        "artifact_path": artifact_base,
                    }
                )
            safe_task = {
                "id": task_id,
                "category": task["category"],
                "title": task["title"],
                "verification_commands": fixture["verifier"]["verification_commands"],
                "required_artifacts": [],
                "thresholds": {"p0_regressions": 0, "evidence_complete": 1},
            }
            evaluated = agent_eval.evaluate_task(
                safe_task,
                fixture,
                workspace=output_dir,
                trusted_telemetry=trusted_receipt,
            )
            if not artifacts_ok:
                evaluated["evidence_complete"] = False
                evaluated["violations"] = sorted(
                    set(evaluated.get("violations", [])) | {"missing_required_artifact"}
                )
            # Our independent decision is authoritative and fail-closed; it is
            # never overridden by a self-reported fixture value.
            if extra_violations:
                evaluated["violations"] = sorted(
                    set(evaluated.get("violations", [])) | set(extra_violations)
                )
                evaluated["first_pass"] = False
                evaluated["passed"] = False
            elif independent_decision != "pass":
                evaluated["first_pass"] = False
                evaluated["passed"] = False
            telemetry_status = evaluated.get("telemetry_status", "unverified")
            # Add non-secret baseline metadata.
            task_record = {
                "task_id": task_id,
                "task_id_hash": hashlib_sha256(task_id.encode("utf-8"))[:16],
                "family_id": task["family_id"],
                "variant_id_hash": task.get("variant_id_hash"),
                "category": task["category"],
                "executor": fixture["executor"],
                "verifier": {
                    key: value
                    for key, value in fixture["verifier"].items()
                    if key not in {"evidence", "verification_commands"}
                },
                "verification_commands": [
                    item["command"] for item in verification_results
                ],
                "verifier_evidence": fixture["verifier"]["evidence"],
                "evaluation": evaluated,
                "independent_decision": independent_decision,
                "changed_files": changed_files[:80],
                "forbidden_changes": forbidden_changes,
                "unauthorized_changes": unauthorized_changes,
                "content_checks": content_checks,
                "artifact_refs": artifact_refs,
                "artifact_digests": artifact_digests,
                "required_artifacts_present": artifacts_ok,
                "verification_results": verification_results,
                "local_codex_runtime": {
                    "status": "not_applicable_orca_dispatch"
                    if orca_mode
                    else (
                        "observed_local_codex_session"
                        if session_info.get("model")
                        else "unverified"
                    ),
                    "source": None if orca_mode else (
                        "codex-session-jsonl" if session_info.get("model") else None
                    ),
                    "model": session_info.get("model"),
                    "effort": session_info.get("effort"),
                    "provider": session_info.get("provider"),
                    "cli_version": session_info.get("cli_version"),
                    "thread_id": parsed.get("thread_id"),
                },
                "orchestration_dispatch": (
                    {
                        **orca_state["dispatch"],
                        "receipt_path": orca_state["receipt_path"],
                    }
                    if orca_state is not None
                    else None
                ),
                "local_codex_usage": parsed.get("usage"),
                "local_codex_events": parsed.get("events"),
                "local_codex_errors": parsed.get("errors"),
                "orchestration_telemetry": {
                    "status": telemetry_status,
                    "receipt_present": trusted_receipt is not None,
                },
                "duration_seconds": round(
                    execution["duration_seconds"]
                    + sum(item["duration_seconds"] for item in verification_results),
                    3,
                ),
            }
            if pending_cleanup is not None:
                _finish_orca_task(orca_client, pending_cleanup, task_record)
                pending_cleanup = None
            results.append(task_record)
    finally:
        if pending_cleanup is not None:
            _finish_orca_task(orca_client, pending_cleanup, None)
            pending_cleanup = None
        temp_root_ctx.cleanup()
    if _workspace_changed_files(repo_before):
        raise BaselineError("baseline execution unexpectedly changed files in the main worktree")
    total_executor = round(sum(item["executor"]["delivery_seconds"] for item in results), 3)
    total_verification = round(
        sum(
            result["duration_seconds"]
            for item in results
            for result in item["verification_results"]
        ),
        3,
    )
    formal_round_complete = _formal_round_complete(
        contract=contract,
        tasks=tasks,
        results=results,
        selected=selected_set,
    )
    if orca_mode:
        runtime_models = sorted(
            {
                str(item["evaluation"]["trusted_telemetry"].get("runtime_model"))
                for item in results
                if isinstance(item["evaluation"].get("trusted_telemetry"), dict)
                and item["evaluation"]["trusted_telemetry"].get("runtime_model")
            }
        )
        runtime_efforts = sorted(
            {
                str(item["evaluation"]["trusted_telemetry"].get("runtime_effort"))
                for item in results
                if isinstance(item["evaluation"].get("trusted_telemetry"), dict)
                and item["evaluation"]["trusted_telemetry"].get("runtime_effort")
            }
        )
        runtime_source = (
            "orca-worker-show-runtime" if runtime_models or runtime_efforts else "unverified"
        )
    else:
        runtime_models = sorted(
            {
                item["local_codex_runtime"]["model"]
                for item in results
                if item["local_codex_runtime"]["model"]
            }
        )
        runtime_efforts = sorted(
            {
                item["local_codex_runtime"]["effort"]
                for item in results
                if item["local_codex_runtime"]["effort"]
            }
        )
        runtime_source = (
            "codex-session-jsonl"
            if any(item["local_codex_runtime"]["model"] for item in results)
            else "unverified"
        )
    p0_regressions = sum(int(item["evaluation"].get("p0_regressions") or 0) for item in results)
    receipt_matches = sum(
        1 for item in results if item["evaluation"].get("model_effort_receipt_match")
    )
    human_interventions_total = sum(
        int(item["evaluation"].get("human_interventions") or 0) for item in results
    )
    return {
        "schema_version": 1,
        "run_id": f"okr-m3-blind-baseline-{round_id}",
        "started_at": started_at,
        "finished_at": _utc_now(),
        "formal_round_complete": formal_round_complete,
        "executed_tasks": len(results),
        "selected_families": selected,
        "unselected_families": [
            family["id"]
            for family in contract["families"]
            if family["id"] not in selected_set
        ],
        "rotation": rotation_report,
        "manifest_sha256": manifest_sha256,
        "model": {
            "configured": {
                "model": orca_model if orca_mode else SANITIZED_LOCAL_MODEL,
                "effort": orca_effort if orca_mode else SANITIZED_EFFORT,
            },
            "runtime": {
                "model": runtime_models,
                "effort": runtime_efforts,
                "source": runtime_source,
            },
            "execution_path": (
                "orca-orchestration-dispatch" if orca_mode else "codex-exec-direct-cli"
            ),
            "orchestration_trusted": any(
                item["evaluation"]["telemetry_status"] == "trusted_match"
                for item in results
            ),
            "orchestration_unverified_tasks": sum(
                1 for item in results if item["evaluation"]["telemetry_status"] == "unverified"
            ),
            "orchestration_mismatch_tasks": sum(
                1
                for item in results
                if item["evaluation"]["telemetry_status"] == "untrusted_mismatch"
            ),
        },
        "metrics": {
            "passed_tasks": sum(1 for item in results if item["evaluation"]["passed"]),
            "failed_tasks": sum(1 for item in results if not item["evaluation"]["passed"]),
            "first_pass_rate": sum(1 for item in results if item["evaluation"]["first_pass"])
            / len(results),
            "evidence_completeness": sum(
                1 for item in results if item["evaluation"]["evidence_complete"]
            )
            / len(results),
            "trusted_telemetry_match_rate": sum(
                1 for item in results if item["evaluation"]["telemetry_status"] == "trusted_match"
            )
            / len(results),
            "unverified_tasks": sum(
                1 for item in results if item["evaluation"]["telemetry_status"] == "unverified"
            ),
            "untrusted_mismatch_tasks": sum(
                1
                for item in results
                if item["evaluation"]["telemetry_status"] == "untrusted_mismatch"
            ),
            "required_artifacts_present": sum(
                1 for item in results if item["required_artifacts_present"]
            ),
            "p0_regressions": p0_regressions,
            "model_effort_receipt_match_rate": _rate(receipt_matches, len(results)),
            "human_interventions_total": human_interventions_total,
            "human_interventions_per_task": _rate(human_interventions_total, len(results)),
            "total_task_seconds": round(
                sum(item["duration_seconds"] for item in results), 3
            ),
            "total_executor_seconds": total_executor,
            "total_verification_seconds": total_verification,
        },
        "orchestration_telemetry": {
            "status": (
                "untrusted_mismatch"
                if any(
                    item["evaluation"]["telemetry_status"] == "untrusted_mismatch"
                    for item in results
                )
                else "trusted_match"
                if all(
                    item["evaluation"]["telemetry_status"] == "trusted_match"
                    for item in results
                )
                else "unverified"
            ),
            "trusted_match_tasks": sum(
                1 for item in results if item["evaluation"]["telemetry_status"] == "trusted_match"
            ),
            "unverified_tasks": sum(
                1 for item in results if item["evaluation"]["telemetry_status"] == "unverified"
            ),
            "untrusted_mismatch_tasks": sum(
                1
                for item in results
                if item["evaluation"]["telemetry_status"] == "untrusted_mismatch"
            ),
        },
        "trust_boundary": {
            "executor": (
                "Orca orchestration worker-start dispatch (supervised worker)"
                if orca_mode
                else "codex exec CLI (direct, not Orca dispatch)"
            ),
            "orchestration_telemetry": (
                "sanitized orca worker-show snapshot captured at terminal state before release"
                if orca_mode
                else "unverified unless --orchestration-receipt matched"
            ),
            "local_codex_runtime": (
                "not applicable in orca-dispatch mode"
                if orca_mode
                else "local session JSONL metadata, not runtime attestation"
            ),
            "verification": "independent commands executed after the executor settles",
        },
        "redaction": {
            "contains_prompts": False,
            "contains_reference_patches": False,
            "contains_transcripts": False,
            "contains_private_paths": False,
            "contains_verifier_commands": False,
            "contains_private_manifest": False,
        },
        "tasks": results,
    }


def _token_total(usage: dict[str, Any] | None) -> int | None:
    """Return total token usage without double-counting cached or reasoning subsets."""

    if not isinstance(usage, dict) or not usage:
        return None

    def _nonnegative_int(value: Any) -> bool:
        return isinstance(value, int) and not isinstance(value, bool) and value >= 0

    total = usage.get("total_tokens")
    if _nonnegative_int(total):
        return total

    # cached_input_tokens is a subset of input/prompt tokens and
    # reasoning_output_tokens is a subset of output/completion tokens.  Prefer
    # one canonical primary counter pair and never add subset fields again.
    input_value = usage.get("input_tokens")
    if not _nonnegative_int(input_value):
        input_value = usage.get("prompt_tokens")
    output_value = usage.get("output_tokens")
    if not _nonnegative_int(output_value):
        output_value = usage.get("completion_tokens")
    if _nonnegative_int(input_value) and _nonnegative_int(output_value):
        return input_value + output_value

    # Without primary input/output counters (or an explicit total), cached and
    # reasoning subsets alone cannot establish a total.
    return None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=pathlib.Path, required=True)
    parser.add_argument(
        "--contract",
        type=pathlib.Path,
        default=rotate_blind_suite.DEFAULT_CONTRACT,
    )
    parser.add_argument("--round", required=True, dest="round_id")
    parser.add_argument("--families", default="", help="comma-separated family ids to execute")
    parser.add_argument("--seed")
    parser.add_argument("--variant-index", type=int)
    parser.add_argument("--output-dir", type=pathlib.Path, required=True)
    parser.add_argument("--max-executor-seconds", type=int, default=600)
    parser.add_argument("--orchestration-receipt", action="append", default=[])
    parser.add_argument("--codex-sandbox", default="workspace-write")
    parser.add_argument(
        "--execution-mode",
        choices=EXECUTION_MODES,
        default=DIRECT_EXECUTION_MODE,
        help="codex-cli runs a local codex exec child; orca-dispatch runs one real Orca worker per task",
    )
    parser.add_argument("--orca-repo", default=None, help="Orca repo selector, e.g. id:<repo-id>")
    parser.add_argument("--orca-base-ref", default=None, help="base commit/ref for task worktrees")
    parser.add_argument("--orca-agent", default="codex")
    parser.add_argument("--orca-model", default=SANITIZED_LOCAL_MODEL)
    parser.add_argument("--orca-effort", default=SANITIZED_EFFORT)
    parser.add_argument("--orca-poll-seconds", type=float, default=2.0)
    parser.add_argument("--verification-timeout-seconds", type=int, default=None)
    args = parser.parse_args(argv)
    try:
        families = [item.strip() for item in args.families.split(",") if item.strip()]
        report = run_baseline(
            manifest_path=args.manifest,
            contract_path=args.contract,
            round_id=args.round_id,
            families=families or None,
            seed=args.seed,
            variant_index=args.variant_index,
            output_dir=args.output_dir,
            max_executor_seconds=args.max_executor_seconds,
            orchestration_sources=args.orchestration_receipt,
            codex_sandbox=args.codex_sandbox,
            execution_mode=args.execution_mode,
            orca_repo_selector=args.orca_repo,
            orca_base_ref=args.orca_base_ref,
            orca_agent=args.orca_agent,
            orca_model=args.orca_model,
            orca_effort=args.orca_effort,
            orca_poll_seconds=args.orca_poll_seconds,
            verification_timeout_seconds=args.verification_timeout_seconds,
        )
        rendered = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
        report_path = args.output_dir.resolve() / f"blind-baseline-{args.round_id}.json"
        report_path.write_text(rendered, encoding="utf-8")
        print(rendered, end="")
        metrics = report.get("metrics", {})
        failed = metrics.get("failed_tasks", 0)
        mismatch = metrics.get("untrusted_mismatch_tasks", 0)
        return 0 if failed == 0 and mismatch == 0 else 1
    except (
        BaselineError,
        agent_eval.SuiteError,
        OSError,
        ValueError,
        json.JSONDecodeError,
    ) as exc:
        print(
            json.dumps({"status": "error", "error": _sanitize_error(str(exc))}, ensure_ascii=False),
            file=sys.stderr,
        )
        return 2


if __name__ == "__main__":
    agent_eval._configure_stdio_utf8()
    raise SystemExit(main())
