export interface AgentHubDescriptor {
  base_url: string;
  auth_token: string;
  endpoint_id: string;
  device_name: string;
  pid?: number;
  app_version?: string;
  started_at_unix?: number;
}

export interface AgentCardProvider {
  organization: string;
  url?: string;
}

export interface AgentCardSkill {
  id: string;
  name: string;
  description?: string;
  tags?: string[];
}

export interface AgentCard {
  protocolVersion?: string;
  name: string;
  description: string;
  url: string;
  version: string;
  provider?: AgentCardProvider;
  capabilities?: {
    streaming?: boolean;
    pushNotifications?: boolean;
    stateTransitionHistory?: boolean;
    extensions?: Array<{ uri: string; description?: string; required?: boolean }>;
  };
  defaultInputModes?: string[];
  defaultOutputModes?: string[];
  skills?: AgentCardSkill[];
  metadata?: Record<string, unknown>;
}

export type TaskState =
  | "submitted"
  | "working"
  | "input-required"
  | "completed"
  | "canceled"
  | "failed"
  | "rejected"
  | "unknown";

export interface A2aFileContent {
  name?: string;
  mimeType?: string;
  bytes?: string;
  uri?: string;
}

export type A2aPart =
  | { kind: "text"; text: string }
  | { kind: "file"; file: A2aFileContent }
  | { kind: "data"; data: Record<string, unknown> };

export interface A2aMessage {
  role: "user" | "agent";
  parts: A2aPart[];
  messageId?: string;
  taskId?: string;
  contextId?: string;
  metadata?: Record<string, unknown>;
}

export interface TaskStatus {
  state: TaskState;
  message?: A2aMessage;
  timestamp?: string;
}

export interface A2aArtifact {
  artifactId: string;
  name?: string;
  description?: string;
  parts: A2aPart[];
  metadata?: Record<string, unknown>;
}

export interface TaskAuthorization {
  peerId: string;
  canCancel: boolean;
  grantedBy?: string;
  grantedAtUnix: number;
  revoked: boolean;
}

export interface A2aTask {
  id: string;
  contextId: string;
  status: TaskStatus;
  artifacts?: A2aArtifact[];
  history?: A2aMessage[];
  metadata?: Record<string, unknown>;
  authorizations?: TaskAuthorization[];
}

export interface JsonRpcError {
  code: number;
  message: string;
  data?: unknown;
}

export interface JsonRpcResponse<T = unknown> {
  jsonrpc: "2.0";
  id: string | number | null;
  result?: T;
  error?: JsonRpcError;
}

export interface LocalAgentProbe {
  id: string;
  adapter: string;
  available: boolean;
  resolved_path?: string | null;
  detail: string;
}

export interface AgentCatalogEntry {
  id: string;
  name: string;
  description: string;
  adapter: string;
  skills: string[];
  streaming: boolean;
  auto_wake: boolean;
  available: boolean;
  model: string;
  card_json: string;
}

export interface RemotePeerSnapshot {
  peer_id: string;
  peer_label: string;
  device_name: string;
  os: string;
  arch: string;
  discovery_enabled: boolean;
  online: boolean;
  hub_enabled: boolean;
  agents: AgentCatalogEntry[];
  last_refreshed_unix: number;
  error?: string | null;
}

export interface HubStatusSnapshot {
  device_name: string;
  endpoint_id: string;
  local_probes: LocalAgentProbe[];
  remote_peers: RemotePeerSnapshot[];
}

export interface HubAgentsSnapshot {
  device_name: string;
  endpoint_id: string;
  gateway_url?: string;
  local_agents: AgentCatalogEntry[];
  remote_peers: RemotePeerSnapshot[];
}

export interface TaskSummary {
  task_id: string;
  context_id: string;
  state: string;
  target_peer: string;
  target_agent: string;
  caller_peer: string;
  caller_agent: string;
  prompt_preview: string;
  updated_at_unix: number;
}

export interface StagedArtifact {
  artifact_id: string;
  uri: string;
  name: string;
  mime_type: string;
  size_bytes: number;
  blake3_hex: string;
}

export interface LocalAgentRegistration {
  id: string;
  name: string;
  description?: string;
  adapter: "codex-cli" | "claude-cli" | "agy-cli" | "a2a-http" | "custom-cli";
  enabled?: boolean;
  expose_to_peers?: boolean;
  executable?: string;
  endpoint_url?: string;
  auth_token?: string;
  default_cwd?: string;
  model?: string;
  extra_args?: string[];
  skills?: string[];
  auto_approve?: boolean;
}

export interface SendTaskOptions {
  /** Local file paths to stage as zero-copy `aether://artifact/...` attachments. */
  files?: string[];
  /** Explicit pre-staged file parts to attach. */
  fileParts?: A2aFileContent[];
  contextId?: string;
  taskId?: string;
  callerAgent?: string;
  timeoutMs?: number;
}

export interface StreamEvent {
  /** True only for incremental non-final `status-update` chunks. */
  isLiveDelta: boolean;
  state?: string;
  text?: string;
  raw: string;
  parsed?: JsonRpcResponse;
}

export interface ParsedTarget {
  peer: string | null;
  agentId: string;
}
