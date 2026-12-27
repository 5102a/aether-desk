import { z } from "zod";

export const QualityPresetSchema = z.enum(["Smooth", "CodingSharp", "BandwidthSaver"]);
export type QualityPreset = z.infer<typeof QualityPresetSchema>;

export const VideoCodecSchema = z.enum(["H264", "Hevc", "Av1"]);
export type VideoCodec = z.infer<typeof VideoCodecSchema>;

export const ChromaSubsamplingSchema = z.enum(["Yuv420", "Yuv444"]);
export type ChromaSubsampling = z.infer<typeof ChromaSubsamplingSchema>;

export const BitDepthSchema = z.enum(["Bit8", "Bit10"]);
export type BitDepth = z.infer<typeof BitDepthSchema>;

export const VideoDeliveryModeSchema = z.enum(["P2pDatagramFec", "RelayCancellableStream"]);
export type VideoDeliveryMode = z.infer<typeof VideoDeliveryModeSchema>;

export const PathModeSchema = z.enum(["DirectP2p", "RelayFallback"]);
export type PathMode = z.infer<typeof PathModeSchema>;

export const PrivacyScreenFitSchema = z.enum(["Cover", "Contain", "Stretch", "Center"]);
export type PrivacyScreenFit = z.infer<typeof PrivacyScreenFitSchema>;

export const RemotePowerActionSchema = z.enum(["LockScreen", "Sleep", "Restart", "Shutdown"]);
export type RemotePowerAction = z.infer<typeof RemotePowerActionSchema>;

export const ModifierMapModeSchema = z.enum(["Native", "OfficeProductivity"]);
export type ModifierMapMode = z.infer<typeof ModifierMapModeSchema>;

export const DisplayScaleModeSchema = z.enum(["fit", "actual", "stretch"]);
export type DisplayScaleMode = z.infer<typeof DisplayScaleModeSchema>;

export const ThemeModeSchema = z.enum(["system", "dark", "light"]);
export type ThemeMode = z.infer<typeof ThemeModeSchema>;

export const RemoteHudStyleSchema = z.enum(["topbar", "floating"]);
export type RemoteHudStyle = z.infer<typeof RemoteHudStyleSchema>;

export const TunnelCapabilitiesSchema = z.object({
  allow_port_forward: z.boolean().default(true),
  allow_lan_forward_targets: z.boolean().default(false),
  allow_remote_terminal: z.boolean().default(true),
  allow_file_transfer: z.boolean().default(true),
});
export type TunnelCapabilities = z.infer<typeof TunnelCapabilitiesSchema>;

export const PeerPermissionsSchema = z.object({
  desktop_view: z.boolean().default(true),
  input_control: z.boolean().default(true),
  clipboard: z.boolean().default(true),
  audio: z.boolean().default(true),
  file_transfer: z.boolean().default(true),
  port_forward: z.boolean().default(true),
  remote_terminal: z.boolean().default(true),
  privacy_screen: z.boolean().default(true),
  power_control: z.boolean().default(false),
  audit_read: z.boolean().default(false),
  agent_hub: z.boolean().default(true),
});
export type PeerPermissions = z.infer<typeof PeerPermissionsSchema>;

export const PeerEntrySchema = z.object({
  id: z.string().min(1),
  label: z.string(),
  permissions: PeerPermissionsSchema.default(() => PeerPermissionsSchema.parse({})),
  expires_at_unix: z.number().int().nonnegative().nullable().optional(),
  bound_nic_mac: z.string().nullable().optional(),
  granted_at_unix: z.number().int().nonnegative().nullable().optional(),
});
export type PeerEntry = z.infer<typeof PeerEntrySchema>;

export function pairingState(peer: PeerEntry, now = Date.now() / 1000) {
  if (peer.expires_at_unix != null) return now >= peer.expires_at_unix ? "expired" : "restricted";
  const p = peer.permissions;
  return p?.desktop_view &&
    p.input_control &&
    p.clipboard &&
    p.audio &&
    p.file_transfer &&
    p.remote_terminal &&
    p.port_forward &&
    p.privacy_screen &&
    p.agent_hub
    ? "paired"
    : "restricted";
}

/**
 * Controller-side per-host override record (mirrors Rust `PerHostViewerOverrides`).
 * Never mutates the remote Host's own default configuration.
 */
export const PerHostViewerOverridesSchema = z.object({
  quality_preset: QualityPresetSchema.nullable().optional(),
  target_fps: z.number().int().min(15).max(240).nullable().optional(),
  display_scale_mode: DisplayScaleModeSchema.nullable().optional(),
  enable_audio: z.boolean().nullable().optional(),
  enable_clipboard_sync: z.boolean().nullable().optional(),
  privacy_screen: z.boolean().nullable().optional(),
  view_only: z.boolean().nullable().optional(),
});
export type PerHostViewerOverrides = z.infer<typeof PerHostViewerOverridesSchema>;

