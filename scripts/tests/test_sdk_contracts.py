"""Deterministic positive and drift-failure tests for scripts/verify_sdk_contracts.py."""

from __future__ import annotations

import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts/verify_sdk_contracts.py"
SNAPSHOT = REPO_ROOT / "contracts/sdk-contract-snapshot.json"

FIXTURE_FILES = (
    "package.json",
    "Cargo.toml",
    "packages/contracts/package.json",
    "packages/core/package.json",
    "packages/tokens/package.json",
    "packages/ui-shared/package.json",
    "sdk/js/aether-agent-sdk/package.json",
    "sdk/js/aether-agent-sdk/package-lock.json",
    "sdk/js/aether-agent-sdk/src/mcp.ts",
    "docs/SDK_CONTRACT_SUMMARY.md",
    "sdk/python/aether-client/pyproject.toml",
    "sdk/linux/aether-client.pc.in",
    "apps/android/app/build.gradle.kts",
    "apps/android/aether-client-sdk/build.gradle.kts",
    "crates/aether-protocol/src/lib.rs",
    "crates/aether-protocol/src/wire.rs",
    "crates/aether-protocol/src/control.rs",
    "crates/aether-protocol/src/tunnel.rs",
    "crates/aether-mobile-ffi/uniffi.toml",
    "crates/aether-mobile-ffi/src/lib.rs",
    "crates/aether-mobile-ffi/src/agent_hub_ffi.rs",
    "crates/aether-c-abi/src/lib.rs",
    "contracts/sdk-contract-snapshot.json",
)

FIXTURE_DIRS = (
    "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk",
    "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/video",
)


def make_fixture(tmp: pathlib.Path) -> pathlib.Path:
    for rel in FIXTURE_FILES:
        src = REPO_ROOT / rel
        dst = tmp / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
    for rel_dir in FIXTURE_DIRS:
        src_dir = REPO_ROOT / rel_dir
        dst_dir = tmp / rel_dir
        dst_dir.mkdir(parents=True, exist_ok=True)
        for kt in src_dir.glob("*.kt"):
            shutil.copy2(kt, dst_dir / kt.name)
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


class SdkContractGateTests(unittest.TestCase):
    def test_repo_snapshot_passes(self) -> None:
        proc = run_verifier(REPO_ROOT)
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("PASS [verify-sdk-contracts]", proc.stdout)
        snap = json.loads(SNAPSHOT.read_text(encoding="utf-8"))
        self.assertEqual(snap["planned_reservations"]["status"], "planned_not_implemented")

    def test_fixture_copy_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_version_mismatch_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            gradle = root / "apps/android/aether-client-sdk/build.gradle.kts"
            gradle.write_text(
                gradle.read_text(encoding="utf-8").replace('val sdkVersion = "0.8.5"', 'val sdkVersion = "0.8.6"'),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("version mismatch", proc.stderr)

    def test_protocol_alpn_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            lib_rs = root / "crates/aether-protocol/src/lib.rs"
            lib_rs.write_text(
                lib_rs.read_text(encoding="utf-8").replace('b"aether-desk/2"', 'b"aether-desk/3"'),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("protocol.alpn.ALPN_AETHER_V2", proc.stderr)

    def test_control_message_reorder_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            control_rs = root / "crates/aether-protocol/src/control.rs"
            text = control_rs.read_text(encoding="utf-8")
            text = text.replace(
                "    Heartbeat {\n        unix_ms: u64,\n    },\n    Reject {\n        reason: String,\n    },",
                "    Reject {\n        reason: String,\n    },\n    Heartbeat {\n        unix_ms: u64,\n    },",
            )
            control_rs.write_text(text, encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("order changed", proc.stderr)

    def test_tunnel_stream_kind_reserved_tag_collision_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            tunnel_rs = root / "crates/aether-protocol/src/tunnel.rs"
            original = tunnel_rs.read_text(encoding="utf-8")
            updated, count = re.subn(
                r"(pub\s+enum\s+TunnelStreamKind\s*\{[^}]*?)(^\})",
                r"\1    CustomCollidingStream = 0x1B,\n\2",
                original,
                count=1,
                flags=re.MULTILINE | re.DOTALL,
            )
            self.assertEqual(count, 1, "expected to inject colliding variant into TunnelStreamKind")
            self.assertIn("CustomCollidingStream = 0x1B,", updated)
            tunnel_rs.write_text(updated, encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("reserved tag 0x1B", proc.stderr)

    def test_android_compose_dependency_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            gradle = root / "apps/android/aether-client-sdk/build.gradle.kts"
            text = gradle.read_text(encoding="utf-8").replace(
                'testImplementation("junit:junit:4.13.2")',
                'implementation("androidx.compose.ui:ui:1.7.0")\n    testImplementation("junit:junit:4.13.2")',
            )
            gradle.write_text(text, encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("forbidden androidx.compose.*", proc.stderr)

    def test_android_public_api_removal_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            slot_kt = root / "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherStreamSlot.kt"
            slot_kt.write_text(
                slot_kt.read_text(encoding="utf-8").replace("fun requestKeyframe()", "internal fun requestKeyframe()"),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("requestKeyframe", proc.stderr)

    def test_c_abi_symbol_removal_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            c_abi = root / "crates/aether-c-abi/src/lib.rs"
            c_abi.write_text(
                c_abi.read_text(encoding="utf-8").replace(
                    'pub extern "C" fn aether_protocol_version()',
                    'extern "C" fn aether_protocol_version()',
                ),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("aether_protocol_version", proc.stderr)

    def test_js_mcp_sdk_version_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            mcp_ts = root / "sdk/js/aether-agent-sdk/src/mcp.ts"
            mcp_ts.write_text(
                mcp_ts.read_text(encoding="utf-8").replace('SDK_VERSION = "0.8.5"', 'SDK_VERSION = "0.8.4"'),
                encoding="utf-8",
            )
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("version mismatch", proc.stderr)
            self.assertIn("sdk/js/aether-agent-sdk/src/mcp.ts=0.8.4", proc.stderr)

    def test_js_package_lock_version_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            lock = root / "sdk/js/aether-agent-sdk/package-lock.json"
            data = json.loads(lock.read_text(encoding="utf-8"))
            data["packages"][""]["version"] = "0.8.4"
            lock.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("version mismatch", proc.stderr)
            self.assertIn("package-lock.json#packages.=0.8.4", proc.stderr)


if __name__ == "__main__":
    unittest.main()
