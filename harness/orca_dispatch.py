#!/usr/bin/env python3
"""Real Orca dispatch executor for the blind-evaluation baseline runner.

KR 3.1 formal rounds must be executed by a real supervised Orca worker so the
official ``worker-show`` telemetry can be bound to every task receipt.  This
module wraps the Orca CLI for exactly that purpose and nothing else:

* create one isolated worktree per task from an explicit base ref,
* dispatch one supervised worker with a sealed specification file,
* poll ``worker-show`` until the dispatch reaches a terminal state,
* return the *unmodified* official snapshot so the caller can sanitize it with
  :func:`harness.agent_eval.sanitize_orchestration_receipt` **before** the
  worker is released (``settings.runtime`` disappears after release/stop),
* fence/release the worker and remove the worktree/branch afterwards.

No telemetry is synthesized here: unknown fields stay unknown and every CLI
failure raises :class:`OrcaDispatchError` instead of degrading silently.
"""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import subprocess
import time
from typing import Any

from harness import agent_eval

# States observed while a supervised worker is still working.  Anything else is
# treated as terminal so an unknown state can never hang a formal round; the
# trusted-telemetry assessment then classifies it fail-closed.
ORCA_NON_TERMINAL_STATES = frozenset(
    {
        "ready",
        "starting",
        "queued",
        "pending",
        "running",
        "working",
        "claimed",
        "input_accepted",
        "idle",
    }
)
HUMAN_WAIT_TOKENS = frozenset({"yes", "true", "waiting", "human", "prompt", "awaiting_human"})
MAX_CONSECUTIVE_POLL_ERRORS = 3
HUMAN_WAIT_POLLS_BEFORE_FENCE = 3
DEFAULT_POLL_SECONDS = 1.0
CLEANUP_RETRY_INITIAL_SECONDS = 0.25
CLEANUP_RETRY_MAX_SECONDS = 1.0


