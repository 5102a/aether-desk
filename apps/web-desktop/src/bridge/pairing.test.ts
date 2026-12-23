import { useAetherStore } from "@aetherdesk/core";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, expect, it, vi } from "vitest";
import { afterSave, queuePairing, usePairing } from "./pairing";

vi.mock("./desktop-bridge", () => ({ isTauriRuntime: () => true }));
vi.mock("../components/Notifications", () => ({ notify: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {}, invoke: vi.fn() }));
afterEach(() => {
  vi.clearAllMocks();
  usePairing.setState({}, true);
  useAetherStore.setState(useAetherStore.getInitialState(), true);
});
it("does not auto-request on startup or failed saves, and submits exactly once after import", async () => {
  const id = "a".repeat(64);
  const store = useAetherStore.getState();
  store.upsertSavedHost({
    id,
    label: "fixture",
    direct_addr: "",
    mac_address: "",
    last_os: "",
    viewer_overrides: {},
    agent_discovery_enabled: false,
  });
  const hosts = [{ id }];
  afterSave(hosts, true);
  queuePairing(id);
  afterSave(hosts, false);
  expect(invoke).not.toHaveBeenCalled();
  queuePairing(id);
  vi.mocked(invoke).mockImplementation(async (_name, args) => {
    (args as { progress: { onmessage: () => void } }).progress.onmessage();
    return "declined";
  });
  afterSave(hosts, true);
  expect(usePairing.getState()[id]).toBe("pending");
  afterSave(hosts, true);
  await Promise.resolve();
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(usePairing.getState()[id]).toBe("declined");
  expect(useAetherStore.getState().config.allowed_peers).toHaveLength(0);
});
