import { beforeEach, describe, expect, it } from "vitest";
import {
  buildPairUri,
  compactEndpointId,
  hasAnyHostOverride,
  isNewerSemver,
  parsePairUri,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "../src/index";

const SAMPLE_ENDPOINT_ID = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

describe("@aetherdesk/core", () => {
  beforeEach(() => {
    useAetherStore.setState(useAetherStore.getInitialState(), true);
  });

  it("round-trips aether://connect invite URIs", () => {
    const uri = buildPairUri({
      endpoint_id: SAMPLE_ENDPOINT_ID,
      label: "Win4090 Studio",
      direct_addr: "192.0.2.20:4433",
      relay_url: "https://relay.example.com",
      mac_address: "AA:BB:CC:DD:EE:FF",
    });
    expect(uri.startsWith("aether://connect?")).toBe(true);

    const parsed = parsePairUri(uri);
    expect(parsed.endpoint_id).toBe(SAMPLE_ENDPOINT_ID);
    expect(parsed.label).toBe("Win4090 Studio");
    expect(parsed.direct_addr).toBe("192.0.2.20:4433");
    expect(compactEndpointId(parsed.endpoint_id)).toBe("01234567…cdef");
  });

  it("honors Host defaults first and PerHostViewerOverrides on subsequent connections", () => {
    const hostDefaults = {
      quality_preset: "CodingSharp" as const,
      target_fps: 60,
      display_scale_mode: "fit" as const,
      enable_audio: true,
      enable_clipboard_sync: true,
      privacy_screen: true,
      view_only: false,
    };

    expect(hasAnyHostOverride({})).toBe(false);
    expect(resolveEffectiveViewerSettings(hostDefaults, {})).toEqual(hostDefaults);

    const overrides = {
      privacy_screen: false,
      target_fps: 120,
      view_only: true,
    };
    expect(hasAnyHostOverride(overrides)).toBe(true);

    const effective = resolveEffectiveViewerSettings(hostDefaults, overrides);
    expect(effective.privacy_screen).toBe(false);
    expect(effective.target_fps).toBe(120);
    expect(effective.view_only).toBe(true);
    expect(effective.quality_preset).toBe("CodingSharp");
    // Host defaults must remain untouched.
    expect(hostDefaults.privacy_screen).toBe(true);
  });

  it("forgets the last device, including its probe, and ignores late results", () => {
    const store = useAetherStore.getState();
    const id = SAMPLE_ENDPOINT_ID;
    store.hydrateConfig({
      ...store.config,
      saved_hosts: [
        {
          id,
          label: "Desk",
          direct_addr: "",
          mac_address: "",
          last_os: "Windows",
          viewer_overrides: { view_only: true },
          agent_discovery_enabled: true,
        },
      ],
    });
    const probe = { id, online: true, rtt_ms: 3 };
    store.upsertHostProbe(probe);
    expect(useAetherStore.getState().hostProbes[id]).toEqual(probe);
    const peers = useAetherStore.getState().config.allowed_peers;
    store.removeSavedHost(id);
    store.upsertHostProbe(probe);
    const after = useAetherStore.getState();
    expect(after.hostProbes[id]).toBeUndefined();
    expect(after.selectedHostId).toBeNull();
    expect(after.config.saved_hosts).toEqual([]);
    expect(after.config.allowed_peers).toBe(peers);
  });

  it("stores per-host viewer overrides cleanly without touching other saved hosts", () => {
    const store = useAetherStore.getState();
    store.upsertSavedHost({
      id: SAMPLE_ENDPOINT_ID,
      label: "Studio Host",
      direct_addr: "192.0.2.10:4433",
      mac_address: "",
      last_os: "Windows",
      viewer_overrides: {},
      agent_discovery_enabled: true,
    });
    store.updateHostViewerOverrides(SAMPLE_ENDPOINT_ID, {
      privacy_screen: true,
      quality_preset: "Smooth",
    });

    const host = useAetherStore
      .getState()
      .config.saved_hosts.find((h) => h.id === SAMPLE_ENDPOINT_ID);
    expect(host?.viewer_overrides.privacy_screen).toBe(true);
    expect(host?.viewer_overrides.quality_preset).toBe("Smooth");

    store.clearHostViewerOverrides(SAMPLE_ENDPOINT_ID);
    const cleared = useAetherStore
      .getState()
      .config.saved_hosts.find((h) => h.id === SAMPLE_ENDPOINT_ID);
    expect(hasAnyHostOverride(cleared?.viewer_overrides)).toBe(false);
  });

  it("tracks AI-native streaming outputs and zero-trust tool approvals", () => {
    const store = useAetherStore.getState();
    store.appendTaskStreamDelta("task-1", "Analyzing ");
    store.appendTaskStreamDelta("task-1", "workspace...");
    expect(useAetherStore.getState().taskStreamOutputs["task-1"]).toBe("Analyzing workspace...");

    store.enqueueToolApproval({
      request_id: "appr-1",
      task_id: "task-1",
      agent_id: "claude",
      source_device_name: "MacBook",
      target_device_name: "Win4090",
      action_kind: "remote_power",
      title: "Restart remote workstation",
      summary: "Agent requested graceful reboot after driver update",
      risk: "critical",
      requested_at_unix: 1_765_900_123,
      status: "pending",
    });
    store.resolveToolApproval("appr-1", "denied");
    expect(useAetherStore.getState().pendingApprovals[0]?.status).toBe("denied");
  });

  const viewer = {
    host_name: "MacBook Pro M4",
    host_id: SAMPLE_ENDPOINT_ID,
    codec: "Hevc",
    bit_depth: "Bit10",
    chroma: "Yuv444",
    still_rgb_enabled: true,
    display_width: 2560,
    display_height: 1440,
    displays: [{ id: 0, name: "Display 1", width: 2560, height: 1440, is_primary: true }],
  } satisfies NonNullable<ReturnType<typeof useAetherStore.getState>["activeViewer"]>;

  it("keeps a recovering session suspended and ignores stale recovery events", () => {
    const store = useAetherStore.getState();
    store.setActiveViewer(viewer);
    store.setViewerReconnecting(1);
    store.suspendActiveViewer();
    expect(store.resumeViewerSession(viewer.host_id)).toBe(true);
    expect(useAetherStore.getState().viewerReconnectAttempt).toBe(1);
    store.suspendActiveViewer();
    store.updateActiveViewerDisplays(viewer.displays, { ...viewer, host_id: "different" });
    expect(useAetherStore.getState().viewerReconnectAttempt).toBe(1);
    const resumed = {
      ...viewer,
      display_width: 1920,
      displays: viewer.displays.map((d) => ({ ...d, id: 4, width: 1920 })),
    };
    store.updateActiveViewerDisplays(resumed.displays, resumed);
    expect(useAetherStore.getState().viewerReconnectAttempt).toBe(0);
    expect(useAetherStore.getState().activeViewer).toBeNull();
    expect(store.resumeViewerSession(viewer.host_id)).toBe(true);
    expect(useAetherStore.getState().activeViewer?.display_width).toBe(1920);
    store.setViewerReconnecting(2);
    store.disconnectViewerSession();
    store.updateActiveViewerDisplays(resumed.displays, resumed);
    expect(useAetherStore.getState().viewerReconnectAttempt).toBe(0);
    expect(useAetherStore.getState().activeViewer).toBeNull();
    expect(useAetherStore.getState().suspendedSessions).toHaveLength(0);
  });

  it("distinguishes suspendActiveViewer (keeps session pod) from disconnectViewerSession", () => {
    const store = useAetherStore.getState();
    store.setActiveViewer(viewer);
    expect(useAetherStore.getState().suspendedSessions.length).toBe(1);

    // Suspending exits full-screen remote but preserves the session pod
    store.suspendActiveViewer();
    expect(useAetherStore.getState().activeViewer).toBeNull();
    expect(useAetherStore.getState().suspendedSessions.length).toBe(1);

    // Re-enter and fully disconnect removes the session pod
    const pod = useAetherStore.getState().suspendedSessions[0];
    if (pod?.sessionInfo) store.setActiveViewer(pod.sessionInfo);
    store.disconnectViewerSession();
    expect(useAetherStore.getState().activeViewer).toBeNull();
    expect(useAetherStore.getState().suspendedSessions.length).toBe(0);
  });

  it("drops a disconnected background viewer while keeping agent sessions", () => {
    const store = useAetherStore.getState();
    const agent = {
      kind: "agent" as const,
      id: "agent",
      hostId: "A",
      title: "task",
      badge: "",
      subtitle: "",
      meta: "",
    };
    store.upsertSuspendedSession(agent);
    store.setActiveViewer(viewer);
    store.suspendActiveViewer();
    store.disconnectViewerSession();
    expect(useAetherStore.getState().suspendedSessions).toEqual([agent]);
    expect(store.resumeViewerSession(viewer.host_id)).toBe(false);
  });

  it("retains a suspended display selection until another host replaces the viewer", () => {
    const store = useAetherStore.getState();
    const a = {
      ...viewer,
      displays: [
        ...viewer.displays,
        { id: 1, name: "Display 2", width: 1920, height: 1080, is_primary: false },
      ],
    };
    store.setActiveViewer(a);
    store.setActiveDisplayIndex(1);
    store.suspendActiveViewer();
    store.setSelectedHostId("B");
    expect(store.resumeViewerSession(a.host_id)).toBe(true);
    expect(useAetherStore.getState().activeDisplayIndex).toBe(1);
    store.suspendActiveViewer();
    store.setActiveViewer({ ...viewer, host_id: "B" });
    expect(useAetherStore.getState().suspendedSessions.map((s) => s.hostId)).toEqual(["B"]);
    expect(useAetherStore.getState().activeDisplayIndex).toBe(0);
    expect(store.resumeViewerSession(a.host_id)).toBe(false);
    store.disconnectViewerSession();
  });

  it("requires closing a suspended viewer before forgetting its device", () => {
    const store = useAetherStore.getState();
    store.upsertSavedHost({
      id: viewer.host_id,
      label: "A",
      direct_addr: "",
      mac_address: "",
      last_os: "Windows",
      agent_discovery_enabled: true,
      viewer_overrides: {},
    });
    store.setActiveViewer(viewer);
    store.suspendActiveViewer();
    store.removeSavedHost(viewer.host_id);
    expect(useAetherStore.getState().config.saved_hosts).toHaveLength(1);
    store.disconnectViewerSession();
    store.removeSavedHost(viewer.host_id);
    expect(useAetherStore.getState().config.saved_hosts).toHaveLength(0);
  });

  it("compares semver versions accurately for in-app updates", () => {
    expect(isNewerSemver("0.8.0", "0.8.1")).toBe(true);
    expect(isNewerSemver("0.8.0", "v0.9.0")).toBe(true);
    expect(isNewerSemver("0.8.0", "1.0.0")).toBe(true);
    expect(isNewerSemver("0.8.0", "0.8.0")).toBe(false);
    expect(isNewerSemver("0.8.0", "0.7.9")).toBe(false);
  });
});