export const SavedHostSchema = z.object({
  id: z.string().min(1),
  label: z.string(),
  direct_addr: z.string().default(""),
  mac_address: z.string().default(""),
  last_connected_at: z.number().int().nonnegative().nullable().optional(),
  last_os: z.string().default(""),
  viewer_overrides: PerHostViewerOverridesSchema.default(() => ({})),
  agent_discovery_enabled: z.boolean().default(true),
});
export type SavedHost = z.infer<typeof SavedHostSchema>;

export const PrivacyScreensaverSettingsSchema = z.object({
  auto_enable_on_connect: z.boolean().default(false),
  block_local_input: z.boolean().default(false),
  mode: z.enum(["black", "color", "text", "image"]).default("text"),
  title: z.string().default("AetherDesk 远程办公保护中"),
  subtitle: z.string().default("已启用防窥屏 · 按 Ctrl+Alt+Shift+Esc 可本地紧急解除"),
  bg_rgb: z.tuple([z.number(), z.number(), z.number()]).default([10, 14, 24]),
  fg_rgb: z.tuple([z.number(), z.number(), z.number()]).default([226, 232, 240]),
  image_path: z.string().default(""),
  image_fit: PrivacyScreenFitSchema.default("Cover"),
});
export type PrivacyScreensaverSettings = z.infer<typeof PrivacyScreensaverSettingsSchema>;

export const LocalAgentAdapterSchema = z.enum([
  "codex-cli",
  "claude-cli",
  "agy-cli",
  "a2a-http",
  "custom-cli",
]);
export type LocalAgentAdapter = z.infer<typeof LocalAgentAdapterSchema>;

export const LocalAgentConfigSchema = z.object({
  id: z.string().min(1),
  name: z.string().min(1),
  description: z.string().default(""),
  adapter: LocalAgentAdapterSchema.default("custom-cli"),
  enabled: z.boolean().default(true),
  expose_to_peers: z.boolean().default(true),
  executable: z.string().default(""),
  endpoint_url: z.string().default(""),
  auth_token: z.string().default(""),
  default_cwd: z.string().default(""),
  model: z.string().default(""),
  extra_args: z.array(z.string()).default([]),
  skills: z.array(z.string()).default(["general"]),
  auto_approve: z.boolean().default(false),
});
export type LocalAgentConfig = z.infer<typeof LocalAgentConfigSchema>;

export const AgentHubConfigSchema = z.object({
  enabled: z.boolean().default(true),
  expose_to_peers: z.boolean().default(true),
  auto_wake_agents: z.boolean().default(true),
  local_http_port: z.number().int().min(0).max(65535).default(17860),
  max_hops: z.number().int().min(1).max(32).default(6),
  task_timeout_secs: z.number().int().min(10).default(600),
  agents: z.array(LocalAgentConfigSchema).default([]),
});
export type AgentHubConfig = z.infer<typeof AgentHubConfigSchema>;

export const DeskAppConfigSchema = z
  .object({
    schema_version: z.number().int().default(2),
    device_name: z.string().default("AetherDesk"),
    relay_url: z.string().default(""),
    backup_relay_urls: z.array(z.string()).default([]),
    allow_relay_fallback: z.boolean().default(true),
    allow_relay_media: z.boolean().default(false),
    allowed_peers: z.array(PeerEntrySchema).default([]),
    saved_hosts: z.array(SavedHostSchema).default([]),
    quality_preset: QualityPresetSchema.default("CodingSharp"),
    modifier_map: ModifierMapModeSchema.default("OfficeProductivity"),
    invert_scroll: z.boolean().default(true),
    target_fps: z.number().int().min(15).max(240).default(60),
    enable_virtual_display: z.boolean().default(false),
    match_viewer_resolution: z.boolean().default(false),
    virtual_width: z.number().int().default(2560),
    virtual_height: z.number().int().default(1440),
    auto_start_host: z.boolean().default(false),
    disable_os_input: z.boolean().default(false),
    enable_clipboard_sync: z.boolean().default(true),
    enable_audio: z.boolean().default(true),
    minimize_to_tray_on_close: z.boolean().default(true),
    launch_at_startup: z.boolean().default(false),
    tunnel_capabilities: TunnelCapabilitiesSchema.default(() => TunnelCapabilitiesSchema.parse({})),
    privacy_screensaver: PrivacyScreensaverSettingsSchema.default(() =>
      PrivacyScreensaverSettingsSchema.parse({}),
    ),
    allow_power_control: z.boolean().default(false),
    lock_on_disconnect: z.boolean().default(false),
    idle_timeout_mins: z.number().int().min(0).default(0),
    display_scale_mode: DisplayScaleModeSchema.default("fit"),
    theme_mode: ThemeModeSchema.default("system"),
    show_live_stats_overlay: z.boolean().default(true),
    show_host_floating_orb: z.boolean().default(true),
    remote_hud_style: RemoteHudStyleSchema.default("topbar"),
    socks5_bind_port: z.number().int().min(0).max(65535).default(1080),
    agent_hub: AgentHubConfigSchema.default(() => AgentHubConfigSchema.parse({})),
  })
  .passthrough();
export type DeskAppConfig = z.infer<typeof DeskAppConfigSchema>;
