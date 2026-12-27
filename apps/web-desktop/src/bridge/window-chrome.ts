import { isTauriRuntime } from "./desktop-bridge";

// DesktopWindowChrome centers AppKit's controls on the 36pt toolbar.
// Reserve the group (x=14..74) and the same gap at either end.
export function windowChrome() {
  const native = isTauriRuntime();
  const mac = native && navigator.userAgent.includes("Macintosh");
  return {
    native,
    mac,
    windows: native && navigator.userAgent.includes("Windows"),
    inset: mac ? "pl-[88px]" : "pl-[12px]",
  };
}
