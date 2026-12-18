import {
  type AgentHubSnapshot,
  type DeskAppConfig,
  DeskAppConfigSchema,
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
  type ReleaseAssetInfo,
  type RuntimeBridge,
  type RuntimeBridgeEventHandlers,
  type UpdateCheckResult,
  type UpdateProgressEvent,
} from "@aetherdesk/core";
import {
  Linking,
  NativeEventEmitter,
  NativeModules,
  PermissionsAndroid,
  Platform,
  ToastAndroid,
} from "react-native";
import mobileAppJson from "../../app.json";

function isLocalAddress(address: string) {
  const authority =
    address
      .trim()
      .toLowerCase()
      .replace(/^[a-z]+:\/\//, "")
      .split("/")[0] ?? "";
  const host =
    (authority.startsWith("[")
      ? authority.slice(1).split("]")[0]
      : authority.includes("::")
        ? authority
        : authority.split(":")[0]
    )?.replace(/^::ffff:/, "") ?? "";
  return (
    /^(?:10\.|192\.168\.|172\.(?:1[6-9]|2\d|3[01])\.|169\.254\.|(?:fc|fd)[a-f0-9]{2}:|fe[89ab][a-f0-9]:)/.test(
      host,
    ) || host.endsWith(".local")
  );
}

async function allowLocalNetwork(relayUrl: string, interactive = true) {
  if (Platform.OS !== "android" || Number(Platform.Version) < 37) return true;
  const permission = "android.permission.ACCESS_LOCAL_NETWORK" as Parameters<
    typeof PermissionsAndroid.check
  >[0];
  if (await PermissionsAndroid.check(permission)) return true;
  if (!interactive) return false;
  if ((await PermissionsAndroid.request(permission)) === PermissionsAndroid.RESULTS.GRANTED)
    return true;
  if (relayUrl.trim() && !isLocalAddress(relayUrl)) {
    ToastAndroid.show("未获局域网权限，将尝试通过中继连接", ToastAndroid.LONG);
    return false;
  }
  throw new Error(
    "未获局域网访问权限。请在系统设置的 AetherDesk 应用权限中允许访问本地网络后重试。",
  );
}

export const accessLabels = {
  invalid: "公钥无效",
  expired: "授权已过期",
  bound: "无法验证绑定网卡",
  denied: "禁止观看",
  control: "允许控制",
  view: "仅观看",
} as const;

export function desktopAccess(peer: DeskAppConfig["allowed_peers"][number]) {
  if (Platform.OS === "android") {
    if (!/^[a-f0-9]{64}$/i.test(peer.id.trim())) return "invalid";
    if (peer.expires_at_unix != null && peer.expires_at_unix <= Date.now() / 1000) return "expired";
    if (peer.bound_nic_mac?.trim()) return "bound";
  }
  if (peer.permissions.desktop_view !== true) return "denied";
  return peer.permissions.input_control === true ? "control" : "view";
}

export interface HostPermissions {
  projectionActive: boolean;
  accessibilityActive: boolean;
}

export function androidHostModule() {
  return Platform.OS === "android" ? getNativeModule() : null;
}

interface AetherNativeModuleShape {
  openHostAccessibilitySettings(): Promise<boolean>;
  getHostPermissions(): Promise<HostPermissions>;
  getLocalIdentity(): Promise<{
    endpoint_id: string;
    short_id: string;
    device_name: string;
    sdk_version: string;
    protocol_version: number;
  }>;
  loadConfigJson(): Promise<string>;
  saveConfigJson(jsonText: string): Promise<boolean>;
  parsePairUri(uri: string): Promise<{
    endpoint_id: string;
    label: string;
    direct_addr: string;
    relay_url: string;
    mac_address: string;
  } | null>;
  probeHost(
    hostId: string,
    directAddr: string,
    relayUrl: string,
    relayToken: string,
  ): Promise<HostOnlineProbe & { device_name: string }>;
  startHost(relayUrl: string, relayToken: string, allowedPeerIds: string[]): Promise<HostStatus>;
  stopHost(): Promise<HostStatus>;
  connectViewer(
    hostId: string,
    directAddr: string,
    relayUrl: string,
    relayToken: string,
    qualityPreset: string,
    targetFps: number,
    viewOnly: boolean,
    privacyScreen: boolean,
  ): Promise<ViewerSessionInfo>;
  disconnectViewer(): Promise<boolean>;
  selectDisplay(displayId: number): Promise<boolean>;
  updateQuality(qualityPreset: string, targetFps: number): Promise<boolean>;
  setViewOnly(viewOnly: boolean): Promise<boolean>;
  setPrivacyScreen(enabled: boolean): Promise<boolean>;
  sendPowerAction(action: string): Promise<boolean>;
  sendVirtualShortcut(name: string): Promise<boolean>;
  sendText(text: string): Promise<boolean>;
  discoverRemoteAgents(
    hostId: string,
    directAddr: string,
    relayUrl: string,
    relayToken: string,
  ): Promise<{
    ok: boolean;
    hub_enabled: boolean;
    endpoint_id: string;
    device_name: string;
    os: string;
    agents: Array<{
      id: string;
      name: string;
      description: string;
      skills: string[];
      streaming: boolean;
      host_endpoint_id?: string;
      host_device_name?: string;
    }>;
    error?: string;
  }>;
  dispatchRemoteAgentTask(
    hostId: string,
    directAddr: string,
    relayUrl: string,
    relayToken: string,
    agentId: string,
    prompt: string,
    taskId: string,
  ): Promise<{ task_id: string; output: string }>;
  getAppVersion?(): Promise<{
    version_name: string;
    version_code: number;
    package_name: string;
  }>;
  canRequestPackageInstalls?(): Promise<boolean>;
  downloadAndInstallApk?(
    url: string,
    expectedSha256: string,
    fileName: string,
  ): Promise<{ status: string; message: string }>;
  addListener(eventName: string): void;
  removeListeners(count: number): void;
}

function getNativeModule(): AetherNativeModuleShape | null {
  const mod = NativeModules?.AetherNative as AetherNativeModuleShape | undefined;
  return mod && typeof mod.getLocalIdentity === "function" ? mod : null;
}

export function isNativeMobileRuntime(): boolean {
  return getNativeModule() !== null;
}

export interface MobileNativeCapabilities {
  platform: "android" | "ios" | "web";
  videoDecoderBackend: "MediaCodecSurfaceZeroCopy" | "VideoToolboxMetalZeroCopy" | "WebFallback";
  supportsHostScreenShare: boolean;
  pageSize16KbAligned: boolean;
  rustFfiActive: boolean;
}

export interface MobileHostMeta {
  online: boolean;
  pathLabel: "UDP P2P" | "QUIC Relay" | "Standby";
  rttMs: number | null;
  fps: number;
  codecLabel: string;
  primaryDisplay: string;
}

const HOST_MACBOOK = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const HOST_LINUX_GPU = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const HOST_THINKPAD = "7c14b9e210ff48237c14b9e210ff48237c14b9e210ff48237c14b9e210ff4823";
const HOST_STANDBY = "51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f";

export function getMobileNativeCapabilities(): MobileNativeCapabilities {
  const rustFfiActive = isNativeMobileRuntime();
  if (Platform.OS === "android") {
    return {
      platform: "android",
      videoDecoderBackend: "MediaCodecSurfaceZeroCopy",
      supportsHostScreenShare: true,
      pageSize16KbAligned: true,
      rustFfiActive,
    };
  }
  if (Platform.OS === "ios") {
    return {
      platform: "ios",
      videoDecoderBackend: "VideoToolboxMetalZeroCopy",
      supportsHostScreenShare: true,
      pageSize16KbAligned: true,
      rustFfiActive,
    };
  }
  return {
    platform: "web",
    videoDecoderBackend: "WebFallback",
    supportsHostScreenShare: false,
    pageSize16KbAligned: true,
    rustFfiActive,
  };
}

export function getMobileHostMeta(
  host: SavedHost,
  snapshot: AgentHubSnapshot,
  probes?: Record<string, HostOnlineProbe>,
): MobileHostMeta {
  const peer = snapshot.remote_peers.find((p) => p.endpoint_id === host.id);
  const probe = probes?.[host.id];

  if (probe) {
    const pathLabel: "UDP P2P" | "QUIC Relay" | "Standby" = !probe.online
      ? "Standby"
      : probe.path_mode === "RelayFallback"
        ? "QUIC Relay"
        : "UDP P2P";
    return {
      online: probe.online,
      pathLabel,
      rttMs: probe.rtt_ms,
      fps: probe.online ? 60 : 0,
      codecLabel: "HEVC HW",
      primaryDisplay: probe.online
        ? `屏 1 · ${probe.os || host.last_os || "Desktop"}`
        : "屏 1 · 未收到心跳",
    };
  }

  if (isNativeMobileRuntime()) {
    const online = peer?.online ?? false;
    return {
      online,
      pathLabel: online ? "UDP P2P" : "Standby",
      rttMs: peer?.rtt_ms ?? null,
      fps: online ? 60 : 0,
      codecLabel: "HEVC HW",
      primaryDisplay: online
        ? `屏 1 · ${host.last_os || "Desktop"}`
        : host.direct_addr || "未探测到心跳（可尝试直连）",
    };
  }

  if (host.id === HOST_STANDBY) {
    return {
      online: peer?.online ?? false,
      pathLabel: "Standby",
      rttMs: null,
      fps: 0,
      codecLabel: "HEVC HW",
      primaryDisplay: "屏 1 · 待机休眠",
    };
  }
  if (host.id === HOST_LINUX_GPU) {
    return {
      online: peer?.online ?? true,
      pathLabel: "UDP P2P",
      rttMs: peer?.rtt_ms ?? 6.2,
      fps: 60,
      codecLabel: "AV1 HW",
      primaryDisplay: "屏 1 · 4K 144Hz DP-1",
    };
  }
  if (host.id === HOST_THINKPAD) {
    return {
      online: peer?.online ?? true,
      pathLabel: "QUIC Relay",
      rttMs: peer?.rtt_ms ?? 18.4,
      fps: 45,
      codecLabel: "H.264 HW",
      primaryDisplay: "屏 1 · 2880×1800 OLED",
    };
  }
  return {
    online: peer?.online ?? true,
    pathLabel: "UDP P2P",
    rttMs: peer?.rtt_ms ?? 4.8,
    fps: 60,
    codecLabel: "HEVC HW",
    primaryDisplay: "屏 1 · Liquid Retina 3456×2234",
  };
}

export function createInitialMobileApprovals(): ToolApprovalRequest[] {
  return [
    {
      request_id: "mob-appr-1",
      task_id: "mob-task-1",
      agent_id: "codex",
      source_device_name: "Lab-4090 Ubuntu Workstation",
      target_device_name: "Lab-4090 Ubuntu Workstation",
      action_kind: "shell_exec",
      title: "重启 GPU 训练守护进程并清理旧检查点",
      summary: "systemctl --user restart aether-worker && rm -rf /var/tmp/ckpt-old",
      risk: "high",
      requested_at_unix: Math.floor(Date.now() / 1000) - 60,
      status: "pending",
    },
  ];
}

export function createDemoMobileSavedHosts(): SavedHost[] {
  return [
    {
      id: HOST_MACBOOK,
      label: "Studio MacBook Pro M4",
      direct_addr: "192.0.2.15:4433",
      mac_address: "",
      last_os: "macOS 15.4",
      viewer_overrides: { quality_preset: "CodingSharp", privacy_screen: true },
      agent_discovery_enabled: true,
    },
    {
      id: HOST_LINUX_GPU,
      label: "Lab-4090 Ubuntu Workstation",
      direct_addr: "198.51.100.42:4433",
      mac_address: "",
      last_os: "Ubuntu 24.04",
      viewer_overrides: {},
      agent_discovery_enabled: true,
    },
  ];
}

interface MobileRuntimeBridge extends RuntimeBridge {
  probeHosts?(interactive?: boolean): Promise<void>;
}

let sharedNativeBridge: MobileRuntimeBridge | null = null;
let sharedFallbackBridge: RuntimeBridge | null = null;

export function getMobileRuntimeBridge(): MobileRuntimeBridge {
  return createMobileRuntimeBridge();
}

export function createMobileRuntimeBridge(): MobileRuntimeBridge {
  const nativeMod = getNativeModule();

  if (nativeMod) {
    if (sharedNativeBridge) return sharedNativeBridge;
    let cachedConfig: DeskAppConfig = DeskAppConfigSchema.parse({});
    let liveQuality = cachedConfig.quality_preset;
    let liveFps = cachedConfig.target_fps;
    let pendingSave = Promise.resolve();
    const emitter = new NativeEventEmitter(nativeMod as unknown as never);

    sharedNativeBridge = {
      platform: "mobile-rn",
      async getLocalIdentity() {
        const id = await nativeMod.getLocalIdentity();
        return { endpoint_id: id.endpoint_id, device_name: id.device_name };
      },
      async loadConfig() {
        const identity = await nativeMod.getLocalIdentity();
        const raw = await nativeMod.loadConfigJson();
        if (raw && raw.trim().length > 0) {
          try {
            const stored = JSON.parse(raw);
            // Shared defaults grant both permissions. A legacy Android entry must explicitly grant each.
            if (Platform.OS === "android" && Array.isArray(stored?.allowed_peers)) {
              for (const peer of stored.allowed_peers) {
                peer.permissions = {
                  ...peer.permissions,
                  desktop_view: peer.permissions?.desktop_view === true,
                  input_control: peer.permissions?.input_control === true,
                };
              }
            }
            const parsed = DeskAppConfigSchema.safeParse(stored);
            if (parsed.success) {
              cachedConfig = {
                ...parsed.data,
                device_name:
                  parsed.data.device_name && parsed.data.device_name !== "AetherDesk"
                    ? parsed.data.device_name
                    : identity.device_name,
              };
              return cachedConfig;
            }
          } catch {
            // Fall through to clean initial config if file was corrupt.
          }
        }
        cachedConfig = DeskAppConfigSchema.parse({
          device_name: identity.device_name,
          theme_mode: "system",
          saved_hosts: [],
        });
        return cachedConfig;
      },
      async saveConfig(next: DeskAppConfig) {
        const parsed = DeskAppConfigSchema.parse(next);
        // Android AtomicFile requires callers to serialize writes.
        const save = pendingSave.then(async () => {
          if (!(await nativeMod.saveConfigJson(JSON.stringify(parsed)))) {
            throw new Error("保存配置失败");
          }
          cachedConfig = parsed;
        });
        pendingSave = save.catch(() => undefined);
        await save;
      },
      async probeHosts(interactive = false) {
        const hosts = cachedConfig.saved_hosts;
        const relayUrl = cachedConfig.relay_url ?? "";
        const needsLan = (host: SavedHost) => isLocalAddress(host.direct_addr || relayUrl);
        const probe = (host: SavedHost) =>
          nativeMod.probeHost(host.id, host.direct_addr ?? "", relayUrl, "");
        const publicChecks = Promise.allSettled(hosts.filter((h) => !needsLan(h)).map(probe));
        const local = hosts.filter(needsLan);
        if (local.length && (await allowLocalNetwork("", interactive))) {
          await Promise.allSettled(local.map(probe));
        }
        await publicChecks;
      },
      async startHost(): Promise<HostStatus> {
        let peers = cachedConfig.allowed_peers.map((p) => p.id);
        if (Platform.OS === "android") {
          const ids = peers.map((id) => id.trim().toLowerCase());
          if (new Set(ids).size !== ids.length) throw new Error("请移除白名单中的重复公钥");
          peers = cachedConfig.allowed_peers
            .filter((peer) => {
              const access = desktopAccess(peer);
              return access === "control" || access === "view";
            })
            .map((peer) => peer.id.trim().toLowerCase());
          if (!peers.length) throw new Error("请先在白名单中添加有观看权限的有效设备公钥");
        }
        await allowLocalNetwork(cachedConfig.relay_url ?? "");
        return nativeMod.startHost(cachedConfig.relay_url ?? "", "", peers);
      },
      async stopHost(): Promise<HostStatus> {
        return nativeMod.stopHost();
      },
      async connectViewer(
        hostId: string,
        directAddr?: string,
        overrides?: PerHostViewerOverrides,
      ): Promise<ViewerSessionInfo> {
        const saved = cachedConfig.saved_hosts.find((h) => h.id === hostId);
        const effQuality =
          overrides?.quality_preset ??
          saved?.viewer_overrides?.quality_preset ??
          cachedConfig.quality_preset;
        const effFps =
          overrides?.target_fps ?? saved?.viewer_overrides?.target_fps ?? cachedConfig.target_fps;
        const effViewOnly = overrides?.view_only ?? saved?.viewer_overrides?.view_only ?? false;
        const effPrivacy =
          overrides?.privacy_screen ?? saved?.viewer_overrides?.privacy_screen ?? false;
        let address = directAddr ?? saved?.direct_addr ?? "";
        const relay = cachedConfig.relay_url ?? "";
        if (
          (isLocalAddress(address) || (!address && isLocalAddress(relay))) &&
          !(await allowLocalNetwork(relay))
        )
          address = "";
        const session = await nativeMod.connectViewer(
          hostId,
          address,
          cachedConfig.relay_url ?? "",
          "",
          effQuality,
          effFps,
          effViewOnly,
          effPrivacy,
        );
        liveQuality = effQuality;
        liveFps = effFps;
        return session;
      },
      async disconnectViewer() {
        if (!(await nativeMod.disconnectViewer())) throw new Error("远控断开失败");
      },
      async selectDisplay(displayId: number) {
        if (!(await nativeMod.selectDisplay(displayId))) throw new Error("切换显示器失败");
      },
      async updateSessionOverrides(overrides: PerHostViewerOverrides) {
        if (overrides.quality_preset || overrides.target_fps) {
          const quality = overrides.quality_preset ?? liveQuality;
          const fps = overrides.target_fps ?? liveFps;
          if (!(await nativeMod.updateQuality(quality, fps))) throw new Error("画质或帧率调整失败");
          liveQuality = quality;
          liveFps = fps;
        }
        if (typeof overrides.view_only === "boolean") {
          if (!(await nativeMod.setViewOnly(overrides.view_only)))
            throw new Error("只读模式切换失败");
        }
        if (typeof overrides.privacy_screen === "boolean") {
          if (!(await nativeMod.setPrivacyScreen(overrides.privacy_screen)))
            throw new Error("防窥模式切换失败");
        }
      },
      async sendPowerAction(_hostId: string, action: RemotePowerAction) {
        await nativeMod.sendPowerAction(action);
      },
      async sendVirtualShortcut(name: string) {
        if (!(await nativeMod.sendVirtualShortcut(name))) throw new Error("快捷键发送失败");
      },
      async sendText(text: string) {
        if (!(await nativeMod.sendText(text))) throw new Error("文字发送失败");
      },
      async discoverAgents(): Promise<AgentHubSnapshot> {
        const identity = await nativeMod.getLocalIdentity();
        const relayUrl = cachedConfig.relay_url ?? "";
        const targets = cachedConfig.saved_hosts.filter((h) => h.agent_discovery_enabled);
        const results = await Promise.allSettled(
          targets.map(async (h) => {
            const cat = await nativeMod.discoverRemoteAgents(
              h.id,
              h.direct_addr ?? "",
              relayUrl,
              "",
            );
            return { host: h, cat };
          }),
        );
        const remotePeers = results.flatMap((res, idx) => {
          const fallbackHost = targets[idx];
          if (!fallbackHost) return [];
          if (res.status === "fulfilled" && res.value.cat.ok) {
            const c = res.value.cat;
            return [
              {
                endpoint_id: c.endpoint_id || fallbackHost.id,
                device_name: c.device_name || fallbackHost.label,
                os: c.os || fallbackHost.last_os || "Desktop",
                online: true,
                rtt_ms: null,
                agents: c.agents,
              },
            ];
          }
          return [
            {
              endpoint_id: fallbackHost.id,
              device_name: fallbackHost.label,
              os: fallbackHost.last_os || "Desktop",
              online: false,
              rtt_ms: null,
              agents: [],
            },
          ];
        });

        return {
          enabled: true,
          local_endpoint_id: identity.endpoint_id,
          local_device_name: cachedConfig.device_name || identity.device_name,
          gateway_url: null,
          local_agents: [],
          remote_peers: remotePeers,
          recent_tasks: [],
        };
      },
      async dispatchAgentTask(payload: AgentDispatchPayload, onDelta?: (delta: string) => void) {
        const targetHost =
          cachedConfig.saved_hosts.find((h) => h.id === payload.targetPeerId) ??
          cachedConfig.saved_hosts[0];
        if (!targetHost) {
          throw new Error("请先扫码或添加至少一台远端节点后再派发任务");
        }
        const taskId = payload.taskId ?? `mob-a2a-${Date.now()}`;
        let streamedAny = false;
        const sub = onDelta
          ? emitter.addListener("aether://agent-delta", (raw: unknown) => {
              const ev = raw as { task_id?: string; delta?: string } | undefined;
              if (ev?.task_id === taskId && ev.delta) {
                streamedAny = true;
                onDelta(ev.delta);
              }
            })
          : null;
        try {
          const res = await nativeMod.dispatchRemoteAgentTask(
            targetHost.id,
            targetHost.direct_addr ?? "",
            cachedConfig.relay_url ?? "",
            "",
            payload.agentId,
            payload.prompt,
            taskId,
          );
          if (!streamedAny && res.output && onDelta) {
            onDelta(res.output);
          }
          return { taskId: res.task_id, output: res.output };
        } finally {
          sub?.remove();
        }
      },
      subscribeEvents(handlers: RuntimeBridgeEventHandlers) {
        const subs: Array<{ remove(): void }> = [];
        if (handlers.onHostStatus) {
          subs.push(
            emitter.addListener("aether://host-status", (raw: unknown) =>
              handlers.onHostStatus?.(raw as HostStatus),
            ),
          );
        }
        if (handlers.onHostProbe) {
          subs.push(
            emitter.addListener("aether://host-probe", (raw: unknown) =>
              handlers.onHostProbe?.(raw as HostOnlineProbe),
            ),
          );
        }
        if (handlers.onViewerConnected) {
          subs.push(
            emitter.addListener("aether://viewer-connected", (raw: unknown) =>
              handlers.onViewerConnected?.(raw as ViewerSessionInfo),
            ),
          );
        }
        if (handlers.onViewerTelemetry) {
          subs.push(
            emitter.addListener("aether://viewer-telemetry", (raw: unknown) =>
              handlers.onViewerTelemetry?.(raw as ViewerLiveTelemetry),
            ),
          );
        }
        if (handlers.onViewerDisconnected) {
          subs.push(
            emitter.addListener("aether://viewer-disconnected", (raw: unknown) =>
              handlers.onViewerDisconnected?.(typeof raw === "string" ? raw : String(raw ?? "")),
            ),
          );
        }
        if (handlers.onAgentDelta) {
          subs.push(
            emitter.addListener("aether://agent-delta", (raw: unknown) => {
              const ev = raw as { task_id?: string; delta?: string } | undefined;
              if (ev?.task_id && ev.delta) handlers.onAgentDelta?.(ev.task_id, ev.delta);
            }),
          );
        }
        if (handlers.onUpdateProgress) {
          subs.push(
            emitter.addListener("aether://update-progress", (raw: unknown) => {
              if (raw && typeof raw === "object") {
                handlers.onUpdateProgress?.(raw as UpdateProgressEvent);
              }
            }),
          );
        }
        return () => {
          for (const s of subs) s.remove();
        };
      },
      async checkForUpdate(manifestUrlOverride?: string): Promise<UpdateCheckResult> {
        const url = manifestUrlOverride?.trim() || DEFAULT_UPDATE_MANIFEST_URL;
        let currentVersion = mobileAppJson.expo.version;
        if (nativeMod.getAppVersion) {
          try {
            const ver = await nativeMod.getAppVersion();
            if (ver?.version_name) currentVersion = ver.version_name;
          } catch {
            // Fallback to bundled app.json version
          }
        }
        const resp = await fetch(url, { headers: { Accept: "application/json" } });
        if (!resp.ok) {
          throw new Error(`检查更新失败（HTTP ${resp.status}）`);
        }
        const manifest = (await resp.json()) as {
          version?: string;
          tag?: string;
          published_at?: string;
          notes_url?: string;
          assets?: Record<string, ReleaseAssetInfo>;
        };
        const latestVersion = manifest.version ?? currentVersion;
        const releaseTarget = Platform.OS === "ios" ? "ios-arm64" : "android-arm64";
        const asset = manifest.assets?.[releaseTarget] ?? null;
        return {
          current_version: currentVersion,
          current_git_sha: Platform.OS,
          release_target: releaseTarget,
          latest_version: latestVersion,
          latest_tag: manifest.tag ?? `v${latestVersion}`,
          published_at: manifest.published_at ?? "",
          notes_url: manifest.notes_url ?? "https://github.com/5102a/aether-desk/releases",
          update_available: isNewerSemver(currentVersion, latestVersion),
          asset,
        };
      },
      async installUpdate(
        update: UpdateCheckResult,
        onProgress?: (progress: UpdateProgressEvent) => void,
      ): Promise<InstallUpdateOutcome> {
        if (Platform.OS === "ios") {
          const targetUrl = update.notes_url || "https://github.com/5102a/aether-desk/releases";
          await Linking.openURL(targetUrl).catch(() => undefined);
          return {
            status: "opened_external",
            message: "已打开发布页，请通过 TestFlight / App Store 完成 iOS 更新",
          };
        }
        const asset = update.asset;
        if (!asset?.archive_url || !asset?.archive_sha256) {
          throw new Error("当前发布清单尚未包含 Android 签名 APK 资产");
        }
        if (!nativeMod.downloadAndInstallApk) {
          throw new Error("当前安装包未包含原生应用内升级模块");
        }
        const sub = onProgress
          ? emitter.addListener("aether://update-progress", (raw: unknown) => {
              if (raw && typeof raw === "object") {
                onProgress(raw as UpdateProgressEvent);
              }
            })
          : null;
        try {
          const res = await nativeMod.downloadAndInstallApk(
            asset.archive_url,
            asset.archive_sha256,
            asset.archive_name || `AetherDesk-${update.latest_tag}-android-arm64.apk`,
          );
          const status =
            res.status === "permission_required" ? "permission_required" : "installer_launched";
          return { status, message: res.message };
        } finally {
          sub?.remove();
        }
      },
    };
    return sharedNativeBridge;
  }

  if (sharedFallbackBridge) return sharedFallbackBridge;

  // Non-native fallback (Web / test preview when native Rust FFI module is absent).
  let config = DeskAppConfigSchema.parse({
    device_name: Platform.OS === "ios" ? "iPhone Aether" : "Android Aether",
    saved_hosts: [
      {
        id: HOST_MACBOOK,
        label: "Studio MacBook Pro M4",
        direct_addr: "192.0.2.15:4433",
        last_os: "macOS 15.4",
        viewer_overrides: { quality_preset: "CodingSharp", privacy_screen: true },
        agent_discovery_enabled: true,
      },
      {
        id: HOST_LINUX_GPU,
        label: "Lab-4090 Ubuntu Workstation",
        direct_addr: "198.51.100.42:4433",
        last_os: "Ubuntu 24.04",
        viewer_overrides: {},
        agent_discovery_enabled: true,
      },
      {
        id: HOST_THINKPAD,
        label: "Office ThinkPad X1 Carbon",
        direct_addr: "203.0.113.24:4433",
        last_os: "Windows 11",
        viewer_overrides: { view_only: true },
        agent_discovery_enabled: true,
      },
      {
        id: HOST_STANDBY,
        label: "Home NAS Gateway",
        direct_addr: "",
        last_os: "Linux ARM64",
        viewer_overrides: {},
        agent_discovery_enabled: true,
      },
    ],
  });

  sharedFallbackBridge = {
    platform: "mobile-rn",
    async loadConfig() {
      return config;
    },
    async saveConfig(next: DeskAppConfig) {
      config = DeskAppConfigSchema.parse(next);
    },
    async startHost(): Promise<HostStatus> {
      return {
        state: "listening",
        relay_online: true,
        direct_addrs: ["192.0.2.30:4433"],
      };
    },
    async stopHost(): Promise<HostStatus> {
      return { state: "stopped" };
    },
    async connectViewer(
      hostId: string,
      _directAddr?: string,
      _overrides?: PerHostViewerOverrides,
    ): Promise<ViewerSessionInfo> {
      return {
        host_name: config.saved_hosts.find((h) => h.id === hostId)?.label ?? hostId.slice(0, 8),
        host_id: hostId,
        codec: hostId === HOST_LINUX_GPU ? "Av1" : "Hevc",
        bit_depth: "Bit10",
        chroma: "Yuv420",
        still_rgb_enabled: true,
        display_width: 2560,
        display_height: 1440,
        displays: [
          { id: 0, name: "屏 1 · 主屏幕", width: 2560, height: 1440, is_primary: true },
          { id: 1, name: "屏 2 · 副屏", width: 1920, height: 1080, is_primary: false },
        ],
      };
    },
    async disconnectViewer() {},
    async sendPowerAction(_hostId: string, _action: RemotePowerAction) {},
    async discoverAgents(): Promise<AgentHubSnapshot> {
      return {
        enabled: true,
        local_endpoint_id: HOST_STANDBY,
        local_device_name: config.device_name,
        gateway_url: null,
        local_agents: [],
        remote_peers: [
          {
            endpoint_id: HOST_MACBOOK,
            device_name: "Studio MacBook Pro M4",
            os: "macOS 15.4",
            online: true,
            rtt_ms: 4.8,
            agents: [
              {
                id: "claude",
                name: "Claude Code (macOS)",
                description: "Design system & Xcode SwiftUI assistant",
                skills: ["swift", "ui", "review"],
                streaming: true,
                host_device_name: "Studio MacBook Pro M4",
              },
            ],
          },
          {
            endpoint_id: HOST_LINUX_GPU,
            device_name: "Lab-4090 Ubuntu Workstation",
            os: "Ubuntu 24.04",
            online: true,
            rtt_ms: 6.2,
            agents: [
              {
                id: "codex",
                name: "Codex CLI (CUDA)",
                description: "Remote Rust/TS build & GPU training agent",
                skills: ["cuda", "rust", "test"],
                streaming: true,
                host_device_name: "Lab-4090 Ubuntu Workstation",
              },
            ],
          },
          {
            endpoint_id: HOST_THINKPAD,
            device_name: "Office ThinkPad X1 Carbon",
            os: "Windows 11",
            online: true,
            rtt_ms: 18.4,
            agents: [
              {
                id: "agy",
                name: "Antigravity Ops",
                description: "Enterprise gateway & audit ops agent",
                skills: ["gateway", "audit"],
                streaming: true,
                host_device_name: "Office ThinkPad X1 Carbon",
              },
            ],
          },
        ],
        recent_tasks: [],
      };
    },
    async dispatchAgentTask(payload: AgentDispatchPayload, onDelta?: (delta: string) => void) {
      const taskId = payload.taskId ?? `mob-a2a-${Date.now()}`;
      const output = `[QUIC Mobile FFI -> ${payload.agentId}] 已通过端到端加密通道派发：${payload.prompt}`;
      onDelta?.(output);
      return { taskId, output };
    },
    async checkForUpdate(manifestUrlOverride?: string): Promise<UpdateCheckResult> {
      const url = manifestUrlOverride?.trim() || DEFAULT_UPDATE_MANIFEST_URL;
      const currentVersion = mobileAppJson.expo.version;
      const resp = await fetch(url, { headers: { Accept: "application/json" } });
      if (!resp.ok) throw new Error(`检查更新失败（HTTP ${resp.status}）`);
      const manifest = (await resp.json()) as {
        version?: string;
        tag?: string;
        published_at?: string;
        notes_url?: string;
        assets?: Record<string, ReleaseAssetInfo>;
      };
      const latestVersion = manifest.version ?? currentVersion;
      const releaseTarget = Platform.OS === "ios" ? "ios-arm64" : "android-arm64";
      return {
        current_version: currentVersion,
        current_git_sha: Platform.OS,
        release_target: releaseTarget,
        latest_version: latestVersion,
        latest_tag: manifest.tag ?? `v${latestVersion}`,
        published_at: manifest.published_at ?? "",
        notes_url: manifest.notes_url ?? "https://github.com/5102a/aether-desk/releases",
        update_available: isNewerSemver(currentVersion, latestVersion),
        asset: manifest.assets?.[releaseTarget] ?? null,
      };
    },
    async installUpdate(update: UpdateCheckResult): Promise<InstallUpdateOutcome> {
      const targetUrl = update.notes_url || "https://github.com/5102a/aether-desk/releases";
      await Linking.openURL(targetUrl).catch(() => undefined);
      return {
        status: "opened_external",
        message: "已打开发布页，请在真机原生客户端内使用直装升级",
      };
    },
  };
  return sharedFallbackBridge;
}
