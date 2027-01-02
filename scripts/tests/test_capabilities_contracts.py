"""Deterministic positive and drift-failure tests for scripts/verify_capabilities.py."""

from __future__ import annotations

import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts/verify_capabilities.py"

FIXTURE_FILES = (
    "contracts/capabilities.json",
    "docs/SDK_CLI_COVERAGE_REPORT.md",
    "apps/aether-viewer/src/main.rs",
    "apps/aether-viewer/src/cli_mgmt.rs",
    "apps/aether-viewer/src/tunnel_cli.rs",
    "apps/aether-viewer/src/agent_cli.rs",
    "apps/aether-viewer/src/probe.rs",
    "crates/aether-mobile-ffi/uniffi.toml",
    "crates/aether-mobile-ffi/src/lib.rs",
    "crates/aether-mobile-ffi/src/agent_hub_ffi.rs",
    "crates/aether-c-abi/src/lib.rs",
    "sdk/c/include/aether_client.h",
    "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/ffi/aether_mobile_ffi.kt",
    "sdk/js/aether-agent-sdk/src/client.ts",
    "sdk/js/aether-agent-sdk/src/cli.ts",
)


def make_fixture(tmp: pathlib.Path) -> pathlib.Path:
    for rel in FIXTURE_FILES:
        dst = tmp / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(REPO_ROOT / rel, dst)
    return tmp


def run_verifier(repo_root: pathlib.Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", "-B", str(SCRIPT), "--check", "--repo-root", str(repo_root)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )


def replace_once(path: pathlib.Path, old: str, new: str) -> None:
    text = path.read_text(encoding="utf-8")
    if old not in text:
        raise AssertionError(f"fixture needle not found in {path}: {old!r}")
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


class CapabilityContractGateTests(unittest.TestCase):
    def test_repo_manifest_passes(self) -> None:
        proc = run_verifier(REPO_ROOT)
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("PASS [verify-capabilities]", proc.stdout)
        self.assertIn("capabilities=14 cli=14/14 sdk=14/14", proc.stdout)

    def test_fixture_copy_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_missing_cli_help_documentation_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            main_rs = root / "apps/aether-viewer/src/main.rs"
            replace_once(
                main_rs,
                "aether-viewer ls      <TARGET> [REMOTE_PATH] [--json]\\n\\",
                "",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertIn("ls", proc.stderr)
            self.assertIn("--help", proc.stderr)

    def test_unregistered_cli_command_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            manifest = root / "contracts/capabilities.json"
            replace_once(
                manifest,
                '{ "command": "aether-viewer exec" }',
                '{ "command": "aether-viewer exec" },\n        { "command": "aether-viewer frobnicate" }',
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertIn("frobnicate", proc.stderr)

    def test_missing_uniffi_export_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            ffi = root / "crates/aether-mobile-ffi/src/lib.rs"
            replace_once(ffi, "pub fn run_exec(", "pub fn run_exec_renamed(")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertIn("MobileTunnelSession.run_exec", proc.stderr)

    def test_missing_c_header_declaration_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            header = root / "sdk/c/include/aether_client.h"
            replace_once(
                header,
                "char *aether_tunnel_run_exec(",
                "char *aether_tunnel_run_exec_removed(",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertIn("aether_tunnel_run_exec", proc.stderr)

    def test_capability_without_sdk_entry_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            manifest = root / "contracts/capabilities.json"
            replace_once(
                manifest,
                '"sdk": [\n        { "surface": "uniffi", "kind": "method", "object": "MobileViewerSession", "symbol": "send_clipboard_text" }\n      ]',
                '"sdk": []',
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertIn("at least one SDK entry", proc.stderr)

    def test_stale_report_stats_fail(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            report = root / "docs/SDK_CLI_COVERAGE_REPORT.md"
            replace_once(report, "已记录缺口：12", "已记录缺口：11")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1, proc.stdout)
            self.assertIn("已记录缺口：12", proc.stderr)


if __name__ == "__main__":
    unittest.main()
