"""Deterministic positive and breaking-change tests for scripts/verify_sdk_compat.py."""

from __future__ import annotations

import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts/verify_sdk_compat.py"
SNAPSHOT_REL = "contracts/sdk-contract-snapshot.json"
BASELINE_REL = "contracts/sdk-compat-baseline.json"

FIXTURE_FILES = (SNAPSHOT_REL, BASELINE_REL)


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


class SdkCompatGateTests(unittest.TestCase):
    def test_repo_snapshot_passes(self) -> None:
        proc = run_verifier(REPO_ROOT)
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("PASS [verify-sdk-compat] N-1 baseline 0.8.4 -> current 0.8.5", proc.stdout)

    def test_fixture_copy_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_removed_record_field_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            baseline = load_json(root / BASELINE_REL)["snapshot"]
            record_name = next(iter(baseline["mobile_ffi"]["records"]))
            snapshot["mobile_ffi"]["records"][record_name].pop()
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn(f"mobile_ffi.records.{record_name}", proc.stderr)

    def test_changed_alpn_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            snapshot["protocol"]["alpn"]["ALPN_AETHER_TUNNEL_V1"] = "aether-tunnel/2"
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("protocol.alpn.ALPN_AETHER_TUNNEL_V1: changed", proc.stderr)

    def test_removed_c_abi_symbol_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            baseline = load_json(root / BASELINE_REL)["snapshot"]
            symbol = baseline["c_abi"]["symbols"][0]
            snapshot["c_abi"]["symbols"].remove(symbol)
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn(f"c_abi.symbols: removed '{symbol}'", proc.stderr)

    def test_reordered_control_variants_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            variants = snapshot["protocol"]["control_message_variants_ordered"]
            variants[0], variants[1] = variants[1], variants[0]
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("protocol.control_message_variants_ordered[0]", proc.stderr)

    def test_changed_tunnel_stream_tag_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            tunnels = snapshot["protocol"]["tunnel_stream_kinds"]
            key = next(iter(tunnels))
            tunnels[key] = "0x7F"
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn(f"protocol.tunnel_stream_kinds.{key}: changed", proc.stderr)

    def test_removed_android_member_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            baseline = load_json(root / BASELINE_REL)["snapshot"]
            files = snapshot["android_sdk"]["files"]
            file_path = next(iter(baseline["android_sdk"]["files"]))
            old_entry = baseline["android_sdk"]["files"][file_path][0]
            new_entry = next(
                entry
                for entry in files[file_path]
                if entry["kind"] == old_entry["kind"] and entry["name"] == old_entry["name"]
            )
            new_entry["members"].remove(old_entry["members"][0])
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("android_sdk.files", proc.stderr)

    def test_removed_object_method_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            object_name = next(iter(snapshot["mobile_ffi"]["object_methods"]))
            snapshot["mobile_ffi"]["object_methods"][object_name].pop(0)
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn(f"mobile_ffi.object_methods.{object_name}: removed", proc.stderr)

    def test_version_regression_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            versions = snapshot["versions"]
            versions["canonical"] = "0.8.3"
            for source in versions["sources"]:
                versions["sources"][source] = "0.8.3"
            versions["android_maven"]["version"] = "0.8.3"
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn("versions.canonical: regressed from 0.8.4 to 0.8.3", proc.stderr)

    def test_additive_changes_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / SNAPSHOT_REL
            snapshot = load_json(path)
            snapshot["mobile_ffi"]["functions"].append("new_public_function")
            snapshot["c_abi"]["symbols"].append("aether_new_symbol")
            snapshot["protocol"]["feature_flags"]["NEW_FEATURE_FLAG"] = 1 << 30
            snapshot["protocol"]["control_message_variants_ordered"].append("NewVariant")
            snapshot["protocol"]["control_message_wire_kind_ids"]["NewVariant"] = "0x2A"
            write_json(path, snapshot)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_tampered_baseline_provenance_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            path = root / BASELINE_REL
            baseline = load_json(path)
            baseline["snapshot"]["protocol"]["alpn"]["ALPN_AETHER_V2"] = "aether-desk/9"
            write_json(path, baseline)
            proc = run_verifier(root)
            self.assertEqual(proc.returncode, 1)
            self.assertIn(
                "baseline.provenance.snapshotCanonicalSha256 does not match baseline.snapshot content",
                proc.stderr,
            )


if __name__ == "__main__":
    unittest.main()
