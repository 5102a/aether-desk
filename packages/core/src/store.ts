import {
  type AgentHubSnapshot,
  type DeskAppConfig,
  DeskAppConfigSchema,
  type DisplayDescriptor,
  type HostStatus,
  type PeerEntry,
  type PerHostViewerOverrides,
  type RemoteHudStyle,
  type SavedHost,
  type ThemeMode,
  type ToolApprovalRequest,
  type ViewerLiveTelemetry,
  type ViewerSessionInfo,
} from "@aetherdesk/contracts";
import { create } from "zustand";
import type { HostOnlineProbe, UpdateCheckResult, UpdateProgressEvent } from "./adapters";

export type PrimaryNavTab =
  "workbench" | "topology" | "agents" | "settings" | "home" | "devices" | "workspace";
export type SettingsRoleTab = "viewer" | "host" | "app" | "diagnostics";
export type InspectorTab = "overrides" | "telemetry" | "agent";
export type TouchInputMode = "trackpad" | "direct";

export interface SuspendedSession {
  id: string;
  kind: "remote" | "agent";
  hostId: string;
  title: string;
  badge: string;
  subtitle: string;
  meta: string;
  sessionInfo?: ViewerSessionInfo;
}

export interface AetherStoreState {
  config: DeskAppConfig;
  activeTab: PrimaryNavTab;
  settingsRoleTab: SettingsRoleTab;
  selectedHostId: string | null;
  pcInspectorOpen: boolean;
  pcInspectorTab: InspectorTab;
  activeDisplayIndex: number;
  immersiveMinimalDot: boolean;
  mobileTouchMode: TouchInputMode;
  hitlStrictApproval: boolean;
  hostStatus: HostStatus;
  hostProbes: Record<string, HostOnlineProbe>;
  activeViewer: ViewerSessionInfo | null;
  viewerError: string | null;
  viewerReconnectAttempt: number;
  suspendedSessions: SuspendedSession[];
  liveTelemetry: ViewerLiveTelemetry | null;
  agentHub: AgentHubSnapshot;
  pendingApprovals: ToolApprovalRequest[];
  taskStreamOutputs: Record<string, string>;
  updateInfo: UpdateCheckResult | null;
  updateProgress: UpdateProgressEvent | null;
  updateBusy: boolean;
  updateDismissedTag: string | null;

  setActiveTab: (tab: PrimaryNavTab) => void;
  setSettingsRoleTab: (tab: SettingsRoleTab) => void;
  setSelectedHostId: (hostId: string | null) => void;
  setPcInspectorOpen: (open: boolean) => void;
  togglePcInspectorOpen: () => void;
  setPcInspectorTab: (tab: InspectorTab) => void;
  setActiveDisplayIndex: (index: number) => void;
  setImmersiveMinimalDot: (minimal: boolean) => void;
  toggleImmersiveMinimalDot: () => void;
  setMobileTouchMode: (mode: TouchInputMode) => void;
  toggleMobileTouchMode: () => void;
  setHitlStrictApproval: (strict: boolean) => void;
  hydrateConfig: (config: DeskAppConfig) => void;
  setThemeMode: (mode: ThemeMode) => void;
  setRelayUrl: (relayUrl: string) => void;
  setRemoteHudStyle: (style: RemoteHudStyle) => void;
  setShowLiveStatsOverlay: (show: boolean) => void;
  setShowHostFloatingOrb: (show: boolean) => void;
  setAutoStartHost: (enabled: boolean) => void;
  setHostStatus: (status: HostStatus) => void;
  upsertHostProbe: (probe: HostOnlineProbe) => void;
  setActiveViewer: (session: ViewerSessionInfo | null) => void;
  updateActiveViewerDisplays: (displays: DisplayDescriptor[], resumed?: ViewerSessionInfo) => void;
  setViewerReconnecting: (attempt: number) => void;
  setViewerError: (error: string | null) => void;
  suspendActiveViewer: () => void;
  resumeViewerSession: (hostId: string) => boolean;
  disconnectViewerSession: () => void;
  upsertSuspendedSession: (item: SuspendedSession) => void;
  closeSuspendedSession: (sessionId: string) => void;
  setLiveTelemetry: (telemetry: ViewerLiveTelemetry | null) => void;
  upsertSavedHost: (host: SavedHost) => void;
  removeSavedHost: (hostId: string) => void;
  upsertAllowedPeer: (peer: PeerEntry) => void;
  removeAllowedPeer: (peerId: string) => void;
  updateHostViewerOverrides: (hostId: string, patch: Partial<PerHostViewerOverrides>) => void;
  clearHostViewerOverrides: (hostId: string) => void;
  setAgentHubSnapshot: (snapshot: AgentHubSnapshot) => void;
  appendTaskStreamDelta: (taskId: string, delta: string) => void;
  enqueueToolApproval: (req: ToolApprovalRequest) => void;
  resolveToolApproval: (requestId: string, decision: "approved" | "denied") => void;
  setUpdateInfo: (info: UpdateCheckResult | null) => void;
  setUpdateProgress: (progress: UpdateProgressEvent | null) => void;
  setUpdateBusy: (busy: boolean) => void;
  dismissUpdateTag: (tag: string | null) => void;
}

