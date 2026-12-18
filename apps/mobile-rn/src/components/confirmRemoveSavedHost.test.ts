import { DeskAppConfigSchema } from "@aetherdesk/contracts";
import { useAetherStore } from "@aetherdesk/core";
import type { AlertButton } from "react-native";
import { beforeEach, expect, it, vi } from "vitest";
import { getMobileRuntimeBridge } from "../native/AetherNativeBridge";
import { confirmRemoveSavedHost } from "./confirmRemoveSavedHost";

const { alert, native } = vi.hoisted(() => ({
  alert: vi.fn<(title: string, text: string, buttons: AlertButton[]) => void>(),
  native: {
    getLocalIdentity: async () => ({ device_name: "test" }),
    loadConfigJson: vi.fn<() => Promise<string>>(),
    saveConfigJson: vi.fn<(json: string) => Promise<boolean>>(),
  },
}));
vi.mock("react-native", () => ({
  Alert: { alert },
  NativeModules: { AetherNative: native },
  NativeEventEmitter: class {},
  Platform: { OS: "android" },
}));

const bridge = getMobileRuntimeBridge();
const state = useAetherStore.getState;
beforeEach(() => {
  vi.clearAllMocks();
  const config = DeskAppConfigSchema.parse({
    saved_hosts: [
      { id: "first", label: "同名" },
      { id: "second", label: "同名" },
    ],
  });
  state().hydrateConfig(config);
  state().setSelectedHostId("first");
  native.saveConfigJson.mockImplementation(async (json) => {
    native.loadConfigJson.mockResolvedValue(json);
    return true;
  });
});

function promptRemoval() {
  const first = state().config.saved_hosts[0];
  if (!first) throw new Error("missing host fixture");
  confirmRemoveSavedHost(first, bridge);
  expect(alert.mock.calls[0]?.[1]).toContain("同名\n设备 ID：first\n\n");
  return alert.mock.calls[0]?.[2] ?? [];
}

it("cancels without changing the selection or writing storage", () => {
  const cancel = promptRemoval().find((b) => b.style === "cancel");
  expect(cancel).toBeDefined();
  cancel?.onPress?.();
  expect(state().selectedHostId).toBe("first");
  expect(native.saveConfigJson).not.toHaveBeenCalled();
});

it("persists only the confirmed removal after an earlier slow write", async () => {
  let release = () => {};
  const wait = new Promise<void>((resolve) => {
    release = resolve;
  });
  native.saveConfigJson.mockImplementationOnce(async (json) => {
    await wait;
    native.loadConfigJson.mockResolvedValue(json);
    return true;
  });
  const pending = bridge.saveConfig(state().config);
  const removal = promptRemoval()
    .find((b) => b.style === "destructive")
    ?.onPress?.();
  release();
  await Promise.all([pending, removal]);
  expect(state().selectedHostId).toBe("second");
  expect((await bridge.loadConfig()).saved_hosts.map((h) => h.id)).toEqual(["second"]);
});

it("keeps the selected device on failure and allows retry", async () => {
  state().upsertHostProbe({ id: "first", online: true, rtt_ms: 4 });
  native.saveConfigJson.mockRejectedValueOnce(new Error("disk full"));
  await promptRemoval()
    .find((b) => b.style === "destructive")
    ?.onPress?.();
  expect(alert.mock.calls[1]?.[0]).toContain("失败");
  expect(state().selectedHostId).toBe("first");
  expect(state().config.saved_hosts).toHaveLength(2);
  expect(state().hostProbes.first?.online).toBe(true);
  alert.mockClear();
  await promptRemoval()
    .find((b) => b.style === "destructive")
    ?.onPress?.();
  expect(state().selectedHostId).toBe("second");
});
