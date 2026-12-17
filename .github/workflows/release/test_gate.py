"""Offline release fixtures. No signing keys, network or platform credentials."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import gate

TAG = "v1.2.3"
COMMIT = "1" * 40
PIN = "a" * 64
REPORT = f"Signer #1 certificate SHA-256 digest: {PIN}\n"
PACKAGE = "package: name='com.aetherdesk' versionCode='123' versionName='1.2.3'\n"


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        old = Path.cwd()
        self.addCleanup(os.chdir, old)
        os.chdir(work.name)
        env = patch.dict(os.environ, ANDROID_HOME="sdk", ANDROID_PREVIOUS_VERSION_CODE="0", ANDROID_CERT_SHA256=PIN,
                         SOURCE_DATE="2026-01-01T00:00:00Z")
        env.start()
        self.addCleanup(env.stop)
        gradle = Path("apps/android/app/build.gradle.kts")
        gradle.parent.mkdir(parents=True)
        gradle.write_text('versionCode = 123\nversionName = "1.2.3"\n')
        rn_app = Path("apps/mobile-rn/app.json")
        rn_app.parent.mkdir(parents=True)
        rn_app.write_text(json.dumps({"expo": {"version": "1.2.3", "android": {"versionCode": 123}}}))
        for name in gate.LICENSES:
            Path(name).write_text("notice")
        self.root = Path("incoming")
        self.out = Path("assets")
        for target in gate.DESKTOP:
            self.add_target(target)

    def add_target(self, target):
        folder = self.root / f"aether-desk-{target}"
        folder.mkdir(parents=True)
        base = f"AetherDesk-{TAG}-{target}"
        names = [base + "-third-party-notices.txt"]
        names.append(base + (".apk" if target == "android-arm64" else ".tar.gz"))
        if target.startswith("windows"):
            names.append(base + "-setup.exe")
        if target.startswith("macos"):
            names.append(base + ".dmg")
        sums = {}
        for name in names:
            (folder / name).write_bytes(name.encode())
            sums[name] = hashlib.sha256(name.encode()).hexdigest()
        receipt = {"tag": TAG, "commit": COMMIT, "target": target, "sha256": sums}
        (folder / "receipt.json").write_text(json.dumps(receipt))
        return folder

    def assemble(self, android=False):
        gate.assemble(self.root, self.out, TAG, COMMIT, "owner/repo", android)
        return json.loads((self.out / "latest.json").read_text())["assets"]

    def test_desktop_independent_and_no_overwrite(self):
        before = self.assemble()
        self.assertEqual(set(before), {"windows-x86_64", "macos-arm64", "macos-x86_64", "linux-x86_64"})
        for path in self.out.iterdir():
            if path.name != "SHA256SUMS.txt":
                self.assertIn(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n",
                              (self.out / "SHA256SUMS.txt").read_text())
        with self.assertRaises(FileExistsError):
            self.assemble()
        self.out = Path("combined")
        self.add_target("android-arm64")
        with patch("subprocess.check_output", side_effect=[REPORT, PACKAGE]), patch("subprocess.run"):
            after = self.assemble(True)
        self.assertIn("android-arm64", after)
        del after["android-arm64"]
        self.assertEqual(before, after)

    def test_stable_tags_and_increasing_android_codes(self):
        with self.assertRaisesRegex(ValueError, "invalid tag"):
            gate.check_source("v1.2.3-rc1", COMMIT)
        self.assertEqual(gate.check_android_version(TAG), "123")
        with self.assertRaisesRegex(ValueError, "versionName"):
            gate.check_android_version("v1.2.4")
        for previous in ("", "123", "124"):
            with patch.dict(os.environ, ANDROID_PREVIOUS_VERSION_CODE=previous):
                with self.assertRaises(ValueError):
                    gate.check_android_version(TAG)
        Path("apps/mobile-rn/app.json").write_text(
            json.dumps({"expo": {"version": "1.2.3", "android": {"versionCode": 999}}})
        )
        with self.assertRaisesRegex(ValueError, "Mobile RN app.json"):
            gate.check_android_version(TAG)

    def test_missing_secrets(self):
        config = dict(ANDROID_CERT_SHA256=PIN, ANDROID_KEYSTORE_BASE64="fixture",
                      ANDROID_KEYSTORE_PASSWORD="fixture", ANDROID_KEY_ALIAS="fixture",
                      ANDROID_KEY_PASSWORD="fixture")
        for key in config:
            with self.subTest(key=key), patch.dict(os.environ, {**config, key: ""}):
                with self.assertRaises(ValueError):
                    gate.signing_config()

    def test_invalid_android_never_enters_manifest(self):
        self.add_target("android-arm64")
        for i, results in enumerate([
            [subprocess.CalledProcessError(1, "apksigner")],
            [""], [REPORT.replace(PIN, "b" * 64)], [REPORT * 2],
            [REPORT, PACKAGE.replace("1.2.3", "1.2.4")],
            [REPORT, PACKAGE.replace("123", "124")],
            [REPORT, PACKAGE.replace("com.aetherdesk", "example.other")],
            [REPORT, PACKAGE + "application-debuggable\n"],
        ]):
            self.out = Path(f"bad-{i}")
            with self.subTest(case=i), patch("subprocess.check_output", side_effect=results):
                with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                    self.assemble(True)
                self.assertFalse((self.out / "latest.json").exists())

    def test_digest_and_source_binding(self):
        path = next(self.root.glob("*/receipt.json"))
        original = json.loads(path.read_text())
        for key, value in [("tag", "v9.9.9"), ("commit", "2" * 40), ("sha256", {})]:
            self.out = Path(key)
            path.write_text(json.dumps({**original, key: value}))
            with self.assertRaisesRegex(ValueError, "mismatch"):
                self.assemble()
            self.assertFalse((self.out / "latest.json").exists())
        path.write_text(json.dumps(original))
        next(path.parent.glob("*.tar.gz")).write_bytes(b"changed")
        self.out = Path("tampered")
        with self.assertRaisesRegex(ValueError, "mismatch"):
            self.assemble()

    def test_missing_platform(self):
        with self.assertRaisesRegex(ValueError, "missing"):
            self.assemble(True)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
