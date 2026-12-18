import {
  type AgentHubSnapshot,
  type DeskAppConfig,
  DeskAppConfigSchema,
  type DisplayDescriptor,
  type HostStatus,
  type PerHostViewerOverrides,
  type RemotePowerAction,
  type SavedHost,
  type ToolApprovalRequest,
  type ViewerLiveTelemetry,
  type ViewerSessionInfo,
} from "@aetherdesk/contracts";
import {
  type AgentDispatchPayload,
  DEFAULT_UPDATE_MANIFEST_URL,
  type HostOnlineProbe,
  type InstallUpdateOutcome,
  isNewerSemver,
  type PointerMouseButton,
  type RuntimeBridge,
  type RuntimeBridgeEventHandlers,
  type UpdateCheckResult,
  type UpdateProgressEvent,
} from "@aetherdesk/core";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { version as desktopVersion } from "../../package.json";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export const DEMO_LOCAL_ENDPOINT_ID =
  "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

export interface HostPreviewMeta {
  online: boolean;
  pathLabel: "UDP P2P" | "QUIC Relay" | "Standby";
  rttMs: number | null;
  fps: number;
  bitrateKbps: number;
  codecLabel: string;
  displays: string[];
  previewTag: string;
  previewLine1: string;
  previewLine2: string;
}

const HOST_ID_MACBOOK = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const HOST_ID_LINUX_GPU = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const HOST_ID_THINKPAD = "7c14b9e210ff48237c14b9e210ff48237c14b9e210ff48237c14b9e210ff4823";
const HOST_ID_PIXEL = "51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f";

export function getHostPreviewMeta(
  host: SavedHost,
  snapshot: AgentHubSnapshot,
  probes?: Record<string, HostOnlineProbe>,
): HostPreviewMeta {
  const peer = snapshot.remote_peers.find((p) => p.endpoint_id === host.id);
  const probe = probes?.[host.id];

  // Real runtime probe takes highest precedence whenever present.
  if (probe) {
    const pathLabel: "UDP P2P" | "QUIC Relay" | "Standby" = !probe.online
      ? "Standby"
      : probe.path_mode === "RelayFallback"
        ? "QUIC Relay"
        : "UDP P2P";
    const osText = probe.os || host.last_os || "Desktop";
    return {
      online: probe.online,
      pathLabel,
      rttMs: probe.rtt_ms,
      fps: probe.online ? 60 : 0,
      bitrateKbps: probe.online ? 4800 : 0,
      codecLabel: "HEVC HW",
      displays: ["屏 1 · 主显示器"],
      previewTag: osText,
      previewLine1: probe.online
        ? `${pathLabel} · ${probe.rtt_ms != null ? `${probe.rtt_ms.toFixed(1)} ms` : "已联通"}`
        : "离线待机",
      previewLine2: host.direct_addr || "QUIC / Relay 自动寻址",
    };
  }

  // In real Tauri desktop runtime, never fabricate fake online metrics for real saved devices.
  if (isTauriRuntime()) {
    const online = peer?.online ?? false;
    return {
      online,
      pathLabel: online ? "UDP P2P" : "Standby",
      rttMs: peer?.rtt_ms ?? null,
      fps: online ? 60 : 0,
      bitrateKbps: online ? 4800 : 0,
      codecLabel: "HEVC HW",
      displays: ["屏 1 · 主显示器"],
      previewTag: host.last_os || "Desktop",
      previewLine1: online ? "已在线 · 点击进入全屏远控" : "未探测到在线心跳（可点击尝试直连）",
      previewLine2: host.direct_addr || "等待 P2P / Relay 寻址",
    };
  }

  if (host.id === HOST_ID_PIXEL) {
    return {
      online: peer?.online ?? false,
      pathLabel: peer?.online ? "UDP P2P" : "Standby",
      rttMs: peer?.rtt_ms ?? null,
      fps: peer?.online ? 60 : 0,
      bitrateKbps: peer?.online ? 2800 : 0,
      codecLabel: "HEVC HW",
      displays: ["屏 1 · 1280×2856 OLED"],
      previewTag: "Android 移动节点",
      previewLine1: "MediaProjection · 16KB 对齐",
      previewLine2: "离线休眠待机",
    };
  }

  if (host.id === HOST_ID_LINUX_GPU) {
    return {
      online: peer?.online ?? true,
      pathLabel: "UDP P2P",
      rttMs: peer?.rtt_ms ?? 6.2,
      fps: 60,
      bitrateKbps: 6410,
      codecLabel: "AV1 HW",
      displays: ["屏 1 · 4K 144Hz DP-1", "屏 2 · 2K Vertical DP-2"],
      previewTag: "GPU Workstation",
      previewLine1: "RTX 4090 · 18.4 / 24 GB VRAM",
      previewLine2: "Codex CLI · 4 worktrees ok",
    };
  }

  if (host.id === HOST_ID_THINKPAD) {
    return {
      online: peer?.online ?? true,
      pathLabel: "QUIC Relay",
      rttMs: peer?.rtt_ms ?? 18.4,
      fps: 45,
      bitrateKbps: 2650,
      codecLabel: "H.264 HW",
      displays: ["屏 1 · 2880×1800 OLED"],
      previewTag: "Windows 11 办公",
      previewLine1: "Aether Gateway Policy · E2EE",
      previewLine2: "Antigravity CLI · Relay 18.4ms",
    };
  }

  return {
    online: peer?.online ?? true,
    pathLabel: "UDP P2P",
    rttMs: peer?.rtt_ms ?? 4.8,
    fps: 60,
    bitrateKbps: 4820,
    codecLabel: "HEVC HW",
    displays: ["屏 1 · Liquid Retina 3456×2234", "屏 2 · Studio Display 5K"],
    previewTag: "IDE + Design Studio",
    previewLine1: "packages/tokens/src/theme.css",
    previewLine2: "HeroUI v3 · 60fps Zero-Copy",
  };
}

