import { PeerEntrySchema, pairingDefaultPermissions, pairingState } from "@aetherdesk/contracts";
import { useAetherStore } from "@aetherdesk/core";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, expect, it, vi } from "vitest";
import {
  afterSave,
  cancelPairing,
  queuePairing,
  requestPairing,
  usePairing,
  waiting,
} from "./pairing";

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

it("cancels a pending application without granting anything and permits retry", async () => {
  const id = "b".repeat(64);
  useAetherStore.getState().upsertSavedHost({
    id,
    label: "fixture",
    direct_addr: "",
    mac_address: "",
    last_os: "",
    viewer_overrides: {},
    agent_discovery_enabled: false,
  });
  let finish = () => {};
  vi.mocked(invoke).mockImplementation(async (name, args) => {
    if (name === "cancel_pairing") return;
    (args as { progress: { onmessage: () => void } }).progress.onmessage();
    return new Promise<null>((resolve) => {
      finish = () => resolve(null);
    });
  });
  const pending = requestPairing(id);
  await cancelPairing("other");
  expect(usePairing.getState()[id]).toBe("pending");
  await cancelPairing(id);
  expect(invoke).toHaveBeenCalledWith("cancel_pairing", { hostId: id });
  expect(waiting(usePairing.getState()[id])).toBe(true);
  await requestPairing(id);
  expect(invoke).toHaveBeenCalledTimes(2);
  finish();
  await pending;
  expect(usePairing.getState()[id]).toBe("cancelled");
  expect(waiting(usePairing.getState()[id])).toBe(false);
  expect(useAetherStore.getState().config.allowed_peers).toHaveLength(0);
  vi.mocked(invoke).mockResolvedValueOnce("declined");
  await requestPairing(id);
  expect(usePairing.getState()[id]).toBe("declined");
});

it("keeps legacy limits, expiry and management rights distinct from connection pairing", () => {
  // Missing `permissions` fails closed to zero capability, so it is not connectable.
  const legacy = PeerEntrySchema.parse({ id: "a".repeat(64), label: "test" });
  expect(pairingState(legacy)).toBe("restricted");
  expect(legacy.permissions.desktop_view).toBe(false);

  const peer = PeerEntrySchema.parse({
    id: "a".repeat(64),
    label: "test",
    permissions: pairingDefaultPermissions(),
  });
  expect(pairingState(peer)).toBe("paired");
  expect(peer.permissions.desktop_view).toBe(true);
  expect(peer.permissions.power_control).toBe(false);
  expect(peer.permissions.audit_read).toBe(false);
  // Paired identity is decoupled from holding every connection service.
  for (const key of [
    "input_control",
    "clipboard",
    "audio",
    "file_transfer",
    "port_forward",
    "remote_terminal",
    "privacy_screen",
    "agent_hub",
  ] as const) {
    expect(pairingState({ ...peer, permissions: { ...peer.permissions, [key]: true } })).toBe(
      "paired",
    );
    expect(pairingState({ ...peer, permissions: { ...peer.permissions, [key]: false } })).toBe(
      "paired",
    );
  }
  // Revoking the only granted capability makes the record unconnectable.
  expect(pairingState({ ...peer, permissions: { ...peer.permissions, desktop_view: false } })).toBe(
    "restricted",
  );
  expect(pairingState({ ...peer, expires_at_unix: 100 }, 99)).toBe("paired");
  expect(pairingState({ ...peer, expires_at_unix: 100 }, 100)).toBe("expired");
});
