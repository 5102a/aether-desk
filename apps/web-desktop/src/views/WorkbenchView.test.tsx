import { useAetherStore } from "@aetherdesk/core";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import { createDesktopRuntimeBridge } from "../bridge/desktop-bridge";
import { WorkbenchView } from "./WorkbenchView";

afterEach(() => {
  vi.restoreAllMocks();
  useAetherStore.setState(useAetherStore.getInitialState(), true);
});

it("offers a distinct delete action for each saved device even when names match", async () => {
  const bridge = createDesktopRuntimeBridge();
  const config = await bridge.loadConfig();
  const label = "同名设备".repeat(20);
  const hosts = config.saved_hosts.map((host) => ({ ...host, label }));
  expect(hosts.length).toBeGreaterThan(1);
  useAetherStore.getState().hydrateConfig({ ...config, saved_hosts: hosts });
  // Read the hydrated store during SSR while preserving React Aria's server snapshot.
  vi.spyOn(React, "useSyncExternalStore").mockImplementation(
    (_subscribe, getSnapshot, getServerSnapshot) =>
      getServerSnapshot?.() === true ? true : getSnapshot(),
  );

  const html = renderToStaticMarkup(<WorkbenchView bridge={bridge} onOpenPairModal={vi.fn()} />);
  for (const host of hosts) {
    expect(html).toContain(`aria-label="删除设备 ${label}（${host.id}）"`);
  }
});

it("offers resume and end only for the suspended viewer", async () => {
  const bridge = createDesktopRuntimeBridge();
  const config = await bridge.loadConfig();
  const store = useAetherStore.getState();
  store.hydrateConfig(config);
  const host = config.saved_hosts[0];
  if (!host) throw new Error("Missing demo host");
  store.setActiveViewer(await bridge.connectViewer(host.id));
  store.suspendActiveViewer();
  vi.spyOn(React, "useSyncExternalStore").mockImplementation(
    (_subscribe, getSnapshot, getServerSnapshot) =>
      getServerSnapshot?.() === true ? true : getSnapshot(),
  );
  const render = () =>
    renderToStaticMarkup(<WorkbenchView bridge={bridge} onOpenPairModal={vi.fn()} />);
  expect(render().match(/继续远控/g)).toHaveLength(1);
  expect(render()).toContain("结束远控");
  expect(render()).toContain("等待遥测");
  store.setLiveTelemetry({
    path_mode: "RelayFallback",
    delivery_mode: "RelayCancellableStream",
    rtt_ms: 12.5,
    fps: 37,
    bitrate_kbps: 2300,
    decode_ms: 1,
    packet_loss_pct: 0,
    fec_recoveries: 0,
    still_frames: 0,
  });
  expect(render().match(/37 fps/g)).toHaveLength(1);
  store.disconnectViewerSession();
  expect(render()).not.toContain("继续远控");
  store.upsertHostProbe({ id: host.id, online: true, rtt_ms: 9.3 });
  const probed = render();
  expect(probed).toContain("探测在线");
  expect(probed).toContain("9.3 ms");
  expect(probed).not.toMatch(/LIVE|\d+ fps|HEVC|UDP P2P|QUIC Relay/i);
});
