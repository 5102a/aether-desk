export const DESIGN_SYSTEM_META = {
  schemaVersion: "2.0.0",
  id: "aetherdesk-unified-design-system",
  legacyAlias: "aetherdesk-fusion-spatial-bento",
  name: "AetherDesk Minimal UI v3.0 · Simple, Direct, Clean",
  status: "active",
  supersedes: "AetherDesk Fusion · Spatial Bento Glass (v2.0, archived)",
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
  nav: 19,
} as const;

/** Font size <-> control height proportion matrix (4px grid). */
export const CONTROL_SCALE = {
  xs: { height: 22, mobileHeight: 22, fontSize: 11, icon: 12, padX: 8, radius: 999 },
  sm: { height: 28, mobileHeight: 32, fontSize: 12, icon: 14, padX: 10, radius: 6 },
  md: { height: 34, mobileHeight: 38, fontSize: 13, icon: 16, padX: 14, radius: 8 },
  lg: { height: 40, mobileHeight: 48, fontSize: 14, icon: 17, padX: 16, radius: 10 },
} as const;

/** Component-scoped spacing grammar (inner-tight, outer-loose). Legacy keys kept for contract compatibility. */
export const SPACING = {
  inlineIconText: 6,
  siblingControls: 8,
  bentoGridGap: 12,
  bentoGridGapMobile: 10,
  cardPadSm: 14,
  cardPadLg: 18,
  sectionGap: 18,
} as const;

/** Approved Minimal UI layout geometry tokens. */
export const LAYOUT_TOKENS = {
  titlebarHeightPx: 36,
  pcSidebarWidthPx: 190,
  pcInspectorWidthPx: 252,
  pcWorkbenchColumns: 2,
  previewAspectRatio: "16 / 9.5",
  remoteControlBarHeightPx: 36,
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

export const MINIMAL_DARK_PALETTE = {
  bg: "#0F0F11",
  surface: "#18181B",
  surfaceWarm: "#202024",
  fg: "#F4F4F5",
  fg2: "#D4D4D8",
  muted: "#A1A1AA",
  meta: "#71717A",
  border: "#2E2E33",
  borderSoft: "#232327",
  accent: "#5B7CFA",
  accentCyan: "#8EA2FF",
  aiAccent: "#A78BFA",
  success: "#4ADE80",
  warn: "#FBBF24",
  danger: "#F87171",
  remoteCanvasBg: "#0B0B0D",
  safetyOrbBg: "#17171A",
} as const;

export const MINIMAL_LIGHT_PALETTE = {
  bg: "#FAFAFA",
  surface: "#FFFFFF",
  surfaceWarm: "#F4F4F5",
  fg: "#18181B",
  fg2: "#3F3F46",
  muted: "#71717A",
  meta: "#A1A1AA",
  border: "#E4E4E7",
  borderSoft: "#F0F0F2",
  accent: "#4C6EF5",
  accentCyan: "#5B7CFA",
  aiAccent: "#7C5CFF",
  success: "#16A34A",
  warn: "#B45309",
  danger: "#DC2626",
  remoteCanvasBg: "#0B0B0D",
  safetyOrbBg: "#17171A",
} as const;

export const ROLE_DOMAINS = ["viewer", "host", "app", "diagnostics"] as const;

export type ThemeMode = "system" | "dark" | "light";
export type ResolvedTheme = "dark" | "light";
export type ControlSize = keyof typeof CONTROL_SCALE;
export type RoleDomain = (typeof ROLE_DOMAINS)[number];