def _git_branch_exists(
    git: str,
    repo_root: pathlib.Path | str,
    branch: str,
    env: dict[str, str],
) -> bool:
    """Return whether ``refs/heads/<branch>`` still exists; fail closed on error."""

    try:
        proc = subprocess.run(
            [git, "-C", str(repo_root), "show-ref", "--verify", "--quiet", f"refs/heads/{branch}"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=60,
            env=env,
            **agent_eval._hidden_subprocess_options(),
        )
    except (OSError, subprocess.TimeoutExpired):
        return True
    return proc.returncode == 0


class OrcaDispatchError(agent_eval.SuiteError):
    """Raised when the Orca CLI cannot provide auditable dispatch evidence."""


def _token(value: Any) -> str | None:
    if isinstance(value, str) and value.strip():
        return value.strip().lower()
    return None


def _waits_on_human(snapshot: dict[str, Any]) -> bool:
    """Return True only on an explicit affirmative human-wait signal."""

    for value in (snapshot.get("waitingOnHuman"),):
        if isinstance(value, bool) and value:
            return True
        token = _token(value)
        if token in HUMAN_WAIT_TOKENS:
            return True
    # ``observation.agentWait`` names a worker parked on a prompt only a human
    # can answer; null means Orca looked and found no wait, and an absent field
    # means it never looked.  Only a present, non-null value counts as a wait.
    observation = snapshot.get("observation")
    if isinstance(observation, dict) and "agentWait" in observation:
        agent_wait = observation.get("agentWait")
        if isinstance(agent_wait, bool):
            return agent_wait
        if isinstance(agent_wait, dict):
            return bool(agent_wait)
        token = _token(agent_wait)
        if token is not None and token not in {"null", "none", "no", "false", "unknown"}:
            return True
    return False


class OrcaClient:
    """Minimal, fail-closed wrapper around the Orca orchestration CLI."""

    def __init__(
        self,
        *,
        repo_selector: str,
        base_ref: str,
        model: str,
        effort: str,
        agent: str = "codex",
        poll_seconds: float = DEFAULT_POLL_SECONDS,
        orca_binary: str | None = None,
        cli_timeout: int = 300,
    ) -> None:
        for label, value in (
            ("repo selector", repo_selector),
            ("base ref", base_ref),
            ("agent", agent),
            ("model", model),
            ("effort", effort),
        ):
            if not isinstance(value, str) or not value.strip():
                raise OrcaDispatchError(f"orca {label} must be a non-empty string")
        if not isinstance(poll_seconds, (int, float)) or isinstance(poll_seconds, bool) or poll_seconds <= 0:
            raise OrcaDispatchError("orca poll interval must be a positive number")
        if not isinstance(cli_timeout, int) or isinstance(cli_timeout, bool) or cli_timeout <= 0:
            raise OrcaDispatchError("orca cli timeout must be a positive integer")
        binary = orca_binary or shutil.which("orca.exe") or shutil.which("orca")
        if not binary:
            raise OrcaDispatchError("orca executable not found on PATH")
        self._binary = str(binary)
        self._repo_selector = repo_selector.strip()
        self._base_ref = base_ref.strip()
        self._agent = agent.strip()
        self._model = model.strip()
        self._effort = effort.strip()
        self._poll_seconds = float(poll_seconds)
        self._cli_timeout = int(cli_timeout)

    # ------------------------------------------------------------------ CLI --
    def _run(self, argv: list[str], *, timeout: int | None = None) -> Any:
        command = [self._binary, *argv]
        try:
            proc = subprocess.run(
                command,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=timeout or self._cli_timeout,
                env=agent_eval._trusted_env(
                    {
                        **os.environ,
                        "PYTHONIOENCODING": "utf-8",
                        "PYTHONUTF8": "1",
                    }
                ),
                **agent_eval._hidden_subprocess_options(),
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise OrcaDispatchError(f"orca {' '.join(argv[:2])} could not run: {exc}") from exc
        stdout = (proc.stdout or "").strip()
        payload: Any = None
        if stdout:
            try:
                payload = json.loads(stdout)
            except json.JSONDecodeError:
                start = stdout.find("{")
                end = stdout.rfind("}")
                if start >= 0 and end > start:
                    try:
                        payload = json.loads(stdout[start : end + 1])
                    except json.JSONDecodeError:
                        payload = None
        failed = (
            proc.returncode != 0
            or payload is None
            or (isinstance(payload, dict) and payload.get("ok") is False)
        )
        if failed:
            raise OrcaDispatchError(self._failure_message(argv, proc.returncode, payload, proc.stderr))
        if isinstance(payload, dict) and isinstance(payload.get("result"), dict):
            return payload["result"]
        return payload

    @staticmethod
    def _failure_message(argv: list[str], returncode: int, payload: Any, stderr: str | None) -> str:
        detail = ""
        if isinstance(payload, dict):
            for key in ("error", "message", "detail", "reason"):
                value = payload.get(key)
                if isinstance(value, str) and value.strip():
                    detail = value.strip()
                    break
                if isinstance(value, dict):
                    for inner in ("message", "code", "detail"):
                        nested = value.get(inner)
                        if isinstance(nested, str) and nested.strip():
                            detail = nested.strip()
                            break
                    if detail:
                        break
        if not detail:
            lines = [line for line in (stderr or "").splitlines() if line.strip()]
            detail = lines[-1].strip() if lines else "no machine-readable output"
        return f"orca {' '.join(argv[:3])} exited {returncode}: {detail[:300]}"

    # -------------------------------------------------------------- worktree --
    def create_worktree(self, *, name: str, branch: str) -> dict[str, str]:
        if not isinstance(name, str) or not name.strip():
            raise OrcaDispatchError("worktree name must be a non-empty string")
        if not isinstance(branch, str) or not branch.strip():
            raise OrcaDispatchError("worktree branch must be a non-empty string")
        result = self._run(
            [
                "worktree",
                "create",
                "--name",
                name,
                "--branch",
                branch,
                "--repo",
                self._repo_selector,
                "--base-branch",
                self._base_ref,
                "--setup",
                "skip",
                "--no-parent",
                "--json",
            ]
        )
        worktree = result.get("worktree") if isinstance(result, dict) else None
        if not isinstance(worktree, dict):
            raise OrcaDispatchError("orca worktree create did not return a worktree object")
        path = worktree.get("path")
        if not isinstance(path, str) or not path.strip():
            raise OrcaDispatchError("orca worktree create did not return a worktree path")
        return {
            "path": path,
            "branch": str(worktree.get("branch") or branch),
            "head": str(worktree.get("head") or ""),
            "id": str(worktree.get("id") or ""),
        }

    def remove_worktree(
        self,
        *,
        worktree_path: pathlib.Path | str,
        branch: str | None,
        repo_root: pathlib.Path,
    ) -> list[str]:
        """Remove the worktree and its branch; return non-fatal cleanup issues."""

        issues: list[str] = []
        try:
            self._run(
                [
                    "worktree",
                    "rm",
                    "--worktree",
                    f"path:{worktree_path}",
                    "--force",
                    "--json",
                ]
            )
        except OrcaDispatchError as exc:
            issues.append(str(exc))
        if branch:
            short_branch = branch[len("refs/heads/"):] if branch.startswith("refs/heads/") else branch
            git = shutil.which("git.exe") or shutil.which("git")
            if not git:
                issues.append("git executable not found; temporary branch was not deleted")
            else:
                env = agent_eval._trusted_env({**os.environ})
                deleted = False
                last_error = ""
                for attempt in range(8):
                    # Orca's worktree rm may delete the temporary branch itself.
                    if not _git_branch_exists(git, repo_root, short_branch, env):
                        deleted = True
                        break
                    try:
                        proc = subprocess.run(
                            [git, "-C", str(repo_root), "branch", "-D", short_branch],
                            stdin=subprocess.DEVNULL,
                            capture_output=True,
                            text=True,
                            encoding="utf-8",
                            errors="replace",
                            timeout=120,
                            env=env,
                            **agent_eval._hidden_subprocess_options(),
                        )
                    except (OSError, subprocess.TimeoutExpired) as exc:
                        last_error = f"git branch -D failed: {exc}"
                        break
                    if proc.returncode == 0:
                        deleted = True
                        break
                    last_error = " ".join((proc.stderr or proc.stdout or "").split())[:160]
                    if attempt < 7:
                        # Orca may still be releasing the temporary worktree registration.
                        try:
                            subprocess.run(
                                [git, "-C", str(repo_root), "worktree", "prune"],
                                stdin=subprocess.DEVNULL,
                                capture_output=True,
                                timeout=60,
                                env=env,
                                **agent_eval._hidden_subprocess_options(),
                            )
                        except (OSError, subprocess.TimeoutExpired):
                            pass
                        delay = min(
                            CLEANUP_RETRY_MAX_SECONDS,
                            CLEANUP_RETRY_INITIAL_SECONDS * (2**attempt),
                        )
                        time.sleep(delay)
                if not deleted:
                    detail = f": {last_error}" if last_error else ""
                    issues.append(
                        "git branch -D did not delete the temporary branch" + detail
                    )
        return issues

    # ---------------------------------------------------------------- worker --
    def start_worker(
        self,
        *,
        worktree_path: pathlib.Path | str,
        spec_path: pathlib.Path | str,
        title: str,
    ) -> dict[str, str]:
        result = self._run(
            [
                "orchestration",
                "worker-start",
                "--worktree",
                f"path:{worktree_path}",
                "--agent",
                self._agent,
                "--model",
                self._model,
                "--effort",
                self._effort,
                "--task-title",
                title,
                "--spec-file",
                str(spec_path),
                "--json",
            ]
        )
        if not isinstance(result, dict):
            raise OrcaDispatchError("orca worker-start did not return an object")
        dispatch_id = result.get("dispatchId")
        task_id = result.get("taskId")
        if not isinstance(dispatch_id, str) or not dispatch_id.strip():
            raise OrcaDispatchError("orca worker-start did not return a dispatchId")
        if not isinstance(task_id, str) or not task_id.strip():
            raise OrcaDispatchError("orca worker-start did not return a taskId")
        return {
            "dispatch_id": dispatch_id.strip(),
            "task_id": task_id.strip(),
            "state": _token(result.get("state")) or "unknown",
        }

    def worker_snapshot(self, dispatch_id: str) -> dict[str, Any]:
        result = self._run(
            ["orchestration", "worker-show", "--dispatch", dispatch_id, "--json"],
            timeout=min(self._cli_timeout, 120),
        )
        if not isinstance(result, dict):
            raise OrcaDispatchError("orca worker-show did not return an object")
        return result

    def wait_for_worker(self, *, dispatch_id: str, timeout_seconds: int) -> dict[str, Any]:
        if not isinstance(timeout_seconds, int) or isinstance(timeout_seconds, bool) or timeout_seconds <= 0:
            raise OrcaDispatchError("dispatch timeout must be a positive integer")
        started = time.monotonic()
        consecutive_errors = 0
        human_wait_polls = 0
        while True:
            cycle_started = time.monotonic()
            snapshot: dict[str, Any] | None = None
            try:
                snapshot = self.worker_snapshot(dispatch_id)
            except OrcaDispatchError:
                consecutive_errors += 1
                if consecutive_errors >= MAX_CONSECUTIVE_POLL_ERRORS:
                    raise
            else:
                consecutive_errors = 0
            if snapshot is not None:
                state = _token(snapshot.get("state"))
                if state is not None and state not in ORCA_NON_TERMINAL_STATES:
                    return {
                        "state": state,
                        "stage": _token(snapshot.get("stage")),
                        "payload": snapshot,
                        "duration_seconds": round(time.monotonic() - started, 3),
                        "timed_out": False,
                        "fenced": False,
                        "fence_reason": None,
                        "human_wait": _waits_on_human(snapshot),
                    }
                human_wait_polls = human_wait_polls + 1 if _waits_on_human(snapshot) else 0
                if human_wait_polls >= HUMAN_WAIT_POLLS_BEFORE_FENCE:
                    return self._fence(dispatch_id, started, reason="human_wait")
            if time.monotonic() - started >= timeout_seconds:
                return self._fence(dispatch_id, started, reason="timeout")
            # Keep the effective poll period close to ``poll_seconds`` instead of
            # adding the snapshot CLI latency on top of the sleep interval.
            remaining = self._poll_seconds - (time.monotonic() - cycle_started)
            if remaining > 0:
                time.sleep(remaining)

    def _fence(self, dispatch_id: str, started: float, *, reason: str) -> dict[str, Any]:
        self.stop_worker(dispatch_id)
        payload: dict[str, Any] | None
        try:
            payload = self.worker_snapshot(dispatch_id)
        except OrcaDispatchError:
            payload = None
        return {
            "state": _token(payload.get("state")) if payload else None,
            "stage": _token(payload.get("stage")) if payload else None,
            "payload": payload,
            "duration_seconds": round(time.monotonic() - started, 3),
            "timed_out": reason == "timeout",
            "fenced": True,
            "fence_reason": reason,
            "human_wait": reason == "human_wait",
        }

    def stop_worker(self, dispatch_id: str) -> None:
        try:
            self._run(["orchestration", "worker-stop", "--dispatch", dispatch_id, "--json"])
        except OrcaDispatchError:
            # Stopping an already settled dispatch is not an error for cleanup.
            return

    def release_worker(self, dispatch_id: str) -> None:
        try:
            self._run(["orchestration", "worker-release", "--dispatch", dispatch_id, "--json"])
        except OrcaDispatchError:
            return