const initialConfig = DeskAppConfigSchema.parse({});

const initialAgentHub: AgentHubSnapshot = {
  enabled: true,
  local_endpoint_id: "",
  local_device_name: initialConfig.device_name,
  gateway_url: `http://127.0.0.1:${initialConfig.agent_hub.local_http_port}`,
  local_agents: [],
  remote_peers: [],
  recent_tasks: [],
};

function clearViewer(s: AetherStoreState) {
  return {
    activeViewer: null,
    viewerReconnectAttempt: 0,
    activeDisplayIndex: 0,
    liveTelemetry: null,
    suspendedSessions: s.suspendedSessions.filter((item) => item.kind !== "remote"),
  };
}

export const useAetherStore = create<AetherStoreState>((set, get) => ({
  config: initialConfig,
  activeTab: "workbench",
  settingsRoleTab: "viewer",
  selectedHostId: null,
  pcInspectorOpen: true,
  pcInspectorTab: "overrides",
  activeDisplayIndex: 0,
  immersiveMinimalDot: false,
  mobileTouchMode: "trackpad",
  hitlStrictApproval: true,
  hostStatus: { state: "stopped" },
  hostProbes: {},
  activeViewer: null,
  viewerError: null,
  viewerReconnectAttempt: 0,
  suspendedSessions: [],
  liveTelemetry: null,
  agentHub: initialAgentHub,
  pendingApprovals: [],
  taskStreamOutputs: {},
  updateInfo: null,
  updateProgress: null,
  updateBusy: false,
  updateDismissedTag: null,

  setActiveTab: (activeTab) => set({ activeTab }),
  setSettingsRoleTab: (settingsRoleTab) => set({ settingsRoleTab }),
  setSelectedHostId: (selectedHostId) => set({ selectedHostId }),
  setPcInspectorOpen: (pcInspectorOpen) => set({ pcInspectorOpen }),
  togglePcInspectorOpen: () => set((s) => ({ pcInspectorOpen: !s.pcInspectorOpen })),
  setPcInspectorTab: (pcInspectorTab) => set({ pcInspectorTab }),
  setActiveDisplayIndex: (activeDisplayIndex) => set({ activeDisplayIndex }),
  setImmersiveMinimalDot: (immersiveMinimalDot) => set({ immersiveMinimalDot }),
  toggleImmersiveMinimalDot: () => set((s) => ({ immersiveMinimalDot: !s.immersiveMinimalDot })),
  setMobileTouchMode: (mobileTouchMode) => set({ mobileTouchMode }),
  toggleMobileTouchMode: () =>
    set((s) => ({ mobileTouchMode: s.mobileTouchMode === "trackpad" ? "direct" : "trackpad" })),
  setHitlStrictApproval: (hitlStrictApproval) => set({ hitlStrictApproval }),

  hydrateConfig: (config) => {
    const parsed = DeskAppConfigSchema.parse(config);
    set((s) => ({
      config: parsed,
      selectedHostId:
        s.selectedHostId && parsed.saved_hosts.some((h) => h.id === s.selectedHostId)
          ? s.selectedHostId
          : (parsed.saved_hosts[0]?.id ?? null),
    }));
  },

  setThemeMode: (theme_mode) =>
    set((s) => ({
      config: { ...s.config, theme_mode },
    })),

  setRelayUrl: (relay_url) =>
    set((s) => ({
      config: { ...s.config, relay_url },
    })),

  setRemoteHudStyle: (remote_hud_style) =>
    set((s) => ({
      config: { ...s.config, remote_hud_style },
      immersiveMinimalDot: remote_hud_style === "floating",
    })),

  setShowLiveStatsOverlay: (show_live_stats_overlay) =>
    set((s) => ({
      config: { ...s.config, show_live_stats_overlay },
    })),

  setAutoStartHost: (auto_start_host) => set((s) => ({ config: { ...s.config, auto_start_host } })),

  setShowHostFloatingOrb: (show_host_floating_orb) =>
    set((s) => ({
      config: { ...s.config, show_host_floating_orb },
    })),

  setHostStatus: (hostStatus) => set({ hostStatus }),

  upsertHostProbe: (probe) =>
    set((s) => {
      // A probe may complete after the device has been removed.
      if (!s.config.saved_hosts.some((host) => host.id === probe.id)) return s;
      return { hostProbes: { ...s.hostProbes, [probe.id]: probe } };
    }),

  setViewerError: (viewerError) => set({ viewerError }),

  setViewerReconnecting: (attempt) =>
    set((s) => {
      if (!s.activeViewer && !s.suspendedSessions.some((item) => item.kind === "remote")) return s;
      return {
        viewerReconnectAttempt: attempt,
        liveTelemetry: null,
        suspendedSessions: s.suspendedSessions.map((item) =>
          item.kind === "remote" ? { ...item, badge: "正在重连", meta: `第 ${attempt} 次` } : item,
        ),
      };
    }),

  updateActiveViewerDisplays: (displays, resumed) =>
    set((s) => {
      const current =
        s.activeViewer ?? s.suspendedSessions.find((item) => item.kind === "remote")?.sessionInfo;
      if (!current || (resumed && resumed.host_id !== current.host_id)) return s;
      const sessionInfo = resumed ?? { ...current, displays };
      const id = current.displays[s.activeDisplayIndex]?.id;
      const activeDisplayIndex = Math.max(
        0,
        displays.findIndex((display) => display.id === id),
      );
      return {
        activeViewer: s.activeViewer ? sessionInfo : null,
        viewerReconnectAttempt: resumed ? 0 : s.viewerReconnectAttempt,
        activeDisplayIndex,
        suspendedSessions: s.suspendedSessions.map((item) =>
          item.kind === "remote"
            ? {
                ...item,
                sessionInfo,
                badge: `远控保活 · 屏${activeDisplayIndex + 1}`,
                ...(resumed
                  ? {
                      title: resumed.host_name,
                      meta: "等待画面",
                      subtitle: `${resumed.codec} HW · ${resumed.display_width}×${resumed.display_height}`,
                    }
                  : {}),
              }
            : item,
        ),
      };
    }),

  setActiveViewer: (activeViewer) =>
    set((s) => {
      if (!activeViewer) return clearViewer(s);
      const sameHost = s.suspendedSessions.some(
        (item) => item.kind === "remote" && item.hostId === activeViewer.host_id,
      );
      const activeDisplayIndex =
        sameHost && activeViewer.displays[s.activeDisplayIndex] ? s.activeDisplayIndex : 0;
      const nextPod: SuspendedSession = {
        id: `remote-${activeViewer.host_id}`,
        kind: "remote",
        hostId: activeViewer.host_id,
        title: activeViewer.host_name,
        badge:
          sameHost && s.viewerReconnectAttempt
            ? "正在重连"
            : `远控保活 · 屏${activeDisplayIndex + 1}`,
        subtitle: `${activeViewer.codec} HW · ${activeViewer.display_width}×${activeViewer.display_height}`,
        meta:
          sameHost && s.liveTelemetry
            ? `${s.liveTelemetry.rtt_ms.toFixed(1)} ms · ${Math.round(s.liveTelemetry.fps)} fps`
            : "等待遥测",
        sessionInfo: activeViewer,
      };
      return {
        activeViewer,
        viewerReconnectAttempt: sameHost ? s.viewerReconnectAttempt : 0,
        activeDisplayIndex,
        liveTelemetry: sameHost ? s.liveTelemetry : null,
        selectedHostId: activeViewer.host_id,
        suspendedSessions: [
          nextPod,
          ...s.suspendedSessions.filter((item) => item.kind !== "remote"),
        ],
      };
    }),

  suspendActiveViewer: () =>
    set((s) => {
      if (!s.activeViewer) return s;
      return {
        activeViewer: null,
        suspendedSessions: s.suspendedSessions.map((item) =>
          item.kind === "remote"
            ? {
                ...item,
                badge: s.viewerReconnectAttempt
                  ? "正在重连"
                  : `远控保活 · 屏${s.activeDisplayIndex + 1}`,
                subtitle: s.viewerReconnectAttempt ? "等待网络恢复" : "后台保活不断连",
                meta: s.liveTelemetry
                  ? `${s.liveTelemetry.rtt_ms.toFixed(1)} ms · ${Math.round(s.liveTelemetry.fps)} fps`
                  : item.meta,
              }
            : item,
        ),
      };
    }),

  resumeViewerSession: (hostId) => {
    const state = get();
    const pod = state.suspendedSessions.find(
      (item) => item.kind === "remote" && item.hostId === hostId,
    );
    if (!pod?.sessionInfo) return false;
    state.setActiveViewer(pod.sessionInfo);
    return true;
  },

  disconnectViewerSession: () => set(clearViewer),

  upsertSuspendedSession: (item) =>
    set((s) =>
      item.kind === "remote"
        ? s
        : {
            suspendedSessions: [
              item,
              ...s.suspendedSessions.filter((cur) => cur.id !== item.id || cur.kind === "remote"),
            ],
          },
    ),

  closeSuspendedSession: (sessionId) =>
    set((s) => {
      const closing = s.suspendedSessions.find((item) => item.id === sessionId);
      if (closing?.kind === "remote") return clearViewer(s);
      return { suspendedSessions: s.suspendedSessions.filter((item) => item.id !== sessionId) };
    }),

  setLiveTelemetry: (liveTelemetry) => set({ liveTelemetry }),

  upsertSavedHost: (host) =>
    set((s) => {
      const idx = s.config.saved_hosts.findIndex((h) => h.id === host.id);
      const next = [...s.config.saved_hosts];
      if (idx >= 0) {
        next[idx] = host;
      } else {
        next.unshift(host);
      }
      return {
        config: { ...s.config, saved_hosts: next },
        selectedHostId: s.selectedHostId ?? host.id,
      };
    }),

  removeSavedHost: (hostId) =>
    set((s) => {
      if (s.suspendedSessions.some((item) => item.kind === "remote" && item.hostId === hostId))
        return s;
      const remaining = s.config.saved_hosts.filter((h) => h.id !== hostId);
      const hostProbes = { ...s.hostProbes };
      delete hostProbes[hostId];
      return {
        hostProbes,
        config: {
          ...s.config,
          saved_hosts: remaining,
        },
        selectedHostId: s.selectedHostId === hostId ? (remaining[0]?.id ?? null) : s.selectedHostId,
      };
    }),

  upsertAllowedPeer: (peer) =>
    set((s) => {
      const idx = s.config.allowed_peers.findIndex(
        (p) => p.id.trim().toLowerCase() === peer.id.trim().toLowerCase(),
      );
      const next = [...s.config.allowed_peers];
      if (idx >= 0) {
        next[idx] = peer;
      } else {
        next.unshift(peer);
      }
      return {
        config: { ...s.config, allowed_peers: next },
      };
    }),

  removeAllowedPeer: (peerId) =>
    set((s) => ({
      config: {
        ...s.config,
        allowed_peers: s.config.allowed_peers.filter(
          (p) => p.id.trim().toLowerCase() !== peerId.trim().toLowerCase(),
        ),
      },
    })),

  updateHostViewerOverrides: (hostId, patch) =>
    set((s) => ({
      config: {
        ...s.config,
        saved_hosts: s.config.saved_hosts.map((host) =>
          host.id === hostId
            ? {
                ...host,
                viewer_overrides: {
                  ...host.viewer_overrides,
                  ...patch,
                },
              }
            : host,
        ),
      },
    })),

  clearHostViewerOverrides: (hostId) =>
    set((s) => ({
      config: {
        ...s.config,
        saved_hosts: s.config.saved_hosts.map((host) =>
          host.id === hostId ? { ...host, viewer_overrides: {} } : host,
        ),
      },
    })),

  setAgentHubSnapshot: (agentHub) => set({ agentHub }),

  appendTaskStreamDelta: (taskId, delta) =>
    set((s) => ({
      taskStreamOutputs: {
        ...s.taskStreamOutputs,
        [taskId]: `${s.taskStreamOutputs[taskId] ?? ""}${delta}`,
      },
    })),

  enqueueToolApproval: (req) =>
    set((s) => ({
      pendingApprovals: [
        req,
        ...s.pendingApprovals.filter((item) => item.request_id !== req.request_id),
      ],
    })),

  resolveToolApproval: (requestId, decision) =>
    set((s) => ({
      pendingApprovals: s.pendingApprovals.map((item) =>
        item.request_id === requestId ? { ...item, status: decision } : item,
      ),
    })),

  setUpdateInfo: (updateInfo) => set({ updateInfo }),
  setUpdateProgress: (updateProgress) => set({ updateProgress }),
  setUpdateBusy: (updateBusy) => set({ updateBusy }),
  dismissUpdateTag: (updateDismissedTag) => set({ updateDismissedTag }),
}));
