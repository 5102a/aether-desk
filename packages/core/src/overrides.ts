import type {
  DeskAppConfig,
  DisplayScaleMode,
  PerHostViewerOverrides,
  QualityPreset,
} from "@aetherdesk/contracts";

export interface EffectiveViewerSettings {
  quality_preset: QualityPreset;
  target_fps: number;
  display_scale_mode: DisplayScaleMode;
  enable_audio: boolean;
  enable_clipboard_sync: boolean;
  privacy_screen: boolean;
  view_only: boolean;
}

/** Extract baseline viewer defaults from DeskAppConfig without mutating Host defaults. */
export function extractDefaultViewerSettings(config: DeskAppConfig): EffectiveViewerSettings {
  return {
    quality_preset: config.quality_preset,
    target_fps: config.target_fps,
    display_scale_mode: config.display_scale_mode,
    enable_audio: config.enable_audio,
    enable_clipboard_sync: config.enable_clipboard_sync,
    privacy_screen: config.privacy_screensaver.auto_enable_on_connect,
    view_only: false,
  };
}

/**
 * Resolve effective remote-control settings honoring AetherDesk's strict precedence rule:
 * 1. First connection (`overrides` fields null/undefined): inherit remote Host defaults.
 * 2. Subsequent connections: any explicitly set controller-side `PerHostViewerOverrides` field
 *    takes precedence without mutating the remote Host's own configuration.
 */
export function resolveEffectiveViewerSettings(
  hostDefaults: EffectiveViewerSettings,
  overrides?: PerHostViewerOverrides | null,
): EffectiveViewerSettings {
  if (!overrides) {
    return { ...hostDefaults };
  }
  return {
    quality_preset: overrides.quality_preset ?? hostDefaults.quality_preset,
    target_fps: overrides.target_fps ?? hostDefaults.target_fps,
    display_scale_mode: overrides.display_scale_mode ?? hostDefaults.display_scale_mode,
    enable_audio: overrides.enable_audio ?? hostDefaults.enable_audio,
    enable_clipboard_sync: overrides.enable_clipboard_sync ?? hostDefaults.enable_clipboard_sync,
    privacy_screen: overrides.privacy_screen ?? hostDefaults.privacy_screen,
    view_only: overrides.view_only ?? hostDefaults.view_only,
  };
}

export function hasAnyHostOverride(overrides?: PerHostViewerOverrides | null): boolean {
  if (!overrides) return false;
  return (
    overrides.quality_preset != null ||
    overrides.target_fps != null ||
    overrides.display_scale_mode != null ||
    overrides.enable_audio != null ||
    overrides.enable_clipboard_sync != null ||
    overrides.privacy_screen != null ||
    overrides.view_only != null
  );
}
