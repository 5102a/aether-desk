import { DeskAppConfigSchema, pairingDefaultPermissions } from "@aetherdesk/contracts";
import { expect, it, vi } from "vitest";
import {
  getMobileHostMeta,
  getMobileRuntimeBridge,
  mobileSessionStats,
} from "./AetherNativeBridge";

const native = vi.hoisted(() => ({
  getLocalIdentity: async () => ({ device_name: "test" }),
  connectViewer: vi.fn().mockResolvedValue({ host_id: "peer" }),
  updateQuality: vi.fn().mockResolvedValue(true),
  selectDisplay: vi.fn().mockResolvedValue(false),
  setViewOnly: vi.fn().mockResolvedValue(false),
  startHost: vi.fn(),
  probeHost: vi.fn(),
  request: vi.fn().mockResolvedValue("denied"),
  check: vi.fn().mockResolvedValue(false),
  toast: vi.fn(),
  platform: { OS: "android", Version: 36 },
  loadConfigJson: vi.fn<() => Promise<string>>(),
  saveConfigJson: async () => true,
}));
vi.mock("react-native", () => ({
  NativeModules: { AetherNative: native },
  NativeEventEmitter: class {},
  Platform: native.platform,
  PermissionsAndroid: {
    check: native.check,
    request: native.request,
    RESULTS: { GRANTED: "granted" },
  },
  ToastAndroid: { show: native.toast, LONG: 1 },
}));
const bridge = getMobileRuntimeBridge();

it("keeps online probes separate from viewer measurements", () => {
  const host = DeskAppConfigSchema.parse({
    saved_hosts: [{ id: "peer", label: "Desk", direct_addr: "192.0.2.3" }],
  }).saved_hosts[0];
  if (!host) throw new Error("Missing host");
  const meta = getMobileHostMeta(
    host,
    {
      enabled: true,
      local_endpoint_id: "self",
      local_device_name: "Phone",
      gateway_url: null,
      local_agents: [],
      remote_peers: [],
      recent_tasks: [],
    },
    { peer: { id: "peer", online: true, rtt_ms: 4.5 } },
  );
  expect(meta).toMatchObject({ online: true, rttMs: 4.5, status: "探测在线", pathLabel: null });
  expect(meta).not.toHaveProperty("fps");
  expect(meta).not.toHaveProperty("codecLabel");
  expect(mobileSessionStats(null)).toBe("等待会话遥测");
  expect(
    mobileSessionStats({
      path_mode: "DirectP2p",
      delivery_mode: "P2pDatagramFec",
      rtt_ms: 6.7,
      fps: 37,
      bitrate_kbps: 3200,
      decode_ms: 0,
      packet_loss_pct: 0,
      fec_recoveries: 0,
      still_frames: 0,
    }),
  ).toBe("6.7 ms · 37 fps · 3.20 Mbps");
});

it("preserves the other live quality parameter on partial changes", async () => {
  await bridge.connectViewer("peer", "", { target_fps: 30 });
  await bridge.updateSessionOverrides?.({ quality_preset: "BandwidthSaver" });
  expect(native.updateQuality).toHaveBeenCalledWith("BandwidthSaver", 30);
  await bridge.updateSessionOverrides?.({ target_fps: 45 });
  expect(native.updateQuality).toHaveBeenLastCalledWith("BandwidthSaver", 45);
});

it("reports rejected native operations", async () => {
  await expect(bridge.selectDisplay?.(3)).rejects.toThrow();
  await expect(bridge.updateSessionOverrides?.({ view_only: true })).rejects.toThrow();
});

it("never requests projection with an empty whitelist", async () => {
  await expect(bridge.startHost()).rejects.toThrow(/白名单/);
  expect(native.startHost).not.toHaveBeenCalled();
});

it("excludes control-only peers and admits a desktop viewer without input access", async () => {
  const blocked = {
    id: "a".repeat(64),
    label: "blocked",
    permissions: { desktop_view: false, input_control: true },
  };
  const viewer = {
    id: "b".repeat(64),
    label: "viewer",
    permissions: { desktop_view: true, input_control: false },
  };
  await bridge.saveConfig(DeskAppConfigSchema.parse({ allowed_peers: [blocked] }));
  await expect(bridge.startHost()).rejects.toThrow(/白名单/);
  expect(native.startHost).not.toHaveBeenCalled();
  await bridge.saveConfig(DeskAppConfigSchema.parse({ allowed_peers: [blocked, viewer] }));
  await bridge.startHost();
  expect(native.startHost).toHaveBeenCalledWith(expect.any(String), "", [viewer.id]);
});

