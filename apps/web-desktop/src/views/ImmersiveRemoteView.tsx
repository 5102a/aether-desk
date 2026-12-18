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
  TerminalWindow,
} from "@phosphor-icons/react";
import {
  type PointerEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
  type WheelEvent,
} from "react";
import { domButtonToPointerButton, domCodeToHidUsage } from "../bridge/hid-map";
import { BrandLogo } from "../components/BrandLogo";
import { TelemetryOverlay } from "../components/TelemetryOverlay";

interface ImmersiveRemoteViewProps {
  bridge: RuntimeBridge;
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
  const drainingRef = useRef(false);
  const [hasLiveFrame, setHasLiveFrame] = useState(false);

  const savedHost = viewer ? config.saved_hosts.find((h) => h.id === viewer.host_id) : undefined;
  const effective = resolveEffectiveViewerSettings(
    extractDefaultViewerSettings(config),
    savedHost?.viewer_overrides,
  );
  const hasOverride = hasAnyHostOverride(savedHost?.viewer_overrides);
  const currentDisplay = viewer
    ? (viewer.displays[activeDisplayIndex] ?? viewer.displays[0])
    : undefined;
  const currentDisplayId = currentDisplay?.id ?? 0;

  const drainLatestFrame = useCallback(async () => {
    if (drainingRef.current || !bridge.takeLatestFrame) return;
    drainingRef.current = true;
    try {
      const buf = await bridge.takeLatestFrame();
      if (!buf || buf.byteLength < 8) return;
      const header = new DataView(buf, 0, 8);
      const width = header.getUint32(0, true);
      const height = header.getUint32(4, true);
      if (width === 0 || height === 0 || buf.byteLength < 8 + width * height * 4) return;
      const canvas = canvasRef.current;
      if (!canvas) return;
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }
      const ctx = canvas.getContext("2d");
      if (!ctx) return;
      const rgba = new Uint8ClampedArray(buf, 8, width * height * 4);
      ctx.putImageData(new ImageData(rgba, width, height), 0, 0);
      setHasLiveFrame(true);
    } finally {
      drainingRef.current = false;
    }
  }, [bridge]);

  // Subscribe to native frame-ready signal and also run a low-overhead fallback poll when active.
  useEffect(() => {
    if (!viewer || !bridge.takeLatestFrame) return;
    setHasLiveFrame(false);
    const unsub = bridge.subscribeEvents?.({
      onViewerFrameReady: () => {
        void drainLatestFrame();
      },
    });
    const timer = window.setInterval(() => {
      void drainLatestFrame();
    }, 33);
    return () => {
      unsub?.();
      window.clearInterval(timer);
    };
  }, [viewer, bridge, drainLatestFrame]);

  // Forward physical keyboard events as USB HID usage codes unless view-only mode is active.
  useEffect(() => {
    if (!viewer || effective.view_only || !bridge.sendKey) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
      const hid = domCodeToHidUsage(e.code);
      if (hid == null) return;
      e.preventDefault();
      bridge.sendKey?.(hid, true);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
      const hid = domCodeToHidUsage(e.code);
      if (hid == null) return;
      e.preventDefault();
      bridge.sendKey?.(hid, false);
    };
    const onBlur = () => {
      bridge.releaseAllKeys?.();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
      bridge.releaseAllKeys?.();
    };
  }, [viewer, effective.view_only, bridge]);

  if (!viewer) return null;

  const mapCanvasPoint = (clientX: number, clientY: number): [number, number] | null => {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const x = Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
    const y = Math.min(1, Math.max(0, (clientY - rect.top) / rect.height));
    return [x, y];
  };

  const handlePointerMove = (e: PointerEvent<HTMLCanvasElement>) => {
    if (effective.view_only || !bridge.sendPointerMove) return;
    const pt = mapCanvasPoint(e.clientX, e.clientY);
    if (!pt) return;
    bridge.sendPointerMove(currentDisplayId, pt[0], pt[1], e.movementX, e.movementY);
  };

  const handlePointerDown = (e: PointerEvent<HTMLCanvasElement>) => {
    if (effective.view_only || !bridge.sendMouseButton) return;
    const pt = mapCanvasPoint(e.clientX, e.clientY);
    if (!pt) return;
    bridge.sendMouseButton(
      currentDisplayId,
      pt[0],
      pt[1],
      domButtonToPointerButton(e.button),
      true,
    );
  };

  const handlePointerUp = (e: PointerEvent<HTMLCanvasElement>) => {
    if (effective.view_only || !bridge.sendMouseButton) return;
    const pt = mapCanvasPoint(e.clientX, e.clientY);
    if (!pt) return;
    bridge.sendMouseButton(
      currentDisplayId,
      pt[0],
      pt[1],
      domButtonToPointerButton(e.button),
      false,
    );
  };

  const handleWheel = (e: WheelEvent<HTMLCanvasElement>) => {
    if (effective.view_only || !bridge.sendMouseWheel) return;
    const pt = mapCanvasPoint(e.clientX, e.clientY);
    if (!pt) return;
    bridge.sendMouseWheel(currentDisplayId, pt[0], pt[1], -e.deltaX / 120, -e.deltaY / 120);
  };

  const handleSelectDisplay = (idx: number, displayId: number) => {
    setActiveDisplayIndex(idx);
    void bridge.selectDisplay?.(displayId);
  };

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
          className="flex h-[36px] shrink-0 items-center justify-between gap-[8px] border-b border-white/12 bg-[#080d18]/95 px-[10px] select-none"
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
                  onPress={() => handleSelectDisplay(idx, disp.id)}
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
          onPointerMove={handlePointerMove}
          onPointerDown={handlePointerDown}
          onPointerUp={handlePointerUp}
          onWheel={handleWheel}
          onContextMenu={(e) => e.preventDefault()}
          className={`max-h-full max-w-full select-none ${hasLiveFrame ? "h-full w-full object-contain" : "hidden"}`}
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
            <Separator orientation="vertical" className="h-[12px] bg-white/15" />
            {viewer.displays.map((disp, idx) => (
              <Button
                key={disp.id}
                size="sm"
                variant={idx === activeDisplayIndex ? "secondary" : "ghost"}
                onPress={() => handleSelectDisplay(idx, disp.id)}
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

        {/* Shown while awaiting the first decoded IDR keyframe or in browser preview */}
        {!hasLiveFrame ? (
          <div className="grid w-full max-w-[960px] grid-cols-1 gap-[14px] p-[24px] md:grid-cols-2">
            <Card className="rounded-[14px] border border-white/12 bg-slate-950/75 p-[18px]">
              <div className="flex items-center justify-between gap-[8px]">
                <span className="flex min-w-0 items-center gap-[6px] text-[13.5px] font-semibold text-white">
                  <Monitor size={15} weight="regular" className="text-sky-400" />
                  <span className="truncate" title={viewer.host_name}>
                    全应用沉浸远控中 · {viewer.host_name}
                  </span>
                </span>
                <Chip
                  size="sm"
                  variant="soft"
                  color={effective.privacy_screen ? "warning" : "success"}
                >
                  {effective.privacy_screen ? "防窥黑屏已开启" : "远端屏幕可见"}
                </Chip>
              </div>
              <div className="tabular-telemetry text-[11.5px] text-sky-300">
                {currentDisplay?.name} · {viewer.codec} {viewer.bit_depth} {viewer.chroma}
              </div>
              <p className="m-0 text-[12px] leading-[1.55] text-slate-300">
                已建立端到端加密远控通道，正在等待远端首帧 IDR
                关键帧渲染；支持多屏顶栏切换与「收起顶栏」极简悬浮微点模式。
              </p>
              <div className="flex flex-wrap gap-[6px]">
                <Chip size="sm" variant="soft" color="default" className="tabular-telemetry">
                  画质：{effective.quality_preset} · {effective.target_fps}fps
                </Chip>
                <Chip size="sm" variant="soft" color="success" className="tabular-telemetry">
                  top_inset_px: {immersiveMinimalDot ? "0" : "36"}
                </Chip>
              </div>
            </Card>

            <Card className="rounded-[14px] border border-white/12 bg-slate-950/75 p-[18px]">
              <div className="flex items-center justify-between">
                <span className="flex items-center gap-[6px] text-[13px] font-semibold text-white">
                  <TerminalWindow size={15} weight="regular" className="text-emerald-400" />
                  原生解码与输入通道
                </span>
                <span className="tabular-telemetry text-[10.5px] text-slate-400">
                  {viewer.display_width}×{viewer.display_height}
                </span>
              </div>
              <pre className="tabular-telemetry m-0 overflow-x-auto text-[11px] leading-[1.6] text-emerald-300">
                {`BACKEND  ${bridge.platform}\n`}
                {`VIDEO    ${viewer.codec} ${viewer.bit_depth} · Waiting First IDR\n`}
                {`HID      ${effective.view_only ? "Read-Only Spectator" : "Mouse + USB HID Passthrough"}\n`}
                {`CRYPTO   Noise_IK E2EE · QUIC P2P`}
              </pre>
            </Card>
          </div>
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
        <TelemetryOverlay />
      </main>
    </div>
  );
}
