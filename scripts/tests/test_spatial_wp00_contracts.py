"""Deterministic checks for Spatial WP-00 v2 decision freeze.

These tests lock the facts recorded in docs/SPATIAL_WP00_DECISIONS_V2.md
against the current source tree. They intentionally fail if a later code
change turns a documented gap (for example, HITL T+1 "planned" status or
the cross-platform Orb exclusion gaps) into a false claim.
"""

from __future__ import annotations

import hashlib
import json
import re
import subprocess
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
DOC = ROOT / "docs" / "SPATIAL_WP00_DECISIONS_V2.md"
TOKENS = ROOT / "design" / "design-tokens.json"
TOKENS_CSS = ROOT / "design" / "tokens.css"
TOKENS_TS = ROOT / "packages" / "tokens" / "src" / "index.ts"
SDK_SNAPSHOT = ROOT / "contracts" / "sdk-contract-snapshot.json"
DESIGN_LOCK = ROOT / "contracts" / "design-system.lock.json"
HITL_T0 = ROOT / "docs" / "HITL_CONTRACT_T0.md"
WINDOWS_HOST = ROOT / "crates" / "aether-platform" / "src" / "windows_host.rs"
LINUX_PLATFORM = ROOT / "crates" / "aether-platform" / "src" / "linux.rs"
MACOS_PLATFORM = ROOT / "crates" / "aether-platform" / "src" / "macos.rs"
PRIVACY = ROOT / "crates" / "aether-platform" / "src" / "privacy.rs"
ANDROID_A11Y = (
    ROOT
    / "apps"
    / "android"
    / "app"
    / "src"
    / "main"
    / "java"
    / "com"
    / "aetherdesk"
    / "host"
    / "AetherAccessibilityService.kt"
)
ANDROID_ORB = (
    ROOT
    / "apps"
    / "android"
    / "app"
    / "src"
    / "main"
    / "java"
    / "com"
    / "aetherdesk"
    / "ui"
    / "QrAndBrandComponents.kt"
)
WEB_SRC = ROOT / "apps" / "web-desktop" / "src"
AGENT_HUB_FFI = (
    ROOT / "crates" / "aether-mobile-ffi" / "src" / "agent_hub_ffi.rs"
)
AUDIT_RS = ROOT / "crates" / "aether-core" / "src" / "audit.rs"
AGENT_HUB_MOD = ROOT / "crates" / "aether-core" / "src" / "agent_hub" / "mod.rs"
APPROVAL_RS = ROOT / "crates" / "aether-core" / "src" / "agent_hub" / "approval.rs"
PROTOCOL_LIB = ROOT / "crates" / "aether-protocol" / "src" / "lib.rs"
PROTOCOL_TUNNEL = ROOT / "crates" / "aether-protocol" / "src" / "tunnel.rs"
PROTOCOL_WIRE = ROOT / "crates" / "aether-protocol" / "src" / "wire.rs"
PROTOCOL_CONTROL = ROOT / "crates" / "aether-protocol" / "src" / "control.rs"
NEGOTIATION = ROOT / "crates" / "aether-core" / "src" / "negotiation.rs"
A2A_RS = ROOT / "crates" / "aether-core" / "src" / "agent_hub" / "a2a.rs"
TTF_PATHS = [
    ROOT / "apps" / "android" / "app" / "src" / "main" / "res" / "font" / "phosphor.ttf",
    ROOT / "apps" / "ios" / "AetherDesk" / "Resources" / "Phosphor.ttf",
]
THIRD_PARTY = ROOT / "THIRD_PARTY_NOTICES.txt"
EXPECTED_PHOSPHOR_SHA256 = (
    "06b91e022b7ee899a63efced879392a74f0bacbda54e4467e9f663220d173a10"
)


