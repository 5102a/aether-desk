export const DESIGN_SYSTEM_META = {
  schemaVersion: "2.0.0",
  id: "aetherdesk-unified-design-system",
  legacyAlias: "aetherdesk-fusion-spatial-bento",
  name: "AetherDesk Unified Design System v2.0 · Multi-Platform & AI-Native",
  brandMark: {
    name: "Spatial Portal Prism",
    svgPath: "assets/icon/aether-desk.svg",
  },
  iconLibrary: {
    name: "Phosphor Icons Regular",
    version: "2.1.1",
    weight: "regular",
    viewBox: "0 0 256 256",
    sizesPx: [12, 14, 16, 18, 19] as const,
  },
} as const;

/** Strict 3-tier weight discipline (no heavy 700/800 bold). */
export const TYPOGRAPHY_WEIGHTS = {
  regular: 400,
  medium: 500,
  semibold: 600,
} as const;

export const ICON_SIZES = {
  xs: 12,
  sm: 14,
  md: 16,
  lg: 17,
  cardTitle: 18,
  dock: 19,
} as const;

/** Font size <-> control height golden proportion matrix (4px grid). */
export const CONTROL_SCALE = {
  xs: { height: 22, mobileHeight: 22, fontSize: 11, icon: 12, padX: 8, radius: 999 },
  sm: { height: 28, mobileHeight: 32, fontSize: 12, icon: 14, padX: 10, radius: 7 },
  md: { height: 34, mobileHeight: 38, fontSize: 13, icon: 16, padX: 14, radius: 9 },
  lg: { height: 40, mobileHeight: 48, fontSize: 14, icon: 17, padX: 16, radius: 11 },
} as const;

/** Component-scoped spacing grammar (inner-tight, outer-loose). */
export const SPACING = {
  inlineIconText: 6,
  siblingControls: 8,
  bentoGridGap: 12,
  bentoGridGapMobile: 10,
  cardPadSm: 14,
  cardPadLg: 18,
  sectionGap: 18,
} as const;

/** Approved Final Edition cross-platform layout geometry tokens. */
export const LAYOUT_TOKENS = {
  titlebarHeightPx: 36,
  pcSidebarWidthPx: 190,
  pcInspectorWidthPx: 252,
  pcWorkbenchColumns: 2,
  previewAspectRatio: "16 / 9.5",
  safetyOrbSizePt: 46,
  mobileSettingRowMinHeightPx: 50,
  mobilePrimaryCtaHeightPx: 48,
  mobileFloatingTabHeightPx: 56,
} as const;

/** Shared Web (Motion) & React Native (Reanimated) physics & durations. */
export const MOTION_TOKENS = {
  fastMs: 150,
  baseMs: 220,
  easing: [0.2, 0, 0, 1] as const,
  springSnappy: { damping: 26, stiffness: 320, mass: 0.9 },
  springGentle: { damping: 24, stiffness: 220, mass: 1.0 },
} as const;

export const SPATIAL_DARK_PALETTE = {
  bg: "#0A0E17",
  surface: "rgba(22, 29, 44, 0.74)",
  surfaceWarm: "rgba(34, 44, 66, 0.68)",
  fg: "#F4F7FC",
  fg2: "#C7D2E3",
  muted: "#8494AD",
  meta: "#5D6D86",
  border: "rgba(255, 255, 255, 0.11)",
  borderSoft: "rgba(255, 255, 255, 0.06)",
  accent: "#3B82F6",
  accentCyan: "#38BDF8",
  aiAccent: "#818CF8",
  success: "#34D399",
  warn: "#FBBF24",
  danger: "#FB7185",
  remoteCanvasBg: "#08101E",
  telemetryBg: "rgba(10, 14, 22, 0.64)",
  safetyOrbBg: "rgba(12, 18, 32, 0.90)",
} as const;

export const PORCELAIN_LIGHT_PALETTE = {
  bg: "#F3F6FB",
  surface: "rgba(255, 255, 255, 0.88)",
  surfaceWarm: "rgba(235, 241, 250, 0.85)",
  fg: "#0F172A",
  fg2: "#334155",
  muted: "#64748B",
  meta: "#94A3B8",
  border: "rgba(15, 23, 42, 0.09)",
  borderSoft: "rgba(15, 23, 42, 0.05)",
  accent: "#2563EB",
  accentCyan: "#0EA5E9",
  aiAccent: "#6366F1",
  success: "#16A34A",
  warn: "#D97706",
  danger: "#DC2626",
  remoteCanvasBg: "#08101E",
  telemetryBg: "rgba(10, 14, 22, 0.64)",
  safetyOrbBg: "rgba(12, 18, 32, 0.90)",
} as const;

export const FINALIST_EDITIONS = [
  "f1-spatial-workbench",
  "f2-porcelain-precision",
  "f3-mesh-command",
] as const;

export const PROTOTYPE_EDITIONS = [
  "v1-spatial-bento",
  "v2-command-deck",
  "v3-ai-mesh",
  "v4-porcelain-minimal",
  "v5-spatial-tabs",
] as const;

export const ROLE_DOMAINS = ["viewer", "host", "app", "diagnostics"] as const;

export type ThemeMode = "system" | "dark" | "light";
export type ResolvedTheme = "dark" | "light";
export type ControlSize = keyof typeof CONTROL_SCALE;
export type FinalistEditionId = (typeof FINALIST_EDITIONS)[number];
export type PrototypeEditionId = (typeof PROTOTYPE_EDITIONS)[number];
export type RoleDomain = (typeof ROLE_DOMAINS)[number];
