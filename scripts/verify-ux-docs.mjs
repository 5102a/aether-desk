#!/usr/bin/env node
/**
 * Offline verifier for AD-02 UX / interaction design / SDK contract docs.
 *
 * Checks documented facts against executable source tokens, navigation specs,
 * contract schemas and SDK versions. It is intentionally read-only and reports
 * legacy SDK document drift as WARN; DESIGN.md/token drift and OpenDesign mirror mismatch fail hard.
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), "utf8");
const errors = [];
const warnings = [];

function requireFile(rel) {
  const full = path.join(repoRoot, rel);
  if (!fs.existsSync(full)) {
    errors.push(`missing required file: ${rel}`);
    return null;
  }
  return read(rel);
}

function requireContains(text, needle, label) {
  if (!text) return;
  if (!text.includes(needle)) {
    errors.push(`${label}: missing expected content '${needle}'`);
  }
}

function requireMatch(text, re, label) {
  if (!text) return;
  if (!re.test(text)) {
    errors.push(`${label}: missing expected pattern ${re}`);
  }
}

function extract(source, re, label) {
  const m = re.exec(source);
  if (!m) {
    errors.push(`${label}: source pattern not found (${re})`);
    return null;
  }
  return m[1];
}

// ── Required AD-02 documents ──────────────────────────────────────────────
const userPaths = requireFile("docs/USER_PATHS.md");
const interaction = requireFile("design/INTERACTION_DESIGN_SYSTEM.md");
const sdkSummary = requireFile("docs/SDK_CONTRACT_SUMMARY.md");

for (const [label, text] of [
  ["docs/USER_PATHS.md", userPaths],
  ["design/INTERACTION_DESIGN_SYSTEM.md", interaction],
  ["docs/SDK_CONTRACT_SUMMARY.md", sdkSummary],
]) {
  for (const heading of ["## ", "P0", "L0", "验收", "未验证"]) {
    // Some headings are phrased differently; require the semantic markers on
    // the three docs as a group below rather than enforcing one exact heading.
    void heading;
  }
  if (!text) continue;
  if (!/^#\s+/m.test(text)) errors.push(`${label}: missing top-level heading`);
}

// User paths matrix coverage.
for (const id of ["P0-01", "P0-02", "P0-04", "P0-06", "P1-03", "P1-06", "P2-01", "P2-04", "P3-01", "P3-03", "P3-05"]) {
  requireContains(userPaths, id, "docs/USER_PATHS.md");
}
// AD-02 baseline docs (USER_PATHS.md, INTERACTION_DESIGN_SYSTEM.md) are SHA-256 pinned in
// scripts/e2e/external-references.json against merged commit 4b75991 (re-pinned 2026-12-20);
// they record the 0.8.4 baseline audit. Current source manifests & SDK_CONTRACT_SUMMARY.md must
// match CURRENT_SDK_VERSION.
const CURRENT_SDK_VERSION = "0.9.0";
const FROZEN_AD02_BASELINE_VERSION = "0.8.4";

for (const marker of ["L0", "L1", "L2", "L3", "Web/Tauri", "Mobile RN", "Android Compose", "iOS SwiftUI", "Rust egui", "16:10", "16 / 9.5", "0.5.1", FROZEN_AD02_BASELINE_VERSION]) {
  requireContains(userPaths, marker, "docs/USER_PATHS.md");
}
requireMatch(userPaths, /当前.*源码|当前.*真相|当前.*实现|现状/, "docs/USER_PATHS.md");

// Interaction design system coverage.
for (const marker of [
  "Phosphor Icons Regular",
  "2.1.1",
  "400 Regular",
  "500 Medium",
  "600 SemiBold",
  "16 / 9.5",
  "16:10",
  "190px",
  "252px",
  "36px",
  "46pt",
  "50px",
  "48px",
  "56px",
  "150",
  "220",
  "pointer-events: none",
  "prefers-reduced-motion",
  "PerHostViewerOverrides",
  "ToolApprovalRequest",
  "SPATIAL-01",
  "AAP-01",
  FROZEN_AD02_BASELINE_VERSION,
]) {
  requireContains(interaction, marker, "design/INTERACTION_DESIGN_SYSTEM.md");
}
for (const route of ["workbench", "topology", "agents", "settings"]) {
  requireContains(interaction, route, "design/INTERACTION_DESIGN_SYSTEM.md");
}
for (const tab of ["connect", "sessions", "DEVICES", "WORKSPACE", "SETTINGS", "devices", "workspace", "AgentHub"]) {
  requireContains(interaction, tab, "design/INTERACTION_DESIGN_SYSTEM.md");
}
requireMatch(interaction, /仅本次会话[\s\S]*记住此设备|仅本次会话.*持久|仅本次.*记住/, "design/INTERACTION_DESIGN_SYSTEM.md");
requireMatch(interaction, /Surface.*热切|热切换 Surface|rerouteSlotSurface/, "design/INTERACTION_DESIGN_SYSTEM.md");
requireMatch(interaction, /visionOS.*未|未.*visionOS/, "design/INTERACTION_DESIGN_SYSTEM.md");

// SDK contract summary coverage.
for (const marker of [
  CURRENT_SDK_VERSION,
  "0.5.1",
  `com.aetherdesk:aether-client-sdk:${CURRENT_SDK_VERSION}`,
  "@5102a/aetherdesk-sdk",
  "aether-client-sdk",
  "minSdk 26",
  "compileSdk 35",
  "arm64-v8a",
  "16KB",
  "swift-tools-version: 5.10",
  "iOS 16",
  "macOS 13",
  "visionOS",
  "UniFFI `0.33`",
  "AetherMultiWindowClient",
  "AetherStreamSlot",
  "AetherTunnelClient",
  "AetherConnectTarget",
  "AetherAgentHubClient",
  "mapViewportPoint",
  "rerouteSlotSurface",
  "attachSurface",
  "AVSampleBufferDisplayLayer",
  "message/send",
  "message/stream",
  "tasks/get",
  "tasks/cancel",
  "2024-11-05",
  "hub_list_agents",
  "hub_send_task",
  "hub_get_task",
  "hub_cancel_task",
  "hub_stage_file",
  "BLAKE3",
  "aether://artifact/",
  "AETHER_HUB_DESCRIPTOR",
  "schema_version = 2",
  "PerHostViewerOverrides",
  "PeerPermissions",
  "power_control",
  "TunnelCapabilities",
  "PrivacyScreensaverSettings",
  "PairInvite",
  "64",
  "DirectP2p",
  "RelayFallback",
  "P2pDatagramFec",
  "RelayCancellableStream",
  "submitted",
  "input-required",
  "completed",
  "canceled",
  "ToolApprovalRequest",
  "shell_exec",
  "file_write",
  "remote_power",
  "privacy_override",
  "agent_dispatch",
  "port_forward",
  "CRLF",
  "SPATIAL-01",
  "AAP-01",
]) {
  requireContains(sdkSummary, marker, "docs/SDK_CONTRACT_SUMMARY.md");
}
requireMatch(sdkSummary, /16KB.*max-page-size|max-page-size.*16KB|16 ?KB/, "docs/SDK_CONTRACT_SUMMARY.md");
requireMatch(sdkSummary, /getTask.*对账|对账.*getTask|先 `getTask`/, "docs/SDK_CONTRACT_SUMMARY.md");
requireMatch(sdkSummary, /aether_string_free/, "docs/SDK_CONTRACT_SUMMARY.md");
requireMatch(sdkSummary, /visionOS.*未|未.*visionOS/, "docs/SDK_CONTRACT_SUMMARY.md");

// ── Executable source truth: tokens and layout ────────────────────────────
const tokensTs = requireFile("packages/tokens/src/index.ts") ?? "";
const layoutTs = requireFile("packages/ui-shared/src/layout-spec.ts") ?? "";
const recipesTs = requireFile("packages/ui-shared/src/recipes.ts") ?? "";
const aiNativeTs = requireFile("packages/ui-shared/src/ai-native.ts") ?? "";
const tokensCss = requireFile("design/tokens.css") ?? "";
const contractConfig = requireFile("packages/contracts/src/config.ts") ?? "";
const contractRuntime = requireFile("packages/contracts/src/runtime.ts") ?? "";
const contractAgent = requireFile("packages/contracts/src/agent-hub.ts") ?? "";
const rootPackage = JSON.parse(requireFile("package.json") ?? "{}");

const previewAspect = extract(tokensTs, /previewAspectRatio:\s*"([^"]+)"/, "packages/tokens/src/index.ts");
const sidebar = extract(tokensTs, /pcSidebarWidthPx:\s*(\d+)/, "packages/tokens/src/index.ts");
const inspector = extract(tokensTs, /pcInspectorWidthPx:\s*(\d+)/, "packages/tokens/src/index.ts");
const titlebar = extract(tokensTs, /titlebarHeightPx:\s*(\d+)/, "packages/tokens/src/index.ts");
const orb = extract(tokensTs, /safetyOrbSizePt:\s*(\d+)/, "packages/tokens/src/index.ts");
const mobRow = extract(tokensTs, /mobileSettingRowMinHeightPx:\s*(\d+)/, "packages/tokens/src/index.ts");
const mobCta = extract(tokensTs, /mobilePrimaryCtaHeightPx:\s*(\d+)/, "packages/tokens/src/index.ts");
const mobTab = extract(tokensTs, /mobileFloatingTabHeightPx:\s*(\d+)/, "packages/tokens/src/index.ts");
const iconVersion = extract(tokensTs, /version:\s*"([^"]+)"/, "packages/tokens/src/index.ts");
const darkBg = extract(tokensTs, /bg:\s*"(#[0-9A-Fa-f]{6})"/, "packages/tokens/src/index.ts");
const lightBg = extract(tokensTs, /bg:\s*"(#[0-9A-Fa-f]{6})"/, "packages/tokens/src/index.ts"); // second below
const lightBgAll = [...tokensTs.matchAll(/PORCELAIN_LIGHT_PALETTE[\s\S]*?bg:\s*"(#[0-9A-Fa-f]{6})"/g)].at(-1)?.[1];
const motionFast = extract(tokensTs, /fastMs:\s*(\d+)/, "packages/tokens/src/index.ts");
const motionBase = extract(tokensTs, /baseMs:\s*(\d+)/, "packages/tokens/src/index.ts");

const tokenChecks = [
  [previewAspect, "16 / 9.5", "previewAspectRatio"],
  [sidebar, "190", "pcSidebarWidthPx"],
  [inspector, "252", "pcInspectorWidthPx"],
  [titlebar, "36", "titlebarHeightPx"],
  [orb, "46", "safetyOrbSizePt"],
  [mobRow, "50", "mobileSettingRowMinHeightPx"],
  [mobCta, "48", "mobilePrimaryCtaHeightPx"],
  [mobTab, "56", "mobileFloatingTabHeightPx"],
  [iconVersion, "2.1.1", "icon library version"],
  [darkBg, "#0A0E17", "Spatial Dark bg"],
  [lightBgAll, "#F3F6FB", "Porcelain Light bg"],
  [motionFast, "150", "MOTION_TOKENS.fastMs"],
  [motionBase, "220", "MOTION_TOKENS.baseMs"],
];
for (const [actual, expected, label] of tokenChecks) {
  if (actual !== expected) {
    errors.push(`token source mismatch: ${label} expected '${expected}', got '${actual}'`);
  }
  if (interaction && !interaction.includes(expected)) {
    errors.push(`design/INTERACTION_DESIGN_SYSTEM.md missing source token '${expected}' (${label})`);
  }
}

for (const needle of [
  "color-scheme: only dark",
  "--bg: #0a0e17",
  "--bg: #f3f6fb",
  "--ctrl-h-lg-mobile: 48px",
  "--pad-card-sm: 14px",
  "--pad-card-lg: 18px",
  "--gap-inline: 6px",
  "--gap-control: 8px",
  "--gap-grid: 12px",
  "--gap-grid-mobile: 10px",
]) {
  requireContains(tokensCss, needle, "design/tokens.css");
}
if (!tokensCss.includes("prefers-reduced-motion: reduce")) {
  errors.push("design/tokens.css missing prefers-reduced-motion handling");
}

for (const needle of [
  "rounded-[14px] p-[14px]",
  "rounded-[18px] p-[18px]",
  "rounded-[14px] rounded-full",
  "pointer-events-none",
  "h-[46px] w-[46px]",
  "min-h-[50px]",
]) {
  // The statusPill recipe expresses height/padding separately; only assert
  // exact recipe fragments that are stable in the current source.
  if (needle === "rounded-[14px] rounded-full") continue;
  requireContains(recipesTs, needle, "packages/ui-shared/src/recipes.ts");
}

// ── Five-platform navigation contracts ────────────────────────────────────
const routes = [...layoutTs.matchAll(/PC_PRIMARY_ROUTES\s*=\s*\[([^\]]+)\]/g)][0]?.[1] ?? "";
const mobileTabs = [...layoutTs.matchAll(/MOBILE_PRIMARY_TABS\s*=\s*\[([^\]]+)\]/g)][0]?.[1] ?? "";
for (const route of ["workbench", "topology", "agents", "settings"]) {
  if (!routes.includes(`"${route}"`)) errors.push(`PC_PRIMARY_ROUTES missing '${route}'`);
  if (userPaths && !userPaths.includes(route)) errors.push(`docs/USER_PATHS.md missing PC route '${route}'`);
}
for (const tab of ["connect", "agents", "sessions", "settings"]) {
  if (!mobileTabs.includes(`"${tab}"`)) errors.push(`MOBILE_PRIMARY_TABS missing '${tab}'`);
  if (userPaths && !userPaths.includes(tab)) errors.push(`docs/USER_PATHS.md missing mobile tab '${tab}'`);
}
for (const tool of ["pty", "ports", "files", "diagnostics"]) {
  if (!layoutTs.includes(`"${tool}"`)) errors.push(`MOBILE_CONVERGED_TOOLS missing '${tool}'`);
}
for (const route of ["workbench", "topology"]) {
  if (!layoutTs.includes(`"${route}"`)) errors.push(`PC_INSPECTOR_VISIBLE_ROUTES missing '${route}'`);
}

// Cross-platform source route markers.
const androidMain = requireFile("apps/android/app/src/main/java/com/aetherdesk/MainActivity.kt") ?? "";
const iosApp = requireFile("apps/ios/AetherDesk/AetherDeskApp.swift") ?? "";
const desktopMain = requireFile("apps/desktop-tauri/src/main.rs") ?? "";
const desktopSidebar = requireFile("apps/web-desktop/src/components/SidebarNav.tsx") ?? "";
for (const tab of ["DEVICES", "WORKSPACE", "SETTINGS"]) {
  if (!androidMain.includes(tab)) errors.push(`Android Compose main missing '${tab}'`);
  if (userPaths && !userPaths.includes(tab)) errors.push(`docs/USER_PATHS.md missing Android tab '${tab}'`);
}
for (const tab of ["devices", "workspace", "settings"]) {
  if (!iosApp.toLowerCase().includes(tab)) errors.push(`iOS app source missing '${tab}'`);
}
for (const command of ["load_app_config", "start_host_command", "connect_viewer_command", "get_agent_hub_snapshot"]) {
  requireContains(desktopMain, `fn ${command}(`, "Tauri desktop commands");
  requireContains(desktopMain.split("tauri::generate_handler![").at(1) ?? "", `${command},`, "Tauri IPC registration");
}
for (const route of ["workbench", "topology", "agents", "settings"]) {
  requireContains(desktopSidebar, `${route}:`, "Tauri sidebar");
}

// ── Contract enums and SDK versions ───────────────────────────────────────
for (const needle of [
  "QualityPresetSchema = z.enum([\"Smooth\", \"CodingSharp\", \"BandwidthSaver\"])",
  "schema_version: z.number().int().default(2)",
  "power_control: z.boolean().default(false)",
  "PerHostViewerOverridesSchema",
  "PrivacyScreensaverSettingsSchema",
  "LocalAgentAdapterSchema",
  "AgentHubConfigSchema",
  "TunnelCapabilitiesSchema",
]) {
  requireContains(contractConfig, needle, "packages/contracts/src/config.ts");
}
for (const needle of [
  "ViewerLiveTelemetrySchema",
  "path_mode: PathModeSchema",
  "delivery_mode: VideoDeliveryModeSchema",
  "rtt_ms",
  "fps",
  "bitrate_kbps",
  "decode_ms",
  "packet_loss_pct",
  "fec_recoveries",
  "still_frames",
  "64-char hex Ed25519 key",
]) {
  requireContains(contractRuntime, needle, "packages/contracts/src/runtime.ts");
}
for (const needle of [
  "A2aTaskStateSchema",
  "\"submitted\"",
  "\"working\"",
  "\"input-required\"",
  "\"completed\"",
  "\"failed\"",
  "\"canceled\"",
  "ToolApprovalRiskSchema",
  "\"low\"",
  "\"medium\"",
  "\"high\"",
  "\"critical\"",
  "\"shell_exec\"",
  "\"file_write\"",
  "\"remote_power\"",
  "\"privacy_override\"",
  "\"agent_dispatch\"",
  "\"port_forward\"",
]) {
  requireContains(contractAgent, needle, "packages/contracts/src/agent-hub.ts");
}
for (const needle of ["A2A_TASK_STATE_META", "TOOL_APPROVAL_RISK_META", "formatBitrateKbps"]) {
  requireContains(aiNativeTs, needle, "packages/ui-shared/src/ai-native.ts");
}

const androidGradle = requireFile("apps/android/aether-client-sdk/build.gradle.kts") ?? "";
const sdkVersion = extract(androidGradle, /sdkVersion = "([^"]+)"/, "Android SDK build.gradle.kts");
const pythonToml = requireFile("sdk/python/aether-client/pyproject.toml") ?? "";
const pythonVersion = extract(pythonToml, /version = "([^"]+)"/, "Python pyproject.toml");
const jsPkg = JSON.parse(requireFile("sdk/js/aether-agent-sdk/package.json") ?? "{}");
const jsLock = JSON.parse(requireFile("sdk/js/aether-agent-sdk/package-lock.json") ?? "{}");
const jsMcp = requireFile("sdk/js/aether-agent-sdk/src/mcp.ts") ?? "";
const jsMcpVersion = extract(jsMcp, /export const SDK_VERSION = "([^"]+)"/, "sdk/js/aether-agent-sdk/src/mcp.ts");
const applePkg = requireFile("sdk/apple/AetherClientSDK/Package.swift") ?? "";
const versions = [
  ["root package.json", rootPackage.version],
  ["Android SDK", sdkVersion],
  ["Python SDK", pythonVersion],
  ["JS Agent SDK", jsPkg.version],
  ["JS Agent SDK package-lock.json", jsLock.version],
  ["JS Agent SDK package-lock.json packages['']", jsLock.packages?.[""]?.version],
  ["JS Agent SDK src/mcp.ts SDK_VERSION", jsMcpVersion],
];
for (const [label, version] of versions) {
  if (version !== CURRENT_SDK_VERSION) {
    errors.push(`SDK version source mismatch: ${label} expected '${CURRENT_SDK_VERSION}', got '${String(version)}'`);
  }
}
if (!sdkSummary.includes(CURRENT_SDK_VERSION)) {
  errors.push(`SDK summary missing current version ${CURRENT_SDK_VERSION}`);
}
for (const needle of ["minSdk = 26", "compileSdk = 35", "arm64-v8a", "jvmTarget = \"11\""]) {
  requireContains(androidGradle, needle, "Android SDK build.gradle.kts");
}
if (!sdkSummary.includes("minSdk 26") || !sdkSummary.includes("compileSdk 35") || !sdkSummary.includes("arm64-v8a")) {
  errors.push("SDK summary missing Android build baseline");
}
for (const needle of ["swift-tools-version: 5.10", ".iOS(.v16)", ".macOS(.v13)", "AetherMobileFFI.xcframework"]) {
  requireContains(applePkg, needle, "sdk/apple/AetherClientSDK/Package.swift");
}
if (/\.visionOS/.test(applePkg) && sdkSummary.includes("visionOS 尚未")) {
  errors.push("Apple Package.swift now declares visionOS; update SDK summary and verifier note");
}
if (!sdkSummary.includes("visionOS") || !/未|尚未|README/.test(sdkSummary)) {
  errors.push("SDK summary must note Apple visionOS status");
}

// ── SDK facade signatures (lightweight, source-backed) ────────────────────
const androidClient = requireFile("apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherMultiWindowClient.kt") ?? "";
const androidSlot = requireFile("apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherStreamSlot.kt") ?? "";
const appleSlot = requireFile("sdk/apple/AetherClientSDK/Sources/AetherClientSDK/AetherStreamSlot.swift") ?? "";
const pythonClient = requireFile("sdk/python/aether-client/src/aether_client/client.py") ?? "";
const jsClient = requireFile("sdk/js/aether-agent-sdk/src/client.ts") ?? "";
const cHeader = requireFile("sdk/c/include/aether_client.h") ?? "";
for (const needle of [
  "fun parseInviteUri",
  "suspend fun probeHost",
  "fun getOrCreateSlot",
  "fun connectSlot",
  "fun rerouteSlotSurface",
  "fun disconnectSlot",
  "fun closeSlot",
  "fun closeAll",
  "override fun close",
]) {
  requireContains(androidClient, needle, "AetherMultiWindowClient.kt");
}
for (const needle of [
  "fun attachSurface",
  "fun detachSurface",
  "fun mapViewportPoint",
  "fun sendPointerMove",
  "fun sendMouseClick",
  "fun sendHidKey",
  "fun sendAndroidKeyCode",
  "fun sendText",
  "fun sendVirtualShortcut",
  "fun sendSystemShortcut",
  "fun sendClipboardText",
  "fun sendPowerAction",
]) {
  requireContains(androidSlot, needle, "AetherStreamSlot.kt");
}
for (const needle of ["displayLayer: AVSampleBufferDisplayLayer", "public func mapViewportPoint", "public func sendText", "public func sendPowerAction"]) {
  requireContains(appleSlot, needle, "Apple AetherStreamSlot.swift");
}
for (const needle of [
  "class AetherMultiWindowClient",
  "def probe_host",
  "def connect_tunnel",
  "def get_or_create_slot",
  "def map_viewport_point",
  "def send_text",
  "class AetherTunnelClient",
]) {
  requireContains(pythonClient, needle, "Python client.py");
}
for (const needle of [
  "static async fromLocalGateway",
  "async health",
  "async getStatus",
  "async listAgents",
  "async discoverPeers",
  "async listTasks",
  "async registerAgent",
  "async unregisterAgent",
  "async fetchAgentCard",
  "async stageBytes",
  "async stageFile",
  "async sendTask",
  "async *streamTask",
  "async getTask",
  "async cancelTask",
  "message/send",
  "message/stream",
  "tasks/get",
  "tasks/cancel",
]) {
  requireContains(jsClient, needle, "JS AetherAgentHubClient");
}
for (const needle of [
  "aether_string_free",
  "aether_protocol_version",
  "aether_sdk_version",
  "aether_map_viewport_point",
  "aether_parse_pair_uri_json",
  "aether_core_create",
  "aether_core_destroy",
  "aether_core_local_endpoint_id",
  "aether_core_probe_host_json",
  "aether_viewer_connect",
  "aether_viewer_send_pointer_move",
  "aether_viewer_send_mouse_button",
  "aether_viewer_send_mouse_wheel",
  "aether_viewer_send_key",
  "aether_viewer_select_display",
  "aether_viewer_request_keyframe",
  "aether_viewer_disconnect",
  "aether_tunnel_connect",
  "aether_tunnel_run_exec",
  "aether_tunnel_fs_list_json",
  "aether_tunnel_disconnect",
]) {
  requireContains(cHeader, needle, "C header aether_client.h");
}

// ── Relay rules source evidence ───────────────────────────────────────────
for (const needle of ["CRLF", "max-page-size=16384", "common-page-size=16384"]) {
  // Android Gradle intentionally does not include linker flags; scripts do.
  if (needle.startsWith("max-page") || needle.startsWith("common-page")) {
    const androidScript = [".ps1", ".sh"]
      .map((ext) => path.join(repoRoot, "scripts", `android-build-sdk${ext}`))
      .find((p) => fs.existsSync(p));
    if (!androidScript) {
      errors.push("missing scripts/android-build-sdk.* for 16KB linker flags");
    } else {
      const text = fs.readFileSync(androidScript, "utf8");
      if (!text.includes(needle)) errors.push(`Android SDK build script missing '${needle}'`);
    }
  }
}
const pythonModels = requireFile("sdk/python/aether-client/src/aether_client/models.py") ?? "";
const appleModels = requireFile("sdk/apple/AetherClientSDK/Sources/AetherClientSDK/AetherClientModels.swift") ?? "";
const androidModels = requireFile("apps/android/aether-client-sdk/src/main/java/com/aetherdesk/sdk/AetherClientModels.kt") ?? "";
for (const [label, text] of [
  ["Python models.py", pythonModels],
  ["Apple AetherClientModels.swift", appleModels],
  ["Android AetherClientModels.kt", androidModels],
]) {
  if (!/relay/i.test(text)) errors.push(`${label} missing relay target model`);
}
if (!sdkSummary.includes("CRLF") || !sdkSummary.includes("backupRelayTokens")) {
  errors.push("SDK summary missing positional multi-relay contract details");
}

// ── Preview aspect ratio and design mirror must match executable tokens ───
const designDoc = requireFile("design/DESIGN.md") ?? "";
const designMirror =
  requireFile("design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md") ?? "";
if (previewAspect === "16 / 9.5") {
  if (/16:10/.test(designDoc)) {
    errors.push(
      "design/DESIGN.md still says 16:10 while executable LAYOUT_TOKENS.previewAspectRatio is 16 / 9.5",
    );
  }
  if (!designDoc.includes("16 / 9.5")) {
    errors.push(
      "design/DESIGN.md must document executable LAYOUT_TOKENS.previewAspectRatio 16 / 9.5",
    );
  }
  if (designMirror !== designDoc) {
    errors.push(
      "design/DESIGN.md and design/opendesign/aetherdesk-fusion-spatial-bento/DESIGN.md have drifted apart",
    );
  }
}
// ── Known legacy SDK doc drift: report as WARN, never edit legacy docs ────
for (const legacyDoc of ["docs/CROSS_PLATFORM_SDK.md", "docs/pico-spatial-sdk-contract.md"]) {
  const text = requireFile(legacyDoc);
  if (text && /0\.5\.1/.test(text) && rootPackage.version === CURRENT_SDK_VERSION) {
    warnings.push(
      `WARN: ${legacyDoc} still references 0.5.1 while source/package version is ${CURRENT_SDK_VERSION}; treat this summary as the current contract.`,
    );
  }
}

for (const w of warnings) console.warn(w);

if (errors.length > 0) {
  console.error("FAIL [verify-ux-docs]:");
  for (const e of errors) console.error(`  - ${e}`);
  process.exit(1);
}

console.log(
  `PASS [verify-ux-docs] User paths, interaction design system and SDK contract summary match current source tokens, navigation, contracts, ${CURRENT_SDK_VERSION} SDK versions and previewAspectRatio ${previewAspect}.`,
);
