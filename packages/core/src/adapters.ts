import type {
  AgentHubSnapshot,
  DeskAppConfig,
  DisplayDescriptor,
  HostStatus,
  PathMode,
  PerHostViewerOverrides,
  RemotePowerAction,
  ViewerLiveTelemetry,
  ViewerSessionInfo,
} from "@aetherdesk/contracts";

export interface StorageAdapter {
  getItem(key: string): Promise<string | null> | string | null;
  setItem(key: string, value: string): Promise<void> | void;
  removeItem(key: string): Promise<void> | void;
}

export interface AgentDispatchPayload {
  agentId: string;
  targetPeerId?: string | null;
  prompt: string;
  taskId?: string;
}

export interface HostOnlineProbe {
  id: string;
  online: boolean;
  rtt_ms: number | null;
  os?: string | null;
  path_mode?: PathMode | null;
  privacy_active?: boolean;
}

export type PointerMouseButton = "left" | "right" | "middle" | "back" | "forward";

export interface ReleaseAssetInfo {
  archive_name: string;
  archive_url: string;
  archive_sha256: string;
  installer_name: string;
  installer_url: string;
  installer_sha256: string;
}

export interface UpdateCheckResult {
  current_version: string;
  current_git_sha: string;
  release_target: string;
  latest_version: string;
  latest_tag: string;
  published_at: string;
  notes_url: string;
  update_available: boolean;
  asset: ReleaseAssetInfo | null;
}

export type UpdateProgressStage =
  | "checking"
  | "downloading"
  | "verifying"
  | "extracting"
  | "installing"
  | "restarting"
  | "permission_required"
  | "up_to_date"
  | "error";

export interface UpdateProgressEvent {
  stage: UpdateProgressStage;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  message: string;
}

export interface InstallUpdateOutcome {
  status: "restarting" | "installer_launched" | "permission_required" | "opened_external";
  message: string;
}

export interface RuntimeBridgeEventHandlers {
  onHostStatus?: (status: HostStatus) => void;
  onHostProbe?: (probe: HostOnlineProbe) => void;
  onViewerConnected?: (info: ViewerSessionInfo) => void;
  onViewerReconnecting?: (attempt: number) => void;
  onViewerResumed?: (info: ViewerSessionInfo) => void;
  onViewerDisplays?: (displays: DisplayDescriptor[]) => void;
  onViewerTelemetry?: (telemetry: ViewerLiveTelemetry) => void;
  onViewerPrivacy?: (status: {
    active: boolean;
    blocking_local_input: boolean;
    mode_summary: string;
    error: string | null;
  }) => void;
  onViewerNotice?: (notice: { level: string; message: string }) => void;
  onViewerFrameReady?: () => void;
  onViewerDisconnected?: (reason: string) => void;
  onAgentDelta?: (taskId: string, delta: string) => void;
  onUpdateProgress?: (progress: UpdateProgressEvent) => void;
}

/**
 * Cross-platform runtime bridge implemented by:
 * - Tauri v2 Commands/Events on Desktop (`apps/desktop-tauri`)
 * - Native Rust UniFFI Module (`:aether-client-sdk`) on Mobile (`apps/mobile-rn`)
 * - WebSocket / Demo adapter on pure Browser Web (`apps/web-desktop`)
 */
export interface RuntimeBridge {
  readonly platform: "desktop-tauri" | "mobile-rn" | "web";
  loadConfig(): Promise<DeskAppConfig>;
  saveConfig(config: DeskAppConfig): Promise<void>;
  getLocalIdentity?(): Promise<{ endpoint_id: string; device_name: string; git_sha?: string }>;
  startHost(): Promise<HostStatus>;
  stopHost(): Promise<HostStatus>;
  probeHosts?(): Promise<void>;
  connectViewer(
    hostId: string,
    directAddr?: string,
    overrides?: PerHostViewerOverrides,
  ): Promise<ViewerSessionInfo>;
  disconnectViewer(): Promise<void>;
  selectDisplay?(displayId: number): Promise<void>;
  updateSessionOverrides?(overrides: PerHostViewerOverrides): Promise<void>;
  requestViewerKeyframe?(displayId: number): Promise<void>;
  takeLatestFrame?(displayId?: number, compact?: boolean): Promise<ArrayBuffer | null>;
  sendPointerMove?(displayId: number, x: number, y: number, dx?: number, dy?: number): void;
  sendMouseButton?(
    displayId: number,
    x: number,
    y: number,
    button: PointerMouseButton,
    pressed: boolean,
  ): void;
  sendMouseWheel?(displayId: number, x: number, y: number, deltaX: number, deltaY: number): void;
  sendKey?(hidUsage: number, pressed: boolean): void;
  releaseAllKeys?(): void;
  sendVirtualShortcut?(name: string): Promise<void>;
  sendSystemShortcut?(name: string): Promise<void>;
  sendText?(text: string): Promise<void>;
  sendPowerAction(hostId: string, action: RemotePowerAction): Promise<void>;
  hostDisconnectActivePeer?(): Promise<void>;
  hostSetInputAllowed?(allowed: boolean): Promise<void>;
  hostDisablePrivacy?(): Promise<void>;
  discoverAgents(): Promise<AgentHubSnapshot>;
  dispatchAgentTask(
    payload: AgentDispatchPayload,
    onDelta?: (delta: string) => void,
  ): Promise<{ taskId: string; output: string }>;
  subscribeTelemetry?(listener: (telemetry: ViewerLiveTelemetry) => void): () => void;
  subscribeEvents?(handlers: RuntimeBridgeEventHandlers): () => void;
  checkForUpdate?(manifestUrlOverride?: string): Promise<UpdateCheckResult>;
  installUpdate?(
    update: UpdateCheckResult,
    onProgress?: (progress: UpdateProgressEvent) => void,
  ): Promise<InstallUpdateOutcome>;
}
