"""Deterministic positive and drift-failure tests for scripts/verify_downstream_contracts.py."""

from __future__ import annotations

import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts/verify_downstream_contracts.py"
MANIFEST_REL = "contracts/downstream-consumers.json"
SNAPSHOT_REL = "contracts/sdk-contract-snapshot.json"
MAVEN_DIR_REL = "sdk/android/maven/com/aetherdesk/aether-client-sdk/0.8.4"

FIXTURE_FILES = (
    MANIFEST_REL,
    SNAPSHOT_REL,
    "crates/aether-core/src/agent_hub/a2a.rs",
    "crates/aether-protocol/src/lib.rs",
    "crates/aether-core/src/agent_hub/gateway.rs",
    "crates/aether-core/src/app_config.rs",
    "packages/contracts/src/config.ts",
    f"{MAVEN_DIR_REL}/SHA256SUMS.txt",
    f"{MAVEN_DIR_REL}/aether-client-sdk-0.8.4.aar",
    f"{MAVEN_DIR_REL}/aether-client-sdk-0.8.4.pom",
    f"{MAVEN_DIR_REL}/aether-client-sdk-0.8.4.module",
    f"{MAVEN_DIR_REL}/aether-client-sdk-0.8.4-sources.jar",
)


def make_fixture(tmp: pathlib.Path) -> pathlib.Path:
    for rel in FIXTURE_FILES:
        src = REPO_ROOT / rel
        dst = tmp / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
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


def load_json(path: pathlib.Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def write_json(path: pathlib.Path, data: dict) -> None:
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


class DownstreamContractGateTests(unittest.TestCase):
    def test_repo_manifest_passes(self) -> None:
        proc = run_verifier(REPO_ROOT)
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("PASS [verify-downstream-contracts]", proc.stdout)
        self.assertIn("spatial-workbench", proc.stdout)

    def test_fixture_copy_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_crlf_checkout_still_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            for name in ("aether-client-sdk-0.8.4.pom", "aether-client-sdk-0.8.4.module"):
                path = root / MAVEN_DIR_REL / name
                lf = path.read_bytes().replace(b"\r\n", b"\n")
                path.write_bytes(lf.replace(b"\n", b"\r\n"))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_changed_a2a_protocol_version_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / "crates/aether-core/src/agent_hub/a2a.rs"
            path.write_text(
                path.read_text(encoding="utf-8").replace('"0.3.0"', '"0.4.0"'),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("contract.a2a.baselineVersion", proc.stderr)

    def test_changed_tunnel_alpn_source_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / "crates/aether-protocol/src/lib.rs"
            path.write_text(
                path.read_text(encoding="utf-8").replace(
                    'b"aether-tunnel/1"', 'b"aether-tunnel/2"'
                ),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("contract.tunnel.alpn", proc.stderr)

    def test_changed_gateway_port_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / "packages/contracts/src/config.ts"
            path.write_text(
                path.read_text(encoding="utf-8").replace("default(17860)", "default(17861)"),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("contract.gateway.loopback", proc.stderr)

    def test_changed_snapshot_alpn_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            snapshot["protocol"]["alpn"]["ALPN_AETHER_TUNNEL_V1"] = "aether-tunnel/2"
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("contract.tunnel.alpn", proc.stderr)

    def test_tampered_aar_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / MAVEN_DIR_REL / "aether-client-sdk-0.8.4.aar"
            data = bytearray(path.read_bytes())
            data[0] ^= 0xFF
            path.write_bytes(bytes(data))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("SHA-256", proc.stderr)

    def test_missing_artifact_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            (root / MAVEN_DIR_REL / "aether-client-sdk-0.8.4.pom").unlink()
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("missing artifact", proc.stderr)

    def test_tampered_sha256sums_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / MAVEN_DIR_REL / "SHA256SUMS.txt"
            text = path.read_text(encoding="utf-8").replace(
                "28567220ef0341b15f31181e1a0823b1fb7ef9e61e8dca35d89d548f078d3af8",
                "636f44cf0f1c6fe67c6948f28b3e2393d198fba44bf195867c8f8d1ea3d658f3",
            )
            path.write_text(text, encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("SHA256SUMS.txt", proc.stderr)

    def test_frozen_pin_cannot_equal_current_version(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            snapshot["versions"]["canonical"] = "0.8.4"
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("frozen SDK 0.8.4 is also the current canonical version", proc.stderr)


if __name__ == "__main__":
    unittest.main()
