import { useAetherStore } from "@aetherdesk/core";
import { afterEach, expect, it, vi } from "vitest";
import { createDesktopRuntimeBridge } from "./desktop-bridge";
import { usePairing } from "./pairing";
import { cancelDesktop, connectDesktop, finishDesktop, useViewerDial } from "./viewer-dial";

afterEach(() => {
  usePairing.setState({}, true);
  useViewerDial.setState({ pending: null });
  useAetherStore.setState(useAetherStore.getInitialState(), true);
});

it("does not let a cancelled dial reopen the viewer or unlock a newer attempt", async () => {
  const bridge = createDesktopRuntimeBridge();
  const host = (await bridge.loadConfig()).saved_hosts[0];
  if (!host) throw new Error("missing demo host");
  const session = await bridge.connectViewer(host.id);
  let late = () => {};
  let done = () => {};
  bridge.connectViewer = vi
    .fn()
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          late = () => resolve(session);
        }),
    )
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          done = () => resolve(session);
        }),
    );
  const first = connectDesktop(bridge, host);
  await connectDesktop(bridge, host);
  expect(bridge.connectViewer).toHaveBeenCalledTimes(1);
  await cancelDesktop(bridge);
  const second = connectDesktop(bridge, host);
  late();
  await first;
  expect(useAetherStore.getState().activeViewer).toBeNull();
  expect(useViewerDial.getState().pending?.id).toBe(host.id);
  done();
  await second;
  expect(useViewerDial.getState().pending).toBeNull();
  expect(useAetherStore.getState().activeViewer?.host_id).toBe(host.id);
});

it("suppresses a late cancellation but surfaces a genuine failure", async () => {
  const bridge = createDesktopRuntimeBridge();
  const host = (await bridge.loadConfig()).saved_hosts[0];
  if (!host) throw new Error("missing demo host");
  bridge.connectViewer = vi
    .fn()
    .mockRejectedValueOnce("已取消连接")
    .mockRejectedValueOnce(new Error("网络不可达"));
  await connectDesktop(bridge, host);
  expect(useAetherStore.getState().viewerError).toBeNull();
  await connectDesktop(bridge, host);
  expect(useAetherStore.getState().viewerError).toBe("网络不可达");
});

it.each([false, true])(
  "drops stale grants and presence after a live revocation (suspended=%s)",
  async (suspended) => {
    const bridge = createDesktopRuntimeBridge();
    const state = useAetherStore.getState();
    const cfg = await bridge.loadConfig();
    state.hydrateConfig(cfg);
    const host = cfg.saved_hosts[0];
    if (!host) throw new Error("missing test host");
    const session = await bridge.connectViewer(host.id);
    state.setActiveViewer(session);
    usePairing.setState({ [host.id]: "accepted" });
    state.upsertHostProbe({
      id: host.id,
      online: true,
      rtt_ms: 1,
      os: null,
      path_mode: null,
      privacy_active: false,
    });
    if (suspended) state.suspendActiveViewer();
    finishDesktop("远端拒绝连接（未在被控端授权列表中）");
    expect(useAetherStore.getState().activeViewer).toBeNull();
    expect(useAetherStore.getState().suspendedSessions.some((pod) => pod.kind === "remote")).toBe(
      false,
    );
    expect(useAetherStore.getState().hostProbes[host.id]?.online).toBe(false);
    expect(usePairing.getState()[host.id]).toBe("failed");
    expect(useAetherStore.getState().config.saved_hosts).toHaveLength(cfg.saved_hosts.length);
  },
);

it("retains a grant on manual exit", async () => {
  const bridge = createDesktopRuntimeBridge();
  const state = useAetherStore.getState();
  state.hydrateConfig(await bridge.loadConfig());
  const host = useAetherStore.getState().config.saved_hosts[0];
  if (!host) throw new Error("missing test host");
  state.setActiveViewer(await bridge.connectViewer(host.id));
  usePairing.setState({ [host.id]: "accepted" });
  finishDesktop("已主动断开连接");
  expect(usePairing.getState()[host.id]).toBe("accepted");
  expect(useAetherStore.getState().viewerError).toBeNull();
});
