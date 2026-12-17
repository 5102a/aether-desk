import { useAetherStore } from "@aetherdesk/core";
import { PORCELAIN_LIGHT_PALETTE, SPATIAL_DARK_PALETTE } from "@aetherdesk/tokens";
import { useEffect } from "react";
import { Platform, type TextStyle } from "react-native";
import { Uniwind, useUniwind } from "uniwind";

/**
 * Native monospace + tabular-nums text style (Android/iOS ignore multi-family CSS stacks).
 */
export const MONO_TEXT_STYLE: TextStyle = {
  fontFamily: Platform.select({ ios: "Menlo", android: "monospace", default: "monospace" }),
  fontVariant: ["tabular-nums"],
};

/**
 * Keeps Uniwind's active theme synchronized with `config.theme_mode` ("system" | "light" | "dark").
 */
export function useMobileThemeSync() {
  const themeMode = useAetherStore((s) => s.config.theme_mode);

  useEffect(() => {
    Uniwind.setTheme(themeMode);
  }, [themeMode]);
}

/**
 * Returns the live resolved mobile theme and matching color palette for icons & native chrome.
 */
export function useMobileTheme() {
  const { theme } = useUniwind();
  const isDark = theme === "dark";
  const palette = isDark ? SPATIAL_DARK_PALETTE : PORCELAIN_LIGHT_PALETTE;
  return { isDark, theme, palette };
}
