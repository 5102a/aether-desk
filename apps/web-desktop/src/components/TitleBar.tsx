import { useAetherStore } from "@aetherdesk/core";
import { shouldShowPcDeviceInspector } from "@aetherdesk/ui-shared";
import { Button, Kbd } from "@heroui/react";
import {
  CornersOut,
  MagnifyingGlass,
  Minus,
  Moon,
  QrCode,
  SidebarSimple,
  Sun,
  X,
} from "@phosphor-icons/react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useRef } from "react";
import { isTauriRuntime } from "../bridge/desktop-bridge";

interface TitleBarProps {
  onOpenCommandPalette: () => void;
  onOpenPairModal: () => void;
}

/**
 * Unified 36px toolbar (Final Edition, 100% HeroUI v3):
 * - Centered Ctrl+K global search + contextual inspector toggle + QR + theme + window controls.
 * - Strictly NO primary page navigation tabs inside the window chrome.
 */
export function TitleBar({ onOpenCommandPalette, onOpenPairModal }: TitleBarProps) {
  const activeTab = useAetherStore((s) => s.activeTab);
  const themeMode = useAetherStore((s) => s.config.theme_mode);
  const setThemeMode = useAetherStore((s) => s.setThemeMode);
  const pcInspectorOpen = useAetherStore((s) => s.pcInspectorOpen);
  const togglePcInspectorOpen = useAetherStore((s) => s.togglePcInspectorOpen);
  const isTauri = isTauriRuntime();
  const windows = isTauri && navigator.userAgent.includes("Windows");
  const mac = isTauri && navigator.userAgent.includes("Macintosh");
  const press = useRef<{ x: number; y: number } | null>(null);
  const dragged = useRef(false);

  const normalizedRoute = activeTab === "home" || activeTab === "devices" ? "workbench" : activeTab;
  const hasDeviceContext = shouldShowPcDeviceInspector(normalizedRoute);

  const toggleTheme = () => {
    const next = themeMode === "dark" ? "light" : "dark";
    setThemeMode(next);
    document.documentElement.dataset.theme = next;
    document.documentElement.classList.toggle("dark", next === "dark");
    document.documentElement.classList.toggle("light", next === "light");
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
    if (meta) meta.content = next;
    try {
      localStorage.setItem("aetherdesk-color-scheme", next);
    } catch {
      // Ignore storage failures in restricted contexts.
    }
  };

  // React Aria can synthesize a press on pointer release after a native window drag.
  const clickOnly = (run: () => void) => (event: { pointerType: string }) => {
    if (!dragged.current || event.pointerType === "keyboard" || event.pointerType === "virtual")
      run();
  };
  const handleMinimize = () => {
    if (isTauri) void getCurrentWindow().minimize();
  };
  const handleToggleMaximize = () => {
    if (isTauri) void getCurrentWindow().toggleMaximize();
  };
  const handleClose = () => {
    if (isTauri) void getCurrentWindow().close();
  };

  return (
    <header
      data-tauri-drag-region
      onPointerDownCapture={(e) => {
        dragged.current = false;
        press.current =
          isTauri && e.button === 0 && (e.target as Element).closest("button")
            ? { x: e.clientX, y: e.clientY }
            : null;
      }}
      onPointerMoveCapture={(e) => {
        const start = press.current;
        if (!start || !(e.buttons & 1) || Math.hypot(e.clientX - start.x, e.clientY - start.y) < 6)
          return;
        press.current = null;
        dragged.current = true;
        void getCurrentWindow().startDragging();
      }}
      onPointerUpCapture={(e) => {
        press.current = null;
        if (dragged.current) e.preventDefault();
      }}
      onClickCapture={(e) => {
        if (dragged.current && e.detail > 0) {
          e.preventDefault();
          e.stopPropagation();
        }
      }}
      className={`glass-panel border-ad-border bg-ad-chrome flex h-[36px] shrink-0 items-center justify-between gap-[12px] border-b pr-[12px] select-none ${mac ? "pl-[88px]" : "pl-[12px]"}`}
    >
      {/* Centered Global Search (Ctrl+K) — HeroUI Button + Kbd */}
      <div data-tauri-drag-region className="flex min-w-0 flex-1 justify-center">
        <Button
          size="sm"
          variant="outline"
          onPress={clickOnly(onOpenCommandPalette)}
          className="bg-ad-surface text-ad-muted hover:text-ad-fg h-[26px] w-full max-w-[380px] justify-between rounded-[7px] px-[10px] text-[12px] font-normal"
        >
          <span className="flex min-w-0 items-center gap-[6px]">
            <MagnifyingGlass size={13} weight="regular" className="shrink-0" />
            <span className="truncate">搜索设备、Agent 或快捷命令…</span>
          </span>
          <Kbd className="tabular-telemetry shrink-0 px-[5px] py-0 text-[10px]">
            <Kbd.Content>{mac ? "⌘K" : "Ctrl+K"}</Kbd.Content>
          </Kbd>
        </Button>
      </div>

      <div data-tauri-drag-region className="flex shrink-0 items-center gap-[4px]">
        {hasDeviceContext ? (
          <Button
            size="sm"
            variant={pcInspectorOpen ? "secondary" : "ghost"}
            onPress={clickOnly(togglePcInspectorOpen)}
            className="h-[26px] gap-[5px] rounded-[7px] px-[9px] text-[11.5px] font-medium"
          >
            <SidebarSimple size={14} weight="regular" />
            <span>{pcInspectorOpen ? "收起配置" : "设备配置"}</span>
          </Button>
        ) : null}

        <Button
          size="sm"
          variant="ghost"
          isIconOnly
          aria-label="扫码与共享配对"
          onPress={clickOnly(onOpenPairModal)}
          className="text-ad-fg-2 h-[26px] w-[26px] rounded-[7px]"
        >
          <QrCode size={15} weight="regular" />
        </Button>

        <Button
          size="sm"
          variant="ghost"
          isIconOnly
          aria-label="切换深浅色主题"
          onPress={clickOnly(toggleTheme)}
          className="text-ad-fg-2 h-[26px] w-[26px] rounded-[7px]"
        >
          {themeMode === "dark" ? (
            <Sun size={15} weight="regular" />
          ) : (
            <Moon size={15} weight="regular" />
          )}
        </Button>

        {windows ? (
          <div data-tauri-drag-region className="ml-[2px] flex items-center gap-[2px]">
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={clickOnly(handleMinimize)}
              aria-label="最小化"
              className="text-ad-fg-2 h-[26px] w-[28px] rounded-[6px]"
            >
              <Minus size={13} weight="regular" />
            </Button>
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={clickOnly(handleToggleMaximize)}
              aria-label="最大化或还原"
              className="text-ad-fg-2 h-[26px] w-[28px] rounded-[6px]"
            >
              <CornersOut size={13} weight="regular" />
            </Button>
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={clickOnly(handleClose)}
              aria-label="关闭"
              className="text-ad-fg-2 h-[26px] w-[28px] rounded-[6px] hover:bg-rose-500/90 hover:text-white"
            >
              <X size={13} weight="regular" />
            </Button>
          </div>
        ) : null}
      </div>
    </header>
  );
}
