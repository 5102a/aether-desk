import { useAetherStore } from "@aetherdesk/core";
import { afterEach, expect, it, vi } from "vitest";
import { createDesktopRuntimeBridge } from "./desktop-bridge";
import { cancelDesktop, connectDesktop, useViewerDial } from "./viewer-dial";

afterEach(() => {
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
