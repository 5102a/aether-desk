import { tv } from "tailwind-variants";

/**
 * Shared Tailwind Variants recipes aligned with AetherDesk Unified Design System v2.0 (Final Edition).
 * Consumed identically by HeroUI v3 (Web / Tauri Desktop) and HeroUI Native (Uniwind RN).
 */
export const bentoCard = tv({
  base: [
    "border-ad-border bg-ad-surface relative overflow-hidden border",
    "transition-colors duration-150",
  ],
  variants: {
    tier: {
      compact: "rounded-[14px] p-[14px]",
      hero: "rounded-[18px] p-[18px]",
      chrome: "bg-ad-chrome rounded-[18px] p-[14px]",
    },
    elevated: {
      true: "shadow-[var(--elev-raised)]",
      false: "shadow-none",
    },
    interactive: {
      true: "hover:border-ad-accent/40 active:scale-[0.995]",
      false: "",
    },
  },
  defaultVariants: {
    tier: "compact",
    elevated: true,
    interactive: false,
  },
});

export const devicePreviewCard = tv({
  base: [
    "bg-ad-surface relative flex flex-col gap-[10px] overflow-hidden rounded-[14px] border p-[12px]",
    "transition-all duration-150",
  ],
  variants: {
    selected: {
      true: "border-ad-accent shadow-[0_0_0_3px_var(--ad-accent-soft),var(--elev-raised)]",
      false: "border-ad-border hover:border-ad-accent/45",
    },
    online: {
      true: "",
      false: "opacity-90",
    },
  },
  defaultVariants: {
    selected: false,
    online: true,
  },
});

export const statusPill = tv({
  base: [
    "inline-flex h-[22px] items-center gap-[6px] rounded-full px-[8px]",
    "text-[11px] leading-none font-medium",
  ],
  variants: {
    tone: {
      neutral: "border-ad-border bg-ad-surface-warm text-ad-fg-2 border",
      accent: "border-ad-accent/35 bg-ad-accent-soft text-ad-accent border",
      ai: "border-ad-ai-border bg-ad-ai-soft text-ad-ai border",
      success: "border-ad-success/35 bg-ad-success-soft text-ad-success border",
      warn: "border-ad-warn/35 bg-ad-warn-soft text-ad-warn border",
      danger: "border-ad-danger/35 bg-ad-danger-soft text-ad-danger border",
    },
    mono: {
      true: "tabular-telemetry",
      false: "",
    },
  },
  defaultVariants: {
    tone: "neutral",
    mono: false,
  },
});

export const controlSurface = tv({
  base: "inline-flex items-center justify-center gap-[6px] font-medium transition-colors",
  variants: {
    size: {
      xs: "h-[22px] rounded-full px-[8px] text-[11px]",
      sm: "h-[28px] rounded-[7px] px-[10px] text-[12px]",
      md: "h-[34px] rounded-[9px] px-[14px] text-[13px]",
      lg: "h-[40px] rounded-[11px] px-[16px] text-[14px]",
      mobileLg: "h-[48px] rounded-[11px] px-[16px] text-[14px]",
    },
  },
  defaultVariants: {
    size: "md",
  },
});

export const hitlApprovalCard = tv({
  base: "flex flex-col gap-[8px] rounded-[14px] border p-[12px]",
  variants: {
    risk: {
      low: "border-ad-border bg-ad-surface",
      medium: "border-ad-accent-border bg-ad-accent-soft",
      high: "border-ad-warn/40 bg-ad-warn-soft",
      critical: "border-ad-danger/45 bg-ad-danger-soft",
    },
  },
  defaultVariants: {
    risk: "high",
  },
});

export const mobileSettingsGroup = tv({
  base: "border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border",
});

export const mobileSettingsRow = tv({
  base: "flex min-h-[50px] flex-row items-center gap-[10px] px-[12px] py-[10px]",
  variants: {
    separated: {
      true: "border-ad-border-soft border-t",
      false: "",
    },
    highlighted: {
      true: "bg-ad-accent-soft",
      false: "",
    },
  },
  defaultVariants: {
    separated: false,
    highlighted: false,
  },
});

export const telemetryOverlay = tv({
  base: [
    "pointer-events-none rounded-[14px] border border-white/15 select-none",
    "bg-ad-telemetry px-[12px] py-[10px] text-[11px] text-white/90 backdrop-blur-md",
    "tabular-telemetry",
  ],
});

export const safetyOrbSurface = tv({
  base: [
    "flex h-[46px] w-[46px] items-center justify-center rounded-full",
    "bg-ad-safety-orb border border-emerald-400/60 shadow-lg",
  ],
});
