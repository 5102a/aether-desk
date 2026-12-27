import { afterEach, expect, it, vi } from "vitest";
import config from "../../../desktop-tauri/tauri.conf.json";
import { windowChrome } from "./window-chrome";

afterEach(() => vi.unstubAllGlobals());

it("reserves the native group only in a macOS app window", () => {
  vi.stubGlobal("navigator", { userAgent: "Macintosh" });
  expect(windowChrome().inset).toBe("pl-[12px]");
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  expect(windowChrome().inset).toBe("pl-[88px]");
  const main = config.app.windows.find((win) => win.label === "main");
  expect(main).toMatchObject({
    titleBarStyle: "Overlay",
    decorations: true,
    hiddenTitle: true,
  });
  // Wry would otherwise resize AppKit's overlay on each draw, moving the
  // controls a second time after the native alignment pass.
  expect(main).not.toHaveProperty("trafficLightPosition");
  vi.stubGlobal("navigator", { userAgent: "Windows" });
  expect(windowChrome().inset).toBe("pl-[12px]");
  expect(windowChrome().windows).toBe(true);
});