def read_text(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def read_json(path: Path) -> object:
    return json.loads(read_text(path))


def git(*args: str) -> str:
    return subprocess.check_output(
        ["git", *args],
        cwd=ROOT,
        text=True,
        encoding="utf-8",
    )


class SpatialWp00DecisionFreezeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.doc = read_text(DOC)
        cls.tokens = read_json(TOKENS)
        cls.snapshot = read_json(SDK_SNAPSHOT)
        cls.design_lock = read_json(DESIGN_LOCK)

    def test_document_has_eight_numbered_decisions_and_freeze_language(self) -> None:
        self.assertTrue(DOC.is_file())
        for number in range(1, 9):
            self.assertRegex(self.doc, rf"(?m)^## {number}\. ")
        for phrase in (
            "旧 6 主题别名映射",
            "PICO 12.5sp",
            "4dp 栅格",
            "Phosphor Regular v2.1.1",
            "Host Safety Orb",
            "HITL T+1",
            "SDK 能力协商与升级窗口",
            "AAR 提供顺序",
        ):
            self.assertIn(phrase, self.doc)
        self.assertIn("不得编造", self.doc)
        self.assertIn("planned_not_implemented", self.doc)
        self.assertIn("不得冒充 T+1 AAR", self.doc)
        self.assertIn("feat/wp00-freeze", self.doc)
        self.assertNotIn("5102a/wp00-freeze", self.doc)

    def test_legacy_alias_is_only_confirmed_alias_and_six_names_are_not_invented(self) -> None:
        meta = self.tokens["meta"]
        self.assertEqual(meta["legacyAlias"], "aetherdesk-fusion-spatial-bento")
        lock_meta = self.design_lock["meta"]
        self.assertEqual(
            lock_meta["legacyAlias"], "aetherdesk-fusion-spatial-bento"
        )
        self.assertIn(
            'legacyAlias: "aetherdesk-fusion-spatial-bento"',
            read_text(TOKENS_TS),
        )
        self.assertIn("旧 6 主题别名兼容映射", self.doc)
        self.assertIn("精确名单", self.doc)
        # The six-name mapping must not be presented as already frozen/implemented.
        self.assertIn("不宣称“旧 6 主题已全部兼容”", self.doc)

    def test_typography_has_11_5_and_11_but_no_global_12_5_or_pico_platform(self) -> None:
        typography = self.tokens["meta"]["typography"]["scale"]
        self.assertEqual(typography["caption"]["size"], 11.5)
        self.assertEqual(typography["telemetryMono"]["size"], 11)
        control = self.tokens["meta"]["controlScale"]
        self.assertEqual(control["xs"]["fontSize"], 11)
        self.assertNotIn("12.5", json.dumps(self.tokens))
        platforms = self.tokens["meta"]["platforms"]
        self.assertNotIn("pico", platforms)
        css = read_text(TOKENS_CSS)
        self.assertIn("--text-xs: 11px", css)
        self.assertNotIn("--text-base: 12.5px", css)
        design_lines = read_text(TOKENS).splitlines()
        css_lines = css.splitlines()
        self.assertEqual(design_lines[49].strip(), '"controlScale": {')
        self.assertEqual(design_lines[82].strip(), '},')
        self.assertEqual(design_lines[153].strip(), '"platforms": [')
        self.assertEqual(design_lines[160].strip(), '],')
        self.assertEqual(css_lines[63].strip(), "--text-xs: 11px;")
        self.assertEqual(css_lines[66].strip(), "--text-lg: 14px;")
        for citation in (
            "`design/design-tokens.json:50-83`",
            "`design/design-tokens.json:154-161`",
            "`design/tokens.css:64-67`",
        ):
            self.assertIn(citation, self.doc)
        for stale in (
            "`design/design-tokens.json:58-80`",
            "`design/design-tokens.json:166-173`",
            "CSS 桥（`design/tokens.css:77-84`）",
        ):
            self.assertNotIn(stale, self.doc)
        self.assertIn("12.5sp", self.doc)
        self.assertIn("平台显式覆盖", self.doc)
        ts = read_text(TOKENS_TS)
        self.assertIn('export type ThemeMode = "system" | "dark" | "light";', ts)

    def test_4dp_grid_allows_documented_optical_exceptions(self) -> None:
        css = read_text(TOKENS_CSS)
        spacing = re.findall(r"--space-\d+:\s*(\d+)px", css)
        self.assertEqual([int(x) for x in spacing], [4, 8, 12, 16, 20, 24, 32, 48])
        self.assertTrue(all(int(x) % 4 == 0 for x in spacing))
        self.assertIn("--gap-inline: 6px", css)
        self.assertIn("--pad-card-sm: 14px", css)
        self.assertIn("--pad-card-lg: 18px", css)
        design_lines = read_text(TOKENS).splitlines()
        css_lines = css.splitlines()
        self.assertEqual(design_lines[83].strip(), '"spacing": {')
        self.assertEqual(design_lines[91].strip(), '},')
        self.assertEqual(design_lines[92].strip(), '"radii": {')
        self.assertEqual(design_lines[97].strip(), '},')
        self.assertEqual(css_lines[76].strip(), "--space-1: 4px;")
        self.assertEqual(css_lines[83].strip(), "--space-12: 48px;")
        self.assertEqual(css_lines[84].strip(), "--gap-inline: 6px;")
        self.assertEqual(css_lines[90].strip(), "--gap-section: 18px;")
        self.assertEqual(css_lines[93].strip(), "--ctrl-h-xs: 22px;")
        self.assertEqual(css_lines[106].strip(), "--radius-pill: 9999px;")
        for citation in (
            "`design/design-tokens.json:50-98`",
            "`design/tokens.css:77-84`",
            "`design/tokens.css:85-91`",
            "`design/tokens.css:94-107`",
        ):
            self.assertIn(citation, self.doc)
        for stale in (
            "`design/design-tokens.json:49-96`",
            "`design/tokens.css:90-96`",
            "`design/tokens.css:96-104`",
            "`design/tokens.css:101-116`",
        ):
            self.assertNotIn(stale, self.doc)
        self.assertIn("光学间距", self.doc)
        self.assertIn("显式例外", self.doc)

    def test_phosphor_mobile_fonts_and_desktop_icons(self) -> None:
        hashes = []
        for path in TTF_PATHS:
            self.assertTrue(path.is_file(), str(path))
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            self.assertEqual(len(path.read_bytes()), 488636)
            hashes.append(digest)
        self.assertEqual(hashes, [EXPECTED_PHOSPHOR_SHA256] * 2)
        self.assertIn('@phosphor-icons/react', read_text(WEB_SRC / 'components' / 'SidebarNav.tsx'))
        notices = read_text(THIRD_PARTY)
        self.assertIn("Phosphor Icons Regular v2.1.1", notices)
        self.assertIn("MIT License", notices)
        self.assertIn(EXPECTED_PHOSPHOR_SHA256, self.doc)
        self.assertIn("没有已证实的自动离线图标生成脚本", self.doc)

    def test_desktop_and_android_input_isolation_and_platform_orb_gaps(self) -> None:
        privacy = read_text(PRIVACY)
        self.assertIn("pub fn point_in_local_safety_orb", privacy)
        self.assertIn("LLKHF_INJECTED", privacy)
        self.assertIn("trigger_emergency_unlock", privacy)
        windows = read_text(WINDOWS_HOST)
        pointer_start = windows.index("fn inject_pointer")
        button_start = windows.index("ReliableInputEvent::MouseButton", pointer_start)
        wheel_start = windows.index("ReliableInputEvent::MouseWheel", button_start)
        next_arm = windows.index("ReliableInputEvent::Key", wheel_start)
        self.assertIn("point_in_local_safety_orb", windows[pointer_start:button_start])
        self.assertIn("point_in_local_safety_orb", windows[button_start:wheel_start])
        self.assertNotIn(
            "point_in_local_safety_orb", windows[wheel_start:next_arm]
        )
        linux = read_text(LINUX_PLATFORM)
        macos = read_text(MACOS_PLATFORM)
        self.assertIn("impl InputInjector for LinuxInputInjector", linux)
        self.assertIn("impl InputInjector for MacInputInjector", macos)
        self.assertNotIn("point_in_local_safety_orb", linux)
        self.assertNotIn("point_in_local_safety_orb", macos)
        self.assertIn("Windows `MouseWheel`", self.doc)
        self.assertIn("LinuxInputInjector", self.doc)
        self.assertIn("MacInputInjector", self.doc)
        self.assertIn("`crates/aether-platform/src/linux.rs:132-264`", self.doc)
        self.assertIn("`crates/aether-platform/src/macos.rs:665-729`", self.doc)
        self.assertIn("未调用 `point_in_local_safety_orb`", self.doc)
        self.assertIn("桌面三端 Orb 输入隔离未完成", self.doc)
        self.assertNotIn("一个 Windows 鼠标滚轮拦截残余缺口", self.doc)
        android_a11y = read_text(ANDROID_A11Y)
        self.assertIn("safetyOrbExclusionRect", android_a11y)
        self.assertIn("dispatchGesture", android_a11y)
        android_orb = read_text(ANDROID_ORB)
        self.assertIn("HostSafetyOrbOverlay", android_orb)
        self.assertIn("boundsInWindow", android_orb)
        overlay = read_text(WEB_SRC / "components" / "TelemetryOverlay.tsx")
        self.assertIn("telemetryOverlay()", overlay)
        recipe = read_text(ROOT / "packages/ui-shared/src/recipes.ts")
        style = recipe.split("export const telemetryOverlay = tv({", 1)[1].split("});", 1)[0]
        self.assertIn("pointer-events-none", style)
        self.assertIn("OS 级自动化", self.doc)
        self.assertIn("AAP", self.doc)

    def test_hitl_t2_ffi_v2_implemented_while_preserving_v1(self) -> None:
        reservations = self.snapshot["planned_reservations"]
        self.assertEqual(reservations["status"], "planned_not_implemented")
        self.assertEqual(set(reservations["tunnel_stream_kinds"]), {"0x1B", "0x1C", "0x1D"})
        self.assertEqual(
            set(reservations["canonical_jsonrpc_error_codes"]),
            {"-32005", "-32006", "-32007", "-32008", "-32009", "-32010", "-32011"},
        )
        tunnel = read_text(PROTOCOL_TUNNEL)
        self.assertIn("AgentArtifactFetch = 0x1A", tunnel)
        self.assertIn("ApprovalRequest = 0x1B", tunnel)
        self.assertIn("ApprovalDecision = 0x1C", tunnel)
        self.assertIn("ApprovalStatus = 0x1D", tunnel)
        approval = read_text(APPROVAL_RS)
        self.assertIn("pub struct ApprovalGate", approval)
        ffi = read_text(AGENT_HUB_FFI)
        self.assertIn("fn on_agent_rpc(", ffi)
        self.assertIn("fn on_agent_rpc_v2(", ffi)
        self.assertIn("fn on_approval_required(", ffi)
        self.assertIn("fn on_cancel_rpc(", ffi)
        self.assertIn("aether-mobile-rt", ffi)
        self.assertIn("AuditLogger::new", ffi)
        self.assertIn("auto_approve: false", ffi)
        self.assertNotIn("auto_approve: true", ffi)
        self.assertIn("audit_logger", read_text(AGENT_HUB_MOD))
        audit = read_text(AUDIT_RS)
        self.assertIn("prev_hash", audit)
        self.assertIn("manifest.json", audit)
        self.assertIn("canonical_args_sha256", audit)
        self.assertIn("spawn_blocking", ffi)
        self.assertIn("-32010", ffi)
        self.assertIn("-32008", ffi)
        hitl = read_text(HITL_T0)
        for phrase in (
            "120s",
            "60s",
            "grant_ttl_ms = 15000",
            "MAX_PENDING_APPROVALS = 8",
            "approve_once",
            "canonical_args_sha256",
            "4 MiB",
            "-32008",
            "-32011",
        ):
            self.assertIn(phrase, hitl)
        self.assertIn("T+1", self.doc)
        self.assertIn("T+2", self.doc)

    def test_alpn_a2a_and_n_minus_one_rules_match_source(self) -> None:
        protocol = read_text(PROTOCOL_LIB)
        for needle in (
            'ALPN_AETHER_V1: &[u8] = b"aether-desk/1"',
            'ALPN_AETHER_V2: &[u8] = b"aether-desk/2"',
            'ALPN_AETHER_TUNNEL_V1: &[u8] = b"aether-tunnel/1"',
            "PROTOCOL_VERSION_MIN: u16 = 1",
            "PROTOCOL_VERSION_MAX: u16 = 2",
            "PROTOCOL_VERSION: u16 = PROTOCOL_VERSION_MAX",
        ):
            self.assertIn(needle, protocol)
        wire = read_text(PROTOCOL_WIRE)
        self.assertIn("CONTROL_ENVELOPE_MAGIC: [u8; 2] = [0xAE, 0x01]", wire)
        self.assertIn("ENVELOPE_FLAG_CRITICAL: u8 = 0x01", wire)
        self.assertIn("UnsupportedCriticalControlMessage", wire)
        self.assertIn("SkippedUnknown", wire)
        control = read_text(PROTOCOL_CONTROL)
        self.assertIn("LEGACY_V1_SAFE_MASK", control)
        self.assertIn("CURRENT_SUPPORTED", control)
        negotiation = read_text(NEGOTIATION)
        self.assertIn("pub fn negotiate_protocol_range", negotiation)
        a2a = read_text(A2A_RS)
        self.assertIn(
            'AETHER_A2A_EXT_URI: &str = "urn:aetherdesk:a2a:ext:v1"', a2a
        )
        self.assertIn('A2A_PROTOCOL_VERSION: &str = "0.3.0"', a2a)
        self.assertIn("required: false", a2a)
        self.assertIn("v3", self.doc)
        self.assertIn("N-1", self.doc)

    def test_pr63_merged_but_official_084_tag_is_not_pr63(self) -> None:
        pr63 = git("log", "-1", "--format=%H %s", "7fdbe5a").strip()
        self.assertIn("7fdbe5a9ab04af64ac2bbe68b7f267410db76c21", pr63)
        self.assertIn("(#63)", pr63)
        sdk084 = git("rev-list", "-n", "1", "sdk-v0.8.4").strip()
        v084 = git("rev-list", "-n", "1", "v0.8.4").strip()
        self.assertEqual(sdk084, "8393dbb6f35efb5f6af06cc5bd245b595ea975ed")
        self.assertEqual(v084, sdk084)
        self.assertNotEqual(sdk084, "7fdbe5a9ab04af64ac2bbe68b7f267410db76c21")
        self.assertIn("sdk-v0.8.4-canary.26", self.doc)
        self.assertIn(
            "不得把 `sdk-v0.8.4` 或未含新契约的 AAR 标为 T+1 AAR", self.doc
        )


if __name__ == "__main__":
    unittest.main()