it("does not promote missing Android permissions or unverifiable peers", async () => {
  native.loadConfigJson.mockResolvedValue(
    JSON.stringify({
      allowed_peers: [
        { id: "1".repeat(64), label: "legacy" },
        {
          id: "2".repeat(64),
          label: "expired",
          permissions: { desktop_view: true },
          expires_at_unix: 1,
        },
        {
          id: "3".repeat(64),
          label: "bound",
          permissions: { desktop_view: true },
          bound_nic_mac: "aa:bb:cc:dd:ee:ff",
        },
        { id: "4".repeat(64), label: "read", permissions: { desktop_view: true } },
      ],
    }),
  );
  const config = await bridge.loadConfig();
  expect(config.allowed_peers[0]?.permissions.desktop_view).toBe(false);
  expect(config.allowed_peers[3]?.permissions.input_control).toBe(false);
  await bridge.startHost();
  expect(native.startHost).toHaveBeenLastCalledWith(expect.any(String), "", ["4".repeat(64)]);
});
it("rejects duplicate normalized identities", async () => {
  await bridge.saveConfig(
    DeskAppConfigSchema.parse({
      allowed_peers: [
        { id: "a".repeat(64), label: "one" },
        { id: "A".repeat(64), label: "two" },
      ],
    }),
  );
  await expect(bridge.startHost()).rejects.toThrow(/重复/);
});

it("requests Android 17 LAN access for local viewers and hosting only, with relay fallback", async () => {
  const allowed_peers = [
    { id: "a".repeat(64), label: "viewer", permissions: pairingDefaultPermissions() },
  ];
  await bridge.saveConfig(DeskAppConfigSchema.parse({ allowed_peers, relay_url: "" }));
  await bridge.connectViewer("peer", "10.0.0.1:1234");
  native.platform.Version = 37;
  await bridge.connectViewer("peer", "203.0.113.12:1234");
  await bridge.connectViewer("peer", "");
  expect(native.request).not.toHaveBeenCalled();
  await expect(bridge.connectViewer("peer", "192.168.1.2:1234")).rejects.toThrow(/局域网/);
  await expect(bridge.startHost()).rejects.toThrow(/局域网/);
  expect(native.request).toHaveBeenCalledWith("android.permission.ACCESS_LOCAL_NETWORK");
  await bridge.saveConfig(
    DeskAppConfigSchema.parse({ allowed_peers, relay_url: "https://relay.example.com" }),
  );
  await bridge.connectViewer("peer", "[fd12::1]:1234");
  expect(native.connectViewer.mock.lastCall?.[1]).toBe("");
  expect(native.toast).toHaveBeenCalled();
  native.request.mockResolvedValueOnce("granted");
  await bridge.connectViewer("peer", "172.20.10.2:1234");
  expect(native.connectViewer.mock.lastCall?.[1]).toBe("172.20.10.2:1234");
  native.check.mockResolvedValue(true);
  await bridge.startHost();
  expect(native.request).toHaveBeenCalledTimes(4);
  native.platform.Version = 36;
});

it("skips blocked LAN probes in background and requests once on manual refresh", async () => {
  native.platform.Version = 37;
  native.check.mockResolvedValue(false);
  native.request.mockClear();
  await bridge.saveConfig(
    DeskAppConfigSchema.parse({
      saved_hosts: [
        { id: "local", label: "LAN", direct_addr: "192.168.1.3:1234" },
        { id: "public", label: "WAN", direct_addr: "203.0.113.20:1234" },
      ],
    }),
  );
  await bridge.probeHosts?.();
  expect(native.request).not.toHaveBeenCalled();
  expect(native.probeHost).toHaveBeenCalledTimes(1);
  expect(native.probeHost.mock.lastCall?.[0]).toBe("public");
  await expect(bridge.probeHosts?.(true)).rejects.toThrow(/局域网/);
  expect(native.request).toHaveBeenCalledTimes(1);
  expect(native.probeHost).toHaveBeenCalledTimes(2);
  native.request.mockResolvedValueOnce("granted");
  await bridge.probeHosts?.(true);
  expect(native.probeHost).toHaveBeenCalledWith("local", "192.168.1.3:1234", "", "");
  native.platform.Version = 36;
});

it("times out a stalled manifest body, aborts it and allows a fresh check", async () => {
  vi.useFakeTimers();
  const fetcher = vi
    .fn()
    .mockResolvedValueOnce({ ok: true, json: () => new Promise(() => {}) })
    .mockResolvedValueOnce({ ok: true, json: async () => ({ version: "1.0.0", tag: "v1.0.0" }) });
  vi.stubGlobal("fetch", fetcher);
  try {
    const pending = expect(bridge.checkForUpdate?.()).rejects.toThrow(/超时.*重试/);
    await vi.advanceTimersByTimeAsync(20000);
    await pending;
    expect(fetcher.mock.calls[0]?.[1].signal.aborted).toBe(true);
    await expect(bridge.checkForUpdate?.()).resolves.toMatchObject({
      latest_tag: "v1.0.0",
      update_available: true,
    });
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it("aborts a stalled connection before headers and clears the timeout on HTTP errors", async () => {
  vi.useFakeTimers();
  const fetcher = vi
    .fn()
    .mockReturnValueOnce(new Promise(() => {}))
    .mockResolvedValueOnce({ ok: false, status: 503 });
  vi.stubGlobal("fetch", fetcher);
  try {
    const pending = expect(bridge.checkForUpdate?.()).rejects.toThrow(/超时.*重试/);
    await vi.advanceTimersByTimeAsync(19999);
    expect(fetcher.mock.calls[0]?.[1].signal.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await pending;
    expect(fetcher.mock.calls[0]?.[1].signal.aborted).toBe(true);
    await expect(bridge.checkForUpdate?.()).rejects.toThrow(/HTTP 503/);
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});
