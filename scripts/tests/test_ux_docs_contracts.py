"""Deterministic positive and drift-failure tests for scripts/verify-ux-docs.mjs preview aspect."""

from __future__ import annotations

import pathlib
import shutil
import subprocess
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
NODE = shutil.which("node")

FIXTURE_FILES = (
    "scripts/verify-ux-docs.mjs",
    "package.json",
    "docs/USER_PATHS.md",
    "docs/SDK_CONTRACT_SUMMARY.md",
    "docs/CROSS_PLATFORM_SDK.md",
    "docs/pico-spatial-sdk-contract.md",
    "design/DESIGN.md",
    "design/INTERACTION_DESIGN_SYSTEM.md",
    "design/tokens.css",
    "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md",
    "packages/tokens/src/index.ts",
    "packages/ui-shared/src/layout-spec.ts",
    "packages/ui-shared/src/recipes.ts",
    "packages/ui-shared/src/ai-native.ts",
    "packages/contracts/src/config.ts",
    "packages/contracts/src/runtime.ts",
    "packages/contracts/src/agent-hub.ts",
    "apps/android/app/src/main/java/com/aetherdesk/MainActivity.kt",
    "apps/ios/AetherDesk/AetherDeskApp.swift",
    "apps/desktop-tauri/src/main.rs",
    "apps/web-desktop/src/components/SidebarNav.tsx",
    "apps/android/aether-client-sdk/build.gradle.kts",
    "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherMultiWindowClient.kt",
    "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherStreamSlot.kt",
    "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherClientModels.kt",
    "sdk/python/aether-client/pyproject.toml",
    "sdk/python/aether-client/src/aether_client/client.py",
    "sdk/python/aether-client/src/aether_client/models.py",
    "sdk/js/aether-agent-sdk/package.json",
    "sdk/js/aether-agent-sdk/package-lock.json",
    "sdk/js/aether-agent-sdk/src/mcp.ts",
    "sdk/js/aether-agent-sdk/src/client.ts",
    "sdk/apple/AetherClientSDK/Package.swift",
    "sdk/apple/AetherClientSDK/Sources/AetherClientSDK/AetherStreamSlot.swift",
    "sdk/apple/AetherClientSDK/Sources/AetherClientSDK/AetherClientModels.swift",
    "sdk/c/include/aether_client.h",
    "scripts/android-build-sdk.ps1",
)


def make_fixture(tmp: pathlib.Path) -> pathlib.Path:
    for rel in FIXTURE_FILES:
        src = REPO_ROOT / rel
        dst = tmp / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
    return tmp


def run_verifier(script: pathlib.Path) -> subprocess.CompletedProcess[str]:
    if NODE is None:
        raise RuntimeError("node executable not found on PATH")
    return subprocess.run(
        [NODE, str(script)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )


class UxDocsPreviewAspectGateTests(unittest.TestCase):
    def test_repo_docs_pass_without_16_10_warning(self) -> None:
        proc = run_verifier(REPO_ROOT / "scripts/verify-ux-docs.mjs")
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        combined = proc.stdout + proc.stderr
        self.assertIn("previewAspectRatio 16 / 9.5", proc.stdout)
        self.assertNotIn("16:10", combined)

    def test_design_doc_and_mirror_use_token_ratio(self) -> None:
        design = (REPO_ROOT / "design/DESIGN.md").read_text(encoding="utf-8")
        mirror = (
            REPO_ROOT / "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md"
        ).read_text(encoding="utf-8")
        self.assertNotIn("16:10", design)
        self.assertIn("16 / 9.5", design)
        self.assertEqual(design, mirror)
        interaction = (REPO_ROOT / "design/INTERACTION_DESIGN_SYSTEM.md").read_text(
            encoding="utf-8"
        )
        self.assertIn("历史冲突（已解决）", interaction)

    def test_fixture_copy_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            proc = run_verifier(root / "scripts/verify-ux-docs.mjs")
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)

    def test_design_regression_to_16_10_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            for rel in (
                "design/DESIGN.md",
                "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md",
            ):
                path = root / rel
                path.write_text(
                    path.read_text(encoding="utf-8").replace("16 / 9.5", "16:10"),
                    encoding="utf-8",
                )
            proc = run_verifier(root / "scripts/verify-ux-docs.mjs")
            self.assertEqual(proc.returncode, 1)
            self.assertIn("still says 16:10", proc.stderr)

    def test_mirror_drift_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            mirror = root / "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md"
            mirror.write_text(
                mirror.read_text(encoding="utf-8") + "\n<!-- mirror drift -->\n",
                encoding="utf-8",
            )
            proc = run_verifier(root / "scripts/verify-ux-docs.mjs")
            self.assertEqual(proc.returncode, 1)
            self.assertIn("have drifted apart", proc.stderr)

    def test_missing_ratio_mention_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = make_fixture(pathlib.Path(tmp))
            for rel in (
                "design/DESIGN.md",
                "design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md",
            ):
                path = root / rel
                path.write_text(
                    path.read_text(encoding="utf-8").replace("16 / 9.5", "16:9"),
                    encoding="utf-8",
                )
            proc = run_verifier(root / "scripts/verify-ux-docs.mjs")
            self.assertEqual(proc.returncode, 1)
            self.assertIn("must document executable LAYOUT_TOKENS.previewAspectRatio 16 / 9.5", proc.stderr)


if __name__ == "__main__":
    unittest.main()
