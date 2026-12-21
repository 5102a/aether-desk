#!/usr/bin/env python3
"""Deterministic tests for the Orca dispatch executor (offline; no real dispatch)."""

from __future__ import annotations

import pathlib
import subprocess
import sys
import unittest
from typing import Any
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from harness import agent_eval, orca_dispatch  # noqa: E402


def _client(**overrides: Any) -> orca_dispatch.OrcaClient:
    kwargs: dict[str, Any] = {
        "repo_selector": "id:fake-repo",
        "base_ref": "0" * 40,
        "model": "deepseek-v4.1-flash",
        "effort": "high",
        "orca_binary": "orca",
        "poll_seconds":0.01,
    }
    kwargs.update(overrides)
    return orca_dispatch.OrcaClient(**kwargs)


def _snapshot(state: str = "ready", **extra: Any) -> dict[str, Any]:
    payload: dict[str, Any] = {
        "dispatchId": "ctx_test",
        "taskId": "task_test",
        "state": state,
        "stage": "input_accepted" if state == "ready" else "settled",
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
    payload.update(extra)
    return payload


class OrcaClientValidationTests(unittest.TestCase):
    def test_constructor_rejects_missing_inputs(self) -> None:
        for field in ("repo_selector", "base_ref", "model", "effort", "agent"):
            with self.assertRaises(agent_eval.SuiteError):
                _client(**{field: "  "})
        with self.assertRaises(agent_eval.SuiteError):
            _client(poll_seconds=0)

    def test_missing_binary_fails_closed(self) -> None:
        with mock.patch.object(orca_dispatch.shutil, "which", return_value=None):
            with self.assertRaises(agent_eval.SuiteError):
                orca_dispatch.OrcaClient(
                    repo_selector="id:fake",
                    base_ref="main",
                    model="m",
                    effort="high",
                )

    def test_default_poll_interval_is_one_second(self) -> None:
        self.assertEqual(orca_dispatch.DEFAULT_POLL_SECONDS, 1.0)
        client = orca_dispatch.OrcaClient(
            repo_selector="id:fake",
            base_ref="main",
            model="m",
            effort="high",
            orca_binary="orca",
        )
        self.assertEqual(client._poll_seconds, 1.0)

    def test_human_wait_detection_requires_affirmative_signal(self) -> None:
        self.assertFalse(orca_dispatch._waits_on_human(_snapshot()))
        self.assertFalse(orca_dispatch._waits_on_human(_snapshot(waitingOnHuman="unknown")))
        self.assertTrue(orca_dispatch._waits_on_human(_snapshot(waitingOnHuman="yes")))
        self.assertTrue(
            orca_dispatch._waits_on_human(
                _snapshot(observation={"agentWait": {"kind": "prompt-text"}})
            )
        )


class OrcaClientWaitTests(unittest.TestCase):
    def test_terminal_state_returns_unmodified_snapshot(self) -> None:
        client = _client()
        snapshots = [_snapshot(), _snapshot(), _snapshot("succeeded")]
        with mock.patch.object(
            client, "worker_snapshot", side_effect=snapshots
        ) as show, mock.patch.object(client, "stop_worker") as stop:
            result = client.wait_for_worker(dispatch_id="ctx_test", timeout_seconds=30)
        self.assertEqual(show.call_count, 3)
        stop.assert_not_called()
        self.assertEqual(result["state"], "succeeded")
        self.assertFalse(result["timed_out"])
        self.assertFalse(result["fenced"])
        self.assertEqual(result["payload"], snapshots[-1])

    def test_timeout_fences_the_worker_and_reports_timed_out(self) -> None:
        client = _client(poll_seconds=0.01)
        fenced = {"stopped": False}
        stops: list[str] = []

        def show(dispatch_id: str) -> dict[str, Any]:
            return _snapshot("stopped" if fenced["stopped"] else "ready")

        def stop(dispatch_id: str) -> None:
            fenced["stopped"] = True
            stops.append(dispatch_id)

        with mock.patch.object(
            client, "worker_snapshot", side_effect=show
        ), mock.patch.object(client, "stop_worker", side_effect=stop):
            result = client.wait_for_worker(dispatch_id="ctx_test", timeout_seconds=1)
        self.assertEqual(stops, ["ctx_test"])
        self.assertTrue(result["timed_out"])
        self.assertTrue(result["fenced"])
        self.assertEqual(result["fence_reason"], "timeout")
        self.assertEqual(result["state"], "stopped")

    def test_persistent_human_wait_is_fenced_and_counted(self) -> None:
        client = _client()
        waiting = _snapshot(waitingOnHuman="yes")
        with mock.patch.object(
            client, "worker_snapshot", side_effect=[waiting, waiting, waiting, _snapshot("stopped")]
        ), mock.patch.object(client, "stop_worker"):
            result = client.wait_for_worker(dispatch_id="ctx_test", timeout_seconds=300)
        self.assertTrue(result["human_wait"])
        self.assertEqual(result["fence_reason"], "human_wait")

    def test_repeated_poll_errors_fail_closed(self) -> None:
        client = _client()
        with mock.patch.object(
            client,
            "worker_snapshot",
            side_effect=orca_dispatch.OrcaDispatchError("boom"),
        ):
            with self.assertRaises(orca_dispatch.OrcaDispatchError):
                client.wait_for_worker(dispatch_id="ctx_test", timeout_seconds=30)

    def test_poll_cycle_subtracts_snapshot_latency(self) -> None:
        client = _client(poll_seconds=1.0)
        clock = {"now": 0.0}
        sleeps: list[float] = []
        snapshots = [_snapshot(), _snapshot("succeeded")]

        def fake_monotonic() -> float:
            return clock["now"]

        def fake_sleep(seconds: float) -> None:
            sleeps.append(seconds)
            clock["now"] += seconds

        def fake_snapshot(dispatch_id: str) -> dict[str, Any]:
            clock["now"] += 0.2
            return snapshots.pop(0)

        with mock.patch.object(
            client, "worker_snapshot", side_effect=fake_snapshot
        ), mock.patch.object(
            orca_dispatch.time, "monotonic", side_effect=fake_monotonic
        ), mock.patch.object(
            orca_dispatch.time, "sleep", side_effect=fake_sleep
        ):
            result = client.wait_for_worker(dispatch_id="ctx_test", timeout_seconds=30)
        self.assertEqual(result["state"], "succeeded")
        self.assertEqual(len(sleeps), 1)
        self.assertAlmostEqual(sleeps[0], 0.8, places=6)
        self.assertAlmostEqual(result["duration_seconds"], 1.2, places=3)

    def test_start_worker_requires_dispatch_and_task_ids(self) -> None:
        client = _client()
        with mock.patch.object(client, "_run", return_value={"state": "ready"}):
            with self.assertRaises(orca_dispatch.OrcaDispatchError):
                client.start_worker(worktree_path="p", spec_path="s", title="t")
        with mock.patch.object(
            client,
            "_run",
            return_value={"dispatchId": "ctx_1", "taskId": "task_1", "state": "ready"},
        ):
            started = client.start_worker(worktree_path="p", spec_path="s", title="t")
        self.assertEqual(started["dispatch_id"], "ctx_1")
        self.assertEqual(started["task_id"], "task_1")

    def test_cli_failure_message_never_leaks_raw_payload(self) -> None:
        message = orca_dispatch.OrcaClient._failure_message(
            ["worktree", "create", "--json"],
            1,
            {"ok": False, "error": {"code": "worktree_exists"}},
            "",
        )
        self.assertIn("worktree_exists", message)
        self.assertIn("exited 1", message)

    def _completed(self, argv: list[str], returncode: int, stderr: str = "") -> Any:
        argv = list(argv)
        return subprocess.CompletedProcess(argv, returncode, "", stderr)

    def test_remove_worktree_accepts_branch_already_removed_by_orca(self) -> None:
        client = _client()
        git_calls: list[list[str]] = []

        def fake_run(argv: list[str], **kwargs: Any) -> Any:
            command = list(argv)
            if "show-ref" in command:
                git_calls.append(command)
                return self._completed(command, 1)
            git_calls.append(command)
            return self._completed(command, 0)

        with mock.patch.object(client, "_run", return_value={}), mock.patch.object(
            orca_dispatch.shutil, "which", return_value="git"
        ), mock.patch.object(orca_dispatch.subprocess, "run", side_effect=fake_run):
            issues = client.remove_worktree(
                worktree_path="C:/tmp/wt",
                branch="blind/example",
                repo_root=pathlib.Path("C:/tmp/repo"),
            )
        self.assertEqual(issues, [])
        self.assertFalse(any("branch" in call for call in git_calls))

    def test_remove_worktree_strips_refs_heads_prefix_and_deletes_branch(self) -> None:
        client = _client()
        branch_delete_calls: list[list[str]] = []

        def fake_run(argv: list[str], **kwargs: Any) -> Any:
            command = list(argv)
            if "show-ref" in command:
                return self._completed(command, 0)
            branch_delete_calls.append(command)
            return self._completed(command, 0)

        with mock.patch.object(client, "_run", return_value={}), mock.patch.object(
            orca_dispatch.shutil, "which", return_value="git"
        ), mock.patch.object(orca_dispatch.subprocess, "run", side_effect=fake_run):
            issues = client.remove_worktree(
                worktree_path="C:/tmp/wt",
                branch="refs/heads/blind/example",
                repo_root=pathlib.Path("C:/tmp/repo"),
            )
        self.assertEqual(issues, [])
        self.assertEqual(len(branch_delete_calls), 1)
        self.assertIn("blind/example", branch_delete_calls[0])
        self.assertNotIn("refs/heads/blind/example", branch_delete_calls[0])

    def test_remove_worktree_reports_persistent_branch_delete_failure(self) -> None:
        client = _client()

        def fake_run(argv: list[str], **kwargs: Any) -> Any:
            command = list(argv)
            if "show-ref" in command:
                return self._completed(command, 0)
            if "branch" in command:
                return self._completed(command, 1, "error: cannot delete branch")
            return self._completed(command, 0)

        with mock.patch.object(client, "_run", return_value={}), mock.patch.object(
            orca_dispatch.shutil, "which", return_value="git"
        ), mock.patch.object(
            orca_dispatch.subprocess, "run", side_effect=fake_run
        ), mock.patch.object(orca_dispatch.time, "sleep"):
            issues = client.remove_worktree(
                worktree_path="C:/tmp/wt",
                branch="blind/example",
                repo_root=pathlib.Path("C:/tmp/repo"),
            )
        self.assertEqual(len(issues), 1)
        self.assertIn("did not delete the temporary branch", issues[0])
        self.assertIn("cannot delete branch", issues[0])

    def test_remove_worktree_uses_bounded_exponential_backoff(self) -> None:
        client = _client()
        sleeps: list[float] = []

        def fake_run(argv: list[str], **kwargs: Any) -> Any:
            command = list(argv)
            if "show-ref" in command:
                return self._completed(command, 0)
            if "branch" in command:
                return self._completed(command, 1, "error: locked")
            return self._completed(command, 0)

        with mock.patch.object(client, "_run", return_value={}), mock.patch.object(
            orca_dispatch.shutil, "which", return_value="git"
        ), mock.patch.object(
            orca_dispatch.subprocess, "run", side_effect=fake_run
        ), mock.patch.object(
            orca_dispatch.time, "sleep", side_effect=sleeps.append
        ):
            issues = client.remove_worktree(
                worktree_path="C:/tmp/wt",
                branch="blind/example",
                repo_root=pathlib.Path("C:/tmp/repo"),
            )
        self.assertEqual(len(issues), 1)
        self.assertEqual(sleeps, [0.25, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0])
        self.assertLess(sum(sleeps), 7.0)


if __name__ == "__main__":
    unittest.main()
