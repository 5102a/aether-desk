import { useAetherStore } from "@aetherdesk/core";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";
import { createDesktopRuntimeBridge, createInitialDemoApprovals } from "./bridge/desktop-bridge";
import { useViewerDial } from "./bridge/viewer-dial";
import * as chrome from "./bridge/window-chrome";
import { MacAccessStatus } from "./components/MacHostAccess";

/**
 * Production UI Acceptance Test Suite verifying AetherDesk Minimal UI v3.0 invariants
 * directly against rendered React components across all routes & state transitions.
 */
describe("web-desktop Minimal UI Acceptance", () => {
  beforeEach(async () => {
    // Allow renderToStaticMarkup to read live Zustand snapshots while preserving React Aria's useIsSSR().
    vi.spyOn(React, "useSyncExternalStore").mockImplementation(
      (_subscribe, getSnapshot, getServerSnapshot) => {
        if (getServerSnapshot && getServerSnapshot() === true && getSnapshot() === false) {
          return true as ReturnType<typeof getSnapshot>;
        }
        return getSnapshot();
      },
    );
    const bridge = createDesktopRuntimeBridge();
    const cfg = await bridge.loadConfig();
    const hub = await bridge.discoverAgents();
    useAetherStore.setState({
      activeTab: "workbench",
      selectedHostId: cfg.saved_hosts[0]?.id ?? null,
      pcInspectorOpen: true,
      pcInspectorTab: "overrides",
      activeViewer: null,
      liveTelemetry: null,
      immersiveMinimalDot: false,
      activeDisplayIndex: 0,
      pendingApprovals: createInitialDemoApprovals(),
      suspendedSessions: [],
      taskStreamOutputs: {},
    });
    useAetherStore.getState().hydrateConfig(cfg);
    useAetherStore.getState().setAgentHubSnapshot(hub);
    useViewerDial.setState({ pending: null });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders Workbench with flat 36px titlebar, simple 2-column device grid, and right 3-tab Inspector", () => {
    const html = renderToStaticMarkup(<App />);

    expect(html).toContain('role="switch"');
    // Pure 36px chrome with global Ctrl+K search and contextual inspector toggle
    expect(html).toContain("Ctrl+K");
    expect(html).toContain("收起配置");
    // 4 primary sidebar nav routes
    expect(html).toContain("工作台");
    expect(html).toContain("节点拓扑");
    expect(html).toContain("Agent 协作");
    expect(html).toContain("角色偏好");
    // 2-column balanced preview grid
    expect(html).toContain("@min-[660px]:grid-cols-2");
    expect(html).toContain("Studio MacBook Pro M4");
    expect(html).toContain("Lab-4090 Ubuntu Workstation");
    expect(html).toContain("设备离线待机");
    // No legacy glass backdrop on the app shell
    expect(html).not.toContain("glass-panel");
    // Right 3-tab single-device Inspector visible
    expect(html).toContain('aria-label="当前设备配置检查器"');
    expect(html).toContain("覆写");
    expect(html).toContain("遥测");
    expect(html).toContain("单机覆写生效中");
  });

  it("keeps both 36px headers clear of native macOS window buttons", async () => {
    const bridge = createDesktopRuntimeBridge();
    const host = useAetherStore.getState().config.saved_hosts[0];
    if (!host) throw new Error("missing test host");
    const session = await bridge.connectViewer(host.id, host.direct_addr, host.viewer_overrides);
    vi.spyOn(chrome, "windowChrome").mockReturnValue({
      native: true,
      mac: true,
      windows: false,
      inset: "pl-[88px]",
    });
    for (const activeViewer of [null, session]) {
      useAetherStore.setState({ activeViewer });
      const header = renderToStaticMarkup(<App />).match(/<header[^>]*>/)?.[0];
      expect(header).toContain("h-[36px]");
      expect(header).toContain("pl-[88px]");
    }
  });

  it("shows missing Mac permissions without requesting them on render or during control", () => {
    const request = vi.fn(async () => {});
    const access = { screen: true, keyboard: false };
    const hint = renderToStaticMarkup(<MacAccessStatus access={access} request={request} />);
    expect(hint).toContain("申请辅助功能");
    expect(hint).not.toContain("申请屏幕录制");
    const active = renderToStaticMarkup(
      <MacAccessStatus access={access} request={request} canRequest={false} />,
    );
    expect(active).not.toContain("申请辅助功能");
    expect(active).toContain("辅助功能待确认");
    expect(
      renderToStaticMarkup(
        <MacAccessStatus
          access={{ screen: true, keyboard: true }}
          request={request}
          warningsOnly
        />,
      ),
    ).toBe("");
    expect(request).not.toHaveBeenCalled();
  });

  it("keeps legacy read-only access visible across both viewer layouts and reconnection", async () => {
    const bridge = createDesktopRuntimeBridge();
    const host = useAetherStore.getState().config.saved_hosts[0];
    if (!host) throw new Error("missing test host");
    const session = await bridge.connectViewer(host.id);
    useAetherStore.getState().setActiveViewer({
      ...session,
      desktop_access: {
        input_control: false,
        audio: false,
        clipboard: false,
        privacy_screen: false,
      },
    });
    for (const minimal of [false, true]) {
      useAetherStore.getState().setImmersiveMinimalDot(minimal);
      expect(renderToStaticMarkup(<App />)).toContain("对方仅允许查看");
    }
    useAetherStore.getState().updateActiveViewerDisplays(session.displays, {
      ...session,
      desktop_access: {
        input_control: true,
        audio: false,
        clipboard: false,
        privacy_screen: false,
      },
    });
    expect(renderToStaticMarkup(<App />)).not.toContain("对方仅允许查看");
  });

  it("renders Topology with smooth Bezier routing curves and keeps right Inspector visible", () => {
    useAetherStore.getState().setActiveTab("topology");
    const html = renderToStaticMarkup(<App />);

    expect(html).toContain("节点路由拓扑");
    expect(html).toContain("M 50 50 Q");
    expect(html).toContain("UDP P2P 直连");
    expect(html).toContain("本机零信任网关");
    expect(html).toContain('aria-label="当前设备配置检查器"');
  });

  it("strictly hides right single-device Inspector on Agent Hub and Role Settings pages", () => {
    for (const route of ["agents", "settings"] as const) {
      useAetherStore.getState().setActiveTab(route);
      const html = renderToStaticMarkup(<App />);

      expect(html).not.toContain('aria-label="当前设备配置检查器"');
      expect(html).not.toContain("收起配置");
      expect(html).not.toContain("设备配置");
    }
  });

  it("switches to full-window immersive remote with one flat minimal control bar and no telemetry overlay", async () => {
    const bridge = createDesktopRuntimeBridge();
    const host = useAetherStore.getState().config.saved_hosts[0];
    expect(host).toBeDefined();
    if (!host) return;

    const session = await bridge.connectViewer(host.id, host.direct_addr, host.viewer_overrides);
    useAetherStore.getState().setActiveViewer(session);
    useAetherStore.getState().setLiveTelemetry({
      path_mode: "DirectP2p",
      delivery_mode: "P2pDatagramFec",
      rtt_ms: 4.8,
      fps: 60,
      bitrate_kbps: 4820,
      decode_ms: 1.9,
      packet_loss_pct: 0,
      fec_recoveries: 0,
      still_frames: 0,
    });

    const remoteHtml = renderToStaticMarkup(<App />);
    expect(remoteHtml).not.toContain('aria-label="主导航栏"');
    expect(remoteHtml).not.toContain('aria-label="当前设备配置检查器"');
    expect(remoteHtml).toContain("返回工作台");
    expect(remoteHtml).toContain(host.label);
    expect(remoteHtml).toContain("屏 1 · 主显示器");
    expect(remoteHtml).toContain("屏 2 · 扩展副屏");
    expect(remoteHtml).toContain("覆写中");
    expect(remoteHtml).toContain("断开连接");
    // Inline RTT/FPS only; no 8-row telemetry card, no glass island.
    expect(remoteHtml).toContain("4.8 ms · 60 fps");
    expect(remoteHtml).not.toContain("BITRATE");
    expect(remoteHtml).not.toContain("LOSS / FEC");
    expect(remoteHtml).not.toContain("收起顶栏");
    expect(remoteHtml).not.toContain("glass-panel");
    expect(remoteHtml.match(/<header/g)).toHaveLength(1);
  });

  it("renders a focused connecting screen with three-step progress and cancel", () => {
    const host = useAetherStore.getState().config.saved_hosts[0];
    expect(host).toBeDefined();
    if (!host) return;
    useViewerDial.setState({ pending: { id: host.id, cancelling: false } });
    const html = renderToStaticMarkup(<App />);
    expect(html).toContain('aria-label="正在连接"');
    expect(html).toContain("正在连接");
    expect(html).toContain(host.label);
    expect(html).toContain("核对设备与权限");
    expect(html).toContain("建立加密连接");
    expect(html).toContain("等待远端画面");
    expect(html).toContain("步骤 2 / 3");
    expect(html).toContain("取消连接");
    expect(html).not.toContain('aria-label="主导航栏"');
    useViewerDial.setState({ pending: null });
  });
});
