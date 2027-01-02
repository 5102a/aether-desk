import {
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  type RuntimeBridge,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import { safetyOrbSurface } from "@aetherdesk/ui-shared";
import { Button, Chip, Separator } from "@heroui/react";
import { ArrowLeft, Monitor, Power, SlidersHorizontal } from "@phosphor-icons/react";
import { useLayoutEffect, useRef, useState } from "react";
import { type FrameState, startViewerFrames } from "../bridge/viewer-frames";
import { bindViewerInput } from "../bridge/viewer-hid";
import { windowChrome } from "../bridge/window-chrome";
import { BrandLogo } from "../components/BrandLogo";

interface ImmersiveRemoteViewProps {
  bridge: RuntimeBridge;
  inputBlocked: boolean;
  privacyActive: boolean | null;
  onOpenControlCenter: () => void;
  onOpenSafetyOrb: () => void;
}

/**
 * Full-window remote control canvas (Minimal UI v3.0, HeroUI v3):
 * - 100% canvas with a single flat 36px minimal control bar.
 * - Live binary decoded frames from Rust `take_latest_viewer_frame` IPC onto a native-fit
 *   HTML5 canvas with normalized mouse/wheel + USB HID keyboard passthrough.
 * - No glass, no floating island, no 8-row telemetry card; inline RTT/FPS only.
 */
export function ImmersiveRemoteView({
  bridge,
  inputBlocked,
  privacyActive,
  onOpenControlCenter,
  onOpenSafetyOrb,
}: ImmersiveRemoteViewProps) {
  const viewer = useAetherStore((s) => s.activeViewer);
  const config = useAetherStore((s) => s.config);
  const liveTelemetry = useAetherStore((s) => s.liveTelemetry);
  const activeDisplayIndex = useAetherStore((s) => s.activeDisplayIndex);
  const setActiveDisplayIndex = useAetherStore((s) => s.setActiveDisplayIndex);
  const suspendActiveViewer = useAetherStore((s) => s.suspendActiveViewer);
  const disconnectViewerSession = useAetherStore((s) => s.disconnectViewerSession);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  const [frameState, setFrameState] = useState<FrameState>("waiting");
  const [retry, setRetry] = useState(0);
  const [drawFps, setDrawFps] = useState<number>();
  const reconnecting = useAetherStore((s) => s.viewerReconnectAttempt);
  const hasLiveFrame = !reconnecting && frameState === "live";

  const savedHost = viewer ? config.saved_hosts.find((h) => h.id === viewer.host_id) : undefined;
  const effective = resolveEffectiveViewerSettings(
    extractDefaultViewerSettings(config),
    savedHost?.viewer_overrides,
  );
  const remoteViewOnly = viewer?.desktop_access?.input_control === false;
  const viewOnly = effective.view_only || remoteViewOnly;
  const mode = viewOnly ? (
    <Chip size="sm" variant="soft" color="warning" className="shrink-0">
      {remoteViewOnly ? "对方仅允许查看" : "只读观察"}
    </Chip>
  ) : null;
  const hasOverride = hasAnyHostOverride(savedHost?.viewer_overrides);
  const currentDisplay = viewer
    ? (viewer.displays[activeDisplayIndex] ?? viewer.displays[0])
    : undefined;

  const hostId = viewer?.host_id;
  const displayId = currentDisplay?.id;

  useLayoutEffect(() => {
    setFrameState("waiting");
    setDrawFps(undefined);
    const canvas = canvasRef.current;
    if (!hostId || !bridge.takeLatestFrame || !canvas) return;
    if (reconnecting) {
      // Release the previous frame and the input bindings until the fresh
      // handshake and a matching picture have both been received.
      canvas.width = 0;
      canvas.height = 0;
      return;
    }
    if (retry > 0 && displayId != null) {
      void bridge.requestViewerKeyframe?.(displayId).catch(() => {});
    }
    return startViewerFrames(bridge, canvas, displayId, setFrameState, (fps) => {
      if (useAetherStore.getState().config.show_live_stats_overlay) setDrawFps(fps);
    });
  }, [hostId, displayId, bridge, retry, reconnecting]);

  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !hasLiveFrame || inputBlocked || viewOnly || displayId == null) return;
    return bindViewerInput(canvas, bridge, displayId);
  }, [bridge, displayId, viewOnly, hasLiveFrame, inputBlocked, hostId]);

  if (!viewer) return null;

  const handleExit = async () => {
    await bridge.disconnectViewer();
    disconnectViewerSession();
  };

  return (
    <div className="surface-always-dark flex h-screen w-screen flex-col overflow-hidden bg-[#0b0b0d]">
      {/* Single flat 36px minimal control bar */}
      <header
        data-tauri-drag-region
        className={`flex h-[36px] shrink-0 items-center justify-between gap-[8px] border-b border-white/10 bg-[#111113] pr-[10px] select-none ${windowChrome().inset}`}
      >
        <div className="flex min-w-0 items-center gap-[8px]">
          <Button
            size="sm"
            variant="ghost"
            onPress={suspendActiveViewer}
            className="h-[26px] gap-[5px] rounded-[6px] px-[8px] text-[11.5px] text-[#d4d4d8] hover:bg-white/8 hover:text-white"
          >
            <ArrowLeft size={13} weight="regular" />
            <span>返回工作台</span>
          </Button>
          <Separator orientation="vertical" className="h-[14px] bg-white/10" />
          <span className="h-[7px] w-[7px] shrink-0 rounded-full bg-[#4ade80]" />
          <span
            className="max-w-[180px] truncate text-[12px] font-medium text-[#f4f4f5]"
            title={viewer.host_name}
          >
            {viewer.host_name}
          </span>
          {mode}
        </div>

        {/* Multi-screen switcher tabs */}
        <div className="@container flex h-full min-w-0 flex-1 [scrollbar-width:none] items-center gap-[4px] overflow-x-auto overflow-y-hidden px-[8px]">
          {viewer.displays.map((disp, idx) => {
            const active = idx === activeDisplayIndex;
            return (
              <Button
                key={disp.id}
                size="sm"
                variant={active ? "secondary" : "ghost"}
                onPress={() => setActiveDisplayIndex(idx)}
                className={
                  active
                    ? "h-[26px] gap-[6px] rounded-[6px] border border-white/15 bg-white/10 px-[10px] text-[11.5px] text-white"
                    : "h-[26px] gap-[6px] rounded-[6px] px-[10px] text-[11.5px] text-[#a1a1aa] hover:bg-white/6 hover:text-[#d4d4d8]"
                }
              >
                <Monitor size={12} weight="regular" />
                <span className="@min-[480px]:hidden" title={disp.name}>
                  屏 {idx + 1}
                </span>
                <span
                  className="hidden max-w-[140px] truncate @min-[480px]:inline"
                  title={disp.name}
                >
                  {disp.name}
                </span>
                <span className="tabular-telemetry hidden text-[10px] opacity-75 @min-[320px]:inline">
                  {disp.width}×{disp.height}
                </span>
              </Button>
            );
          })}
        </div>

        <div className="flex shrink-0 items-center gap-[6px]">
          {liveTelemetry && config.show_live_stats_overlay ? (
            <span className="tabular-telemetry hidden text-[11px] text-[#a1a1aa] @min-[720px]:inline">
              {liveTelemetry.rtt_ms.toFixed(1)} ms · {Math.round(liveTelemetry.fps)} fps
              {drawFps != null ? ` · 绘 ${drawFps}` : ""}
            </span>
          ) : null}

          <Button
            size="sm"
            variant="secondary"
            onPress={onOpenControlCenter}
            className="h-[26px] gap-[5px] rounded-[6px] px-[9px] text-[11.5px]"
          >
            <SlidersHorizontal size={13} weight="regular" />
            <span>{hasOverride ? "覆写中" : "控制"}</span>
          </Button>

          <Button
            size="sm"
            variant="danger-soft"
            onPress={() => void handleExit()}
            aria-label="断开远控"
            className="h-[26px] gap-[5px] rounded-[6px] px-[9px] text-[11.5px]"
          >
            <Power size={13} weight="regular" />
            <span>断开连接</span>
          </Button>
        </div>
      </header>

      {/* Live decoded remote video surface */}
      <main className="relative flex flex-1 flex-col items-center justify-center overflow-hidden bg-[#0b0b0d]">
        <canvas
          ref={canvasRef}
          tabIndex={-1}
          onContextMenu={(e) => e.preventDefault()}
          className={`max-h-full max-w-full touch-none select-none ${hasLiveFrame ? "h-full w-full object-contain" : "hidden"}`}
        />

        {!hasLiveFrame ? (
          <section className="mx-[18px] flex w-full max-w-[440px] flex-col gap-[12px] rounded-[12px] border border-white/10 bg-[#17171a] p-[18px]">
            <div className="flex items-center gap-[8px] text-[15px] font-semibold text-[#f4f4f5]">
              <Monitor size={18} weight="regular" className="shrink-0 text-[#a1a1aa]" />
              <span className="truncate">{viewer.host_name}</span>
              {privacyActive ? (
                <Chip size="sm" variant="soft" color="warning">
                  防窥已开启
                </Chip>
              ) : null}
            </div>
            <div role="status" className="text-[13px] leading-[1.55] text-[#d4d4d8]">
              {reconnecting
                ? `连接中断，正在自动重连（${reconnecting}/3）…`
                : frameState === "timeout"
                  ? "已连接，但还没有画面。请检查对方的显示器是否可用，Mac 还需要允许屏幕录制。"
                  : frameState === "recovering"
                    ? "正在重新请求画面…"
                    : "已连接，正在等待首帧…"}
            </div>
            <div className="tabular-telemetry text-[11.5px] text-[#a1a1aa]">
              {currentDisplay?.name} · {viewer.display_width}×{viewer.display_height} ·{" "}
              {viewer.codec}
              {bridge.platform === "web" ? <span> · top_inset_px: 36</span> : null}
            </div>
            {reconnecting ? (
              <Button size="sm" variant="secondary" onPress={() => void handleExit()}>
                取消重连
              </Button>
            ) : frameState === "timeout" ? (
              <div className="flex gap-[8px]">
                <Button size="sm" variant="primary" onPress={() => setRetry((value) => value + 1)}>
                  重试画面
                </Button>
                <Button size="sm" variant="secondary" onPress={() => void handleExit()}>
                  断开连接
                </Button>
              </div>
            ) : null}
          </section>
        ) : null}

        {/* 46pt Host Safety Orb trigger — flat neutral circular surface */}
        {config.show_host_floating_orb ? (
          <Button
            isIconOnly
            variant="ghost"
            onPress={onOpenSafetyOrb}
            aria-label="演示被控安全小浮窗"
            className={`absolute top-[48px] right-[12px] z-20 p-0 ${safetyOrbSurface()}`}
          >
            <BrandLogo size={24} />
          </Button>
        ) : null}
      </main>
    </div>
  );
}