export function createInitialDemoApprovals(): ToolApprovalRequest[] {
  return [
    {
      request_id: "appr-gpu-restart",
      task_id: "a2a-task-101",
      agent_id: "codex",
      source_device_name: "Lab-4090 Ubuntu Workstation",
      target_device_name: "Lab-4090 Ubuntu Workstation",
      action_kind: "shell_exec",
      title: "重启 GPU 训练守护进程并清理旧检查点",
      summary: "systemctl --user restart aether-worker && rm -rf /var/tmp/ckpt-old",
      risk: "high",
      requested_at_unix: Math.floor(Date.now() / 1000) - 90,
      status: "pending",
    },
    {
      request_id: "appr-gw-route",
      task_id: "a2a-task-102",
      agent_id: "agy",
      source_device_name: "Office ThinkPad X1 Carbon",
      target_device_name: "Studio-Workstation",
      action_kind: "port_forward",
      title: "放行新零信任子网 198.51.100.0/24 双向路由",
      summary: "aether-gw policy allow --cidr 198.51.100.0/24 --scope a2a-readwrite",
      risk: "critical",
      requested_at_unix: Math.floor(Date.now() / 1000) - 45,
      status: "pending",
    },
  ];
}

export function createDemoSavedHosts(): SavedHost[] {
  return createDemoConfig().saved_hosts;
}

function createDemoConfig(): DeskAppConfig {
  return DeskAppConfigSchema.parse({
    device_name: "Studio-Workstation",
    theme_mode: "light",
    saved_hosts: [
      {
        id: HOST_ID_MACBOOK,
        label: "Studio MacBook Pro M4",
        direct_addr: "192.0.2.15:4433",
        last_os: "macOS 15.4",
        last_connected_at: Math.floor(Date.now() / 1000) - 900,
        viewer_overrides: { quality_preset: "CodingSharp", target_fps: 60, privacy_screen: true },
        agent_discovery_enabled: true,
      },
      {
        id: HOST_ID_LINUX_GPU,
        label: "Lab-4090 Ubuntu Workstation",
        direct_addr: "198.51.100.42:4433",
        last_os: "Ubuntu 24.04",
        last_connected_at: Math.floor(Date.now() / 1000) - 3600,
        viewer_overrides: {},
        agent_discovery_enabled: true,
      },
      {
        id: HOST_ID_THINKPAD,
        label: "Office ThinkPad X1 Carbon",
        direct_addr: "203.0.113.24:4433",
        last_os: "Windows 11",
        last_connected_at: Math.floor(Date.now() / 1000) - 7200,
        viewer_overrides: { view_only: true },
        agent_discovery_enabled: true,
      },
      {
        id: HOST_ID_PIXEL,
        label: "Pixel 9 Pro · 移动节点",
        direct_addr: "",
        last_os: "Android 16",
        last_connected_at: Math.floor(Date.now() / 1000) - 86400,
        viewer_overrides: {},
        agent_discovery_enabled: true,
      },
    ],
    agent_hub: {
      enabled: true,
      expose_to_peers: true,
      auto_wake_agents: true,
      local_http_port: 17860,
      max_hops: 6,
      task_timeout_secs: 600,
      agents: [
        {
          id: "codex",
          name: "Codex CLI",
          description: "OpenAI Codex CLI coding & automation agent",
          adapter: "codex-cli",
          enabled: true,
          expose_to_peers: true,
          skills: ["coding", "refactor", "review", "shell"],
        },
        {
          id: "claude",
          name: "Claude Code",
          description: "Anthropic Claude Code CLI engineering agent",
          adapter: "claude-cli",
          enabled: true,
          expose_to_peers: true,
          skills: ["coding", "architecture", "debugging"],
        },
        {
          id: "agy",
          name: "Antigravity CLI",
          description: "Autonomous multi-tool orchestration agent",
          adapter: "agy-cli",
          enabled: true,
          expose_to_peers: true,
          skills: ["coding", "research", "orchestration"],
        },
      ],
    },
  });
}

