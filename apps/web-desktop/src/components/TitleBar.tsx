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
import { isTauriRuntime } from "../bridge/desktop-bridge";
import { BrandLogo } from "./BrandLogo";

interface TitleBarProps {
  onOpenCommandPalette: () => void;
  onOpenPairModal: () => void;
}

/**
 * Pure 36px Frameless Window Titlebar (Final Edition, 100% HeroUI v3):
 * - Brand + centered Ctrl+K global search + contextual inspector toggle + QR + theme + window controls.
 * - Strictly NO primary page navigation tabs inside the window chrome.
 */
export function TitleBar({ onOpenCommandPalette, onOpenPairModal }: TitleBarProps) {
  const activeTab = useAetherStore((s) => s.activeTab);
  const themeMode = useAetherStore((s) => s.config.theme_mode);
  const setThemeMode = useAetherStore((s) => s.setThemeMode);
  const pcInspectorOpen = useAetherStore((s) => s.pcInspectorOpen);
  const togglePcInspectorOpen = useAetherStore((s) => s.togglePcInspectorOpen);
  const isTauri = isTauriRuntime();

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
      className="glass-panel border-ad-border bg-ad-chrome flex h-[36px] shrink-0 items-center justify-between gap-[12px] border-b px-[12px] select-none"
    >
      <div className="flex shrink-0 items-center gap-[8px]" data-tauri-drag-region>
        <BrandLogo size={20} />
        <span className="text-ad-fg text-[13px] font-semibold tracking-[-0.01em]">AetherDesk</span>
      </div>

      {/* Centered Global Search (Ctrl+K) — HeroUI Button + Kbd */}
      <div className="flex min-w-0 flex-1 justify-center">
        <Button
          size="sm"
          variant="outline"
          onPress={onOpenCommandPalette}
          className="bg-ad-surface text-ad-muted hover:text-ad-fg h-[26px] w-full max-w-[380px] justify-between rounded-[7px] px-[10px] text-[12px] font-normal"
        >
          <span className="flex min-w-0 items-center gap-[6px]">
            <MagnifyingGlass size={13} weight="regular" className="shrink-0" />
            <span className="truncate">搜索设备、Agent 或快捷命令…</span>
          </span>
          <Kbd className="tabular-telemetry shrink-0 px-[5px] py-0 text-[10px]">
            <Kbd.Content>Ctrl+K</Kbd.Content>
          </Kbd>
        </Button>
      </div>

      <div className="flex shrink-0 items-center gap-[4px]">
        {hasDeviceContext ? (
          <Button
            size="sm"
            variant={pcInspectorOpen ? "secondary" : "ghost"}
            onPress={togglePcInspectorOpen}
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
          onPress={onOpenPairModal}
          className="text-ad-fg-2 h-[26px] w-[26px] rounded-[7px]"
        >
          <QrCode size={15} weight="regular" />
        </Button>

        <Button
          size="sm"
          variant="ghost"
          isIconOnly
          aria-label="切换深浅色主题"
          onPress={toggleTheme}
          className="text-ad-fg-2 h-[26px] w-[26px] rounded-[7px]"
        >
          {themeMode === "dark" ? (
            <Sun size={15} weight="regular" />
          ) : (
            <Moon size={15} weight="regular" />
          )}
        </Button>

        {isTauri ? (
          <div className="ml-[2px] flex items-center gap-[2px]">
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={handleMinimize}
              aria-label="Minimize"
              className="text-ad-fg-2 h-[26px] w-[28px] rounded-[6px]"
            >
              <Minus size={13} weight="regular" />
            </Button>
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={handleToggleMaximize}
              aria-label="Maximize"
              className="text-ad-fg-2 h-[26px] w-[28px] rounded-[6px]"
            >
              <CornersOut size={13} weight="regular" />
            </Button>
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={handleClose}
              aria-label="Close"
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
