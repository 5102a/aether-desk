import {
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  type RuntimeBridge,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import { safetyOrbSurface } from "@aetherdesk/ui-shared";
import { Button, Card, Chip, Separator } from "@heroui/react";
import {
  ArrowLeft,
  ArrowsInSimple,
  ArrowsOut,
  Monitor,
  Power,
  SlidersHorizontal,
} from "@phosphor-icons/react";
import { useLayoutEffect, useRef, useState } from "react";
import { type FrameState, startViewerFrames } from "../bridge/viewer-frames";
import { bindViewerInput } from "../bridge/viewer-hid";
import { windowChrome } from "../bridge/window-chrome";
import { BrandLogo } from "../components/BrandLogo";
import { TelemetryOverlay } from "../components/TelemetryOverlay";

interface ImmersiveRemoteViewProps {
  bridge: RuntimeBridge;
  inputBlocked: boolean;
  privacyActive: boolean | null;
  onOpenControlCenter: () => void;
  onOpenSafetyOrb: () => void;
}

/**
 * 100% App-Wide Full-Window Immersive Remote Control Canvas (Final Edition, 100% HeroUI v3):
 * - Completely hides TitleBar, SidebarNav, Workbench, and Right DeviceInspector.
 * - Renders live binary decoded frames from Rust `take_latest_viewer_frame` IPC onto a native-fit
 *   HTML5 canvas with normalized mouse/wheel + USB HID keyboard passthrough.
 * - Exposes top 36px merged screen-switcher bar (or collapses into 99% pure-canvas floating micro-dot).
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
  const immersiveMinimalDot = useAetherStore((s) => s.immersiveMinimalDot);
  const toggleImmersiveMinimalDot = useAetherStore((s) => s.toggleImmersiveMinimalDot);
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
    <Chip size="sm" variant="soft" color="warning" className="shrink-0 text-amber-200">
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
    <div className="surface-always-dark flex h-screen w-screen flex-col overflow-hidden bg-[#070d19]">
      {/* Top 36px Merged Screen Switcher Bar (hidden when collapsed to micro-dot) */}
      {!immersiveMinimalDot ? (
        <header
          data-tauri-drag-region
          className={`flex h-[36px] shrink-0 items-center justify-between gap-[8px] border-b border-white/12 bg-[#080d18]/95 pr-[10px] select-none ${windowChrome().inset}`}
        >
          <div className="flex items-center gap-[8px]">
            <Button
              size="sm"
              variant="ghost"
              onPress={suspendActiveViewer}
              className="h-[26px] gap-[5px] rounded-[7px] px-[8px] text-[11.5px] text-slate-300 hover:bg-white/10 hover:text-white"
            >
              <ArrowLeft size={13} weight="regular" />
              <span>返回工作台</span>
            </Button>
            <Separator orientation="vertical" className="h-[14px] bg-white/15" />
            <span className="h-[7px] w-[7px] rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]" />
            <span
              className="max-w-[180px] truncate text-[12px] font-semibold text-white"
              title={viewer.host_name}
            >
              {viewer.host_name}
            </span>
            {mode}
          </div>

          {/* Multi-Screen Switcher Tabs (HeroUI Buttons) */}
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
                      ? "h-[26px] gap-[6px] rounded-[7px] border border-white/20 bg-white/12 px-[10px] text-[11.5px] text-white"
                      : "h-[26px] gap-[6px] rounded-[7px] px-[10px] text-[11.5px] text-slate-400 hover:bg-white/8 hover:text-slate-200"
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
                  <span className="tabular-telemetry hidden text-[10px] opacity-80 @min-[320px]:inline">
                    {disp.width}×{disp.height}
                  </span>
                </Button>
              );
            })}
          </div>

          <div className="flex items-center gap-[6px]">
            {liveTelemetry ? (
              <Chip
                size="sm"
                variant="soft"
                color="success"
                className="tabular-telemetry text-emerald-300"
              >
                {liveTelemetry.rtt_ms.toFixed(1)} ms · {Math.round(liveTelemetry.fps)} fps
              </Chip>
            ) : null}

            <Button
              size="sm"
              variant="secondary"
              onPress={onOpenControlCenter}
              className="h-[26px] gap-[5px] rounded-[7px] px-[9px] text-[11.5px]"
            >
              <SlidersHorizontal size={13} weight="regular" />
              <span>{hasOverride ? "覆写中" : "控制"}</span>
            </Button>

            <Button
              size="sm"
              variant="ghost"
              onPress={toggleImmersiveMinimalDot}
              aria-label="收起顶栏为极简悬浮微点"
              className="h-[26px] gap-[4px] rounded-[7px] px-[8px] text-[11.5px] text-sky-300 hover:bg-white/10"
            >
              <ArrowsInSimple size={13} weight="regular" />
              <span>收起顶栏</span>
            </Button>

            <Button
              size="sm"
              variant="danger-soft"
              onPress={() => void handleExit()}
              className="h-[26px] gap-[5px] rounded-[7px] px-[9px] text-[11.5px] text-red-300"
            >
              <Power size={13} weight="regular" />
              <span>退出</span>
            </Button>
          </div>
        </header>
      ) : null}

      {/* Live Decoded Remote Video Surface */}
      <main className="relative flex flex-1 flex-col items-center justify-center overflow-hidden bg-[radial-gradient(circle_at_72%_24%,rgba(56,189,248,0.16),transparent_46%),radial-gradient(circle_at_22%_78%,rgba(129,140,248,0.12),transparent_44%),linear-gradient(145deg,#070d19,#0d1930_52%,#091224)]">
        {/* Live Canvas Surface (fills viewport preserving remote aspect ratio) */}
        <canvas
          ref={canvasRef}
          tabIndex={-1}
          onContextMenu={(e) => e.preventDefault()}
          className={`max-h-full max-w-full touch-none select-none ${hasLiveFrame ? "h-full w-full object-contain" : "hidden"}`}
        />

        {/* Collapsed Floating Micro-Dot Control Pill (99% pure canvas immersion) */}
        {immersiveMinimalDot ? (
          <Card className="glass-panel absolute top-[10px] left-1/2 z-20 h-[34px] -translate-x-1/2 flex-row items-center gap-[4px] rounded-full border border-white/20 bg-slate-950/85 px-[8px] py-0 shadow-2xl">
            <Button
              size="sm"
              variant="ghost"
              onPress={suspendActiveViewer}
              className="h-[24px] gap-[4px] rounded-full px-[8px] text-[11px] text-slate-200 hover:bg-white/10"
            >
              <ArrowLeft size={12} weight="regular" />
              返回
            </Button>
            {mode}
            <Separator orientation="vertical" className="h-[12px] bg-white/15" />
            {viewer.displays.map((disp, idx) => (
              <Button
                key={disp.id}
                size="sm"
                variant={idx === activeDisplayIndex ? "secondary" : "ghost"}
                onPress={() => setActiveDisplayIndex(idx)}
                className={`h-[24px] rounded-full px-[8px] text-[11px] ${idx === activeDisplayIndex ? "bg-sky-100 text-slate-950" : "text-slate-200 hover:bg-white/10"}`}
              >
                屏{idx + 1}
              </Button>
            ))}
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              onPress={onOpenControlCenter}
              aria-label="控制中心"
              className="h-[24px] w-[24px] rounded-full text-slate-200 hover:bg-white/10"
            >
              <SlidersHorizontal size={12} weight="regular" />
            </Button>
            <Button
              size="sm"
              variant="ghost"
              onPress={toggleImmersiveMinimalDot}
              className="h-[24px] gap-[3px] rounded-full px-[8px] text-[11px] text-sky-300 hover:bg-white/10"
            >
              <ArrowsOut size={12} weight="regular" />
              顶栏
            </Button>
            <Button
              size="sm"
              variant="danger-soft"
              isIconOnly
              onPress={() => void handleExit()}
              aria-label="退出远控"
              className="h-[24px] w-[24px] rounded-full text-red-300"
            >
              <Power size={12} weight="regular" />
            </Button>
          </Card>
        ) : null}

        {!hasLiveFrame ? (
          <Card className="mx-[18px] flex w-full max-w-[440px] flex-col gap-[12px] rounded-[14px] border border-white/12 bg-slate-950/75 p-[18px]">
            <div className="flex items-center gap-[8px] text-[15px] font-semibold text-white">
              <Monitor size={18} weight="regular" className="shrink-0 text-sky-400" />
              <span className="truncate">{viewer.host_name}</span>
              {privacyActive ? (
                <Chip size="sm" variant="soft" color="warning">
                  防窥已开启
                </Chip>
              ) : null}
            </div>
            <div role="status" className="text-[13px] leading-[1.55] text-slate-200">
              {reconnecting
                ? `连接中断，正在自动重连（${reconnecting}/3）…`
                : frameState === "timeout"
                  ? "已连接，但还没有画面。请检查对方的显示器是否可用，Mac 还需要允许屏幕录制。"
                  : frameState === "recovering"
                    ? "正在重新请求画面…"
                    : "已连接，正在等待首帧…"}
            </div>
            <div className="tabular-telemetry text-[11.5px] text-slate-400">
              {currentDisplay?.name} · {viewer.display_width}×{viewer.display_height} ·{" "}
              {viewer.codec}
              {bridge.platform === "web" ? (
                <span> · top_inset_px: {immersiveMinimalDot ? "0" : "36"}</span>
              ) : null}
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
          </Card>
        ) : null}

        {/* 46pt Host Safety Orb Trigger — HeroUI Icon Button */}
        {config.show_host_floating_orb ? (
          <Button
            isIconOnly
            variant="ghost"
            onPress={onOpenSafetyOrb}
            aria-label="演示被控安全小浮窗"
            className={`absolute top-[18px] right-[18px] z-20 p-0 transition-transform hover:scale-105 ${safetyOrbSurface()}`}
          >
            <BrandLogo size={26} />
          </Button>
        ) : null}

        {/* Bottom-Right 8-Line Pointer-Events-None Telemetry Overlay */}
        <TelemetryOverlay drawFps={drawFps} />
      </main>
    </div>
  );
}