export function createDesktopRuntimeBridge(): RuntimeBridge {
  let demoConfig = createDemoConfig();

  if (isTauriRuntime()) {
    return {
      platform: "desktop-tauri",
      async loadConfig() {
        const raw = await invoke<unknown>("load_app_config");
        const parsed = DeskAppConfigSchema.safeParse(raw);
        return parsed.success ? parsed.data : createDemoConfig();
      },
      async saveConfig(config) {
        await invoke("save_app_config", { config });
      },
      async getLocalIdentity() {
        return invoke<{ endpoint_id: string; device_name: string }>("get_local_identity");
      },
      async startHost() {
        return invoke<HostStatus>("start_host_command");
      },
      async stopHost() {
        return invoke<HostStatus>("stop_host_command");
      },
      async probeHosts() {
        await invoke("probe_saved_hosts_command");
      },
      async connectViewer(hostId: string, directAddr?: string, overrides?: PerHostViewerOverrides) {
        return invoke<ViewerSessionInfo>("connect_viewer_command", {
          hostId,
          directAddr: directAddr ?? null,
          overrides: overrides ?? null,
        });
      },
      async disconnectViewer() {
        await invoke("disconnect_viewer_command");
      },
      async selectDisplay(displayId: number) {
        await invoke("viewer_select_display", { displayId });
      },
      async updateSessionOverrides(overrides: PerHostViewerOverrides) {
        await invoke("viewer_update_overrides", { overrides });
      },
      async takeLatestFrame() {
        const bytes = await invoke<ArrayBuffer>("take_latest_viewer_frame");
        return bytes && bytes.byteLength >= 8 ? bytes : null;
      },
      sendPointerMove(displayId: number, x: number, y: number, dx = 0, dy = 0) {
        void invoke("viewer_send_pointer_move", { displayId, x, y, dx, dy });
      },
      sendMouseButton(
        displayId: number,
        x: number,
        y: number,
        button: PointerMouseButton,
        pressed: boolean,
      ) {
        void invoke("viewer_send_mouse_button", { displayId, x, y, button, pressed });
      },
      sendMouseWheel(displayId: number, x: number, y: number, deltaX: number, deltaY: number) {
        void invoke("viewer_send_mouse_wheel", { displayId, x, y, deltaX, deltaY });
      },
      sendKey(hidUsage: number, pressed: boolean) {
        void invoke("viewer_send_key", { hidUsage, pressed });
      },
      releaseAllKeys() {
        void invoke("viewer_release_all_keys");
      },
      async sendPowerAction(_hostId: string, action: RemotePowerAction) {
        await invoke("viewer_send_power_action", { action });
      },
      async sendSystemShortcut(name: string) {
        await invoke("viewer_send_system_shortcut", { shortcut: name });
      },
      async hostDisconnectActivePeer() {
        await invoke("host_disconnect_active_peer_command");
      },
      async hostSetInputAllowed(allowed: boolean) {
        await invoke("host_set_input_allowed_command", { allowed });
      },
      async hostDisablePrivacy() {
        await invoke("host_disable_privacy_command");
      },
      async discoverAgents() {
        try {
          return await invoke<AgentHubSnapshot>("discover_agent_hub_peers");
        } catch {
          return invoke<AgentHubSnapshot>("get_agent_hub_snapshot");
        }
      },
      async dispatchAgentTask(payload: AgentDispatchPayload, onDelta?: (delta: string) => void) {
        const taskId = payload.taskId ?? `a2a-${Date.now()}`;
        let streamedAny = false;
        let unlisten: UnlistenFn | null = null;
        if (onDelta) {
          unlisten = await listen<{ task_id: string; delta: string }>(
            "aether://agent-delta",
            (ev) => {
              if (ev.payload?.task_id === taskId && ev.payload.delta) {
                streamedAny = true;
                onDelta(ev.payload.delta);
              }
            },
          );
        }
        try {
          const result = await invoke<{ task_id: string; output: string }>(
            "dispatch_agent_task_command",
            {
              payload: {
                agent_id: payload.agentId,
                target_peer_id: payload.targetPeerId ?? null,
                prompt: payload.prompt,
                task_id: taskId,
              },
            },
          );
          if (!streamedAny && result.output && onDelta) {
            onDelta(result.output);
          }
          return { taskId: result.task_id, output: result.output };
        } finally {
          if (unlisten) unlisten();
        }
      },
      subscribeEvents(handlers: RuntimeBridgeEventHandlers) {
        let disposed = false;
        const cleanups: UnlistenFn[] = [];
        const bind = <T>(event: string, fn?: (payload: T) => void) => {
          if (!fn) return;
          void listen<T>(event, (ev) => {
            if (!disposed) fn(ev.payload);
          }).then((unlisten) => {
            if (disposed) {
              unlisten();
            } else {
              cleanups.push(unlisten);
            }
          });
        };

        bind<HostStatus>("aether://host-status", handlers.onHostStatus);
        bind<HostOnlineProbe>("aether://host-probe", handlers.onHostProbe);
        bind<ViewerSessionInfo>("aether://viewer-connected", handlers.onViewerConnected);
        bind<DisplayDescriptor[]>("aether://viewer-displays", handlers.onViewerDisplays);
        bind<ViewerLiveTelemetry>("aether://viewer-telemetry", handlers.onViewerTelemetry);
        bind("aether://viewer-privacy", handlers.onViewerPrivacy);
        bind("aether://viewer-notice", handlers.onViewerNotice);
        bind<void>("aether://viewer-frame-ready", () => handlers.onViewerFrameReady?.());
        bind<string>("aether://viewer-disconnected", handlers.onViewerDisconnected);
        bind<{ task_id: string; delta: string }>("aether://agent-delta", (p) =>
          handlers.onAgentDelta?.(p.task_id, p.delta),
        );
        bind<UpdateProgressEvent>("aether://update-progress", handlers.onUpdateProgress);

        return () => {
          disposed = true;
          for (const u of cleanups) u();
        };
      },
      async checkForUpdate(manifestUrlOverride?: string): Promise<UpdateCheckResult> {
        return invoke<UpdateCheckResult>("check_for_update_command", {
          manifestUrlOverride: manifestUrlOverride ?? null,
        });
      },
      async installUpdate(
        update: UpdateCheckResult,
        onProgress?: (progress: UpdateProgressEvent) => void,
      ): Promise<InstallUpdateOutcome> {
        if (!update.asset) {
          throw new Error(`当前平台 (${update.release_target}) 暂无可用安装包`);
        }
        let unlisten: UnlistenFn | null = null;
        if (onProgress) {
          unlisten = await listen<UpdateProgressEvent>("aether://update-progress", (ev) => {
            if (ev.payload) onProgress(ev.payload);
          });
        }
        try {
          await invoke<string>("install_update_command", { asset: update.asset });
          return {
            status: "restarting",
            message: `更新包 ${update.latest_tag} 校验通过，正在自动重启完成升级…`,
          };
        } finally {
          if (unlisten) unlisten();
        }
      },
    };
  }

  return {
    platform: "web",
    async loadConfig() {
      return demoConfig;
    },
    async saveConfig(config) {
      demoConfig = DeskAppConfigSchema.parse(config);
    },
    async startHost() {
      return {
        state: "listening",
        relay_online: true,
        direct_addrs: ["192.0.2.10:4433"],
      };
    },
    async stopHost() {
      return { state: "stopped" };
    },
    async connectViewer(
      hostId: string,
      _directAddr?: string,
      _overrides?: PerHostViewerOverrides,
    ): Promise<ViewerSessionInfo> {
      const host = demoConfig.saved_hosts.find((h) => h.id === hostId);
      return {
        host_name: host?.label ?? hostId.slice(0, 8),
        host_id: hostId,
        codec: hostId === HOST_ID_LINUX_GPU ? "Av1" : "Hevc",
        bit_depth: "Bit10",
        chroma: "Yuv444",
        still_rgb_enabled: true,
        display_width: 3456,
        display_height: 2234,
        displays: [
          { id: 0, name: "屏 1 · 主显示器", width: 3456, height: 2234, is_primary: true },
          { id: 1, name: "屏 2 · 扩展副屏", width: 2560, height: 1440, is_primary: false },
        ],
      };
    },
    async disconnectViewer() {},
    async sendPowerAction() {},
    async discoverAgents(): Promise<AgentHubSnapshot> {
      return {
        enabled: true,
        local_endpoint_id: DEMO_LOCAL_ENDPOINT_ID,
        local_device_name: demoConfig.device_name,
        gateway_url: `http://127.0.0.1:${demoConfig.agent_hub.local_http_port}`,
        local_agents: demoConfig.agent_hub.agents,
        remote_peers: [
          {
            endpoint_id: HOST_ID_MACBOOK,
            device_name: "Studio MacBook Pro M4",
            os: "macOS 15.4",
            online: true,
            rtt_ms: 4.8,
            agents: [
              {
                id: "claude",
                name: "Claude Code (macOS)",
                description: "Design system review & Xcode SwiftUI diagnostics",
                skills: ["swift", "design-system", "review"],
                streaming: true,
                host_device_name: "Studio MacBook Pro M4",
              },
            ],
          },
          {
            endpoint_id: HOST_ID_LINUX_GPU,
            device_name: "Lab-4090 Ubuntu Workstation",
            os: "Ubuntu 24.04",
            online: true,
            rtt_ms: 6.2,
            agents: [
              {
                id: "codex",
                name: "Codex CLI (CUDA)",
                description: "Training pipelines, Docker & remote benchmark runner",
                skills: ["cuda", "rust", "benchmark"],
                streaming: true,
                host_device_name: "Lab-4090 Ubuntu Workstation",
              },
            ],
          },
          {
            endpoint_id: HOST_ID_THINKPAD,
            device_name: "Office ThinkPad X1 Carbon",
            os: "Windows 11",
            online: true,
            rtt_ms: 18.4,
            agents: [
              {
                id: "agy",
                name: "Antigravity Ops",
                description: "Enterprise gateway & security audit automation",
                skills: ["audit", "gateway", "windows"],
                streaming: true,
                host_device_name: "Office ThinkPad X1 Carbon",
              },
            ],
          },
          {
            endpoint_id: HOST_ID_PIXEL,
            device_name: "Pixel 9 Pro · 移动节点",
            os: "Android 16",
            online: false,
            rtt_ms: null,
            agents: [
              {
                id: "mobile-qa",
                name: "Mobile QA Agent",
                description: "On-device UI regression & APK 16KB check",
                skills: ["android", "qa"],
                streaming: false,
                host_device_name: "Pixel 9 Pro · 移动节点",
              },
            ],
          },
        ],
        recent_tasks: [],
      };
    },
    async dispatchAgentTask(payload: AgentDispatchPayload, onDelta?: (delta: string) => void) {
      const taskId = payload.taskId ?? `a2a-${Date.now()}`;
      const chunks = [
        `[${payload.targetPeerId ? "P2P QUIC A2A" : "Local Gateway"} -> ${payload.agentId}] `,
        "已建立端到端加密通道，正在流式执行任务：\n",
        `> ${payload.prompt}\n`,
        "已完成上下文分析与工具权限核验，等待下一步指令。",
      ];
      let output = "";
      for (const chunk of chunks) {
        output += chunk;
        onDelta?.(chunk);
      }
      return { taskId, output };
    },
    async checkForUpdate(manifestUrlOverride?: string): Promise<UpdateCheckResult> {
      const url = manifestUrlOverride?.trim() || DEFAULT_UPDATE_MANIFEST_URL;
      const resp = await fetch(url, { headers: { Accept: "application/json" } });
      if (!resp.ok) {
        throw new Error(`获取更新清单失败（HTTP ${resp.status}）`);
      }
      const manifest = (await resp.json()) as {
        version?: string;
        tag?: string;
        published_at?: string;
        notes_url?: string;
        assets?: Record<string, UpdateCheckResult["asset"]>;
      };
      const latestVersion = manifest.version ?? desktopVersion;
      const currentVersion = desktopVersion;
      return {
        current_version: currentVersion,
        current_git_sha: "web",
        release_target: "web",
        latest_version: latestVersion,
        latest_tag: manifest.tag ?? `v${latestVersion}`,
        published_at: manifest.published_at ?? "",
        notes_url: manifest.notes_url ?? "https://github.com/5102a/aether-desk/releases",
        update_available: isNewerSemver(currentVersion, latestVersion),
        asset: null,
      };
    },
    async installUpdate(update: UpdateCheckResult): Promise<InstallUpdateOutcome> {
      if (typeof window !== "undefined" && update.notes_url) {
        window.open(update.notes_url, "_blank", "noopener,noreferrer");
      }
      return {
        status: "opened_external",
        message: "浏览器预览模式已打开发布页，请使用桌面客户端执行应用内原地热升级",
      };
    },
  };
}
