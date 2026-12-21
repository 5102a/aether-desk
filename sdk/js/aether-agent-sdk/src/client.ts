import { readFile } from "node:fs/promises";
import path from "node:path";
import { loadGatewayDescriptor } from "./descriptor.js";
import type {
  A2aFileContent,
  A2aPart,
  A2aTask,
  AgentCard,
  AgentHubDescriptor,
  HubAgentsSnapshot,
  HubStatusSnapshot,
  JsonRpcResponse,
  LocalAgentRegistration,
  ParsedTarget,
  RemotePeerSnapshot,
  SendTaskOptions,
  StagedArtifact,
  StreamEvent,
  TaskSummary,
} from "./types.js";

/**
 * Split a target string (`"MacBook-Pro:claude"`, `"local:codex"`, or `"codex"`)
 * into `(peer, agentId)`.
 */
export function splitTarget(raw: string): ParsedTarget {
  const idx = raw.indexOf(":");
  if (idx !== -1) {
    const peer = raw.slice(0, idx).trim();
    const agentId = raw.slice(idx + 1).trim();
    if (!peer || peer.toLowerCase() === "local") {
      return { peer: null, agentId };
    }
    return { peer, agentId };
  }
  return { peer: null, agentId: raw.trim() };
}

/**
 * Build an A2A v0.3 JSON-RPC 2.0 `message/send` or `message/stream` request payload.
 */
export function buildMessageRpcRequest(
  id: string | number,
  method: "message/send" | "message/stream",
  prompt: string,
  fileParts: A2aFileContent[] = [],
  contextId?: string,
  taskId?: string,
): Record<string, unknown> {
  const parts: A2aPart[] = [];
  if (prompt.length > 0) {
    parts.push({ kind: "text", text: prompt });
  }
  for (const file of fileParts) {
    parts.push({ kind: "file", file });
  }
  const message: Record<string, unknown> = {
    role: "user",
    parts,
  };
  if (contextId) {
    message.contextId = contextId;
  }
  if (taskId) {
    message.taskId = taskId;
  }
  return {
    jsonrpc: "2.0",
    id,
    method,
    params: { message },
  };
}

/**
 * Extract human-readable text from an A2A JSON-RPC 2.0 response or status-update event.
 */
export function extractDisplayText(payload: JsonRpcResponse | Record<string, unknown>): string | undefined {
  const err = (payload as JsonRpcResponse).error;
  if (err && typeof err.message === "string") {
    return `A2A Error (${err.code}): ${err.message}`;
  }
  const res = (payload as { result?: Record<string, unknown> }).result;
  if (!res || typeof res !== "object") {
    return undefined;
  }
  const status = res.status as { message?: { parts?: Array<{ text?: unknown }> } } | undefined;
  const parts = status?.message?.parts;
  if (!Array.isArray(parts)) {
    return undefined;
  }
  let out = "";
  for (const part of parts) {
    if (part && typeof part.text === "string") {
      out += part.text;
    }
  }
  return out.length > 0 ? out : undefined;
}

/**
 * Classify a single SSE `data:` JSON frame so callers only render non-final `status-update`
 * deltas live and never duplicate terminal `final: true` or final `A2aTask` payloads.
 */
export function classifyStreamEvent(raw: string): StreamEvent {
  let parsed: JsonRpcResponse | undefined;
  try {
    parsed = JSON.parse(raw) as JsonRpcResponse;
  } catch {
    return { isLiveDelta: false, raw };
  }
  if (parsed.error) {
    return {
      isLiveDelta: false,
      state: "error",
      text: `A2A Error (${parsed.error.code}): ${parsed.error.message}`,
      raw,
      parsed,
    };
  }
  const res = parsed.result as Record<string, unknown> | undefined;
  if (!res || typeof res !== "object") {
    return { isLiveDelta: false, raw, parsed };
  }
  const kind = typeof res.kind === "string" ? res.kind : undefined;
  const isFinal = res.final === true;
  const status = res.status as { state?: unknown } | undefined;
  const state = typeof status?.state === "string" ? status.state : undefined;
  const text = extractDisplayText(parsed);
  return {
    isLiveDelta: kind === "status-update" && !isFinal,
    state,
    text,
    raw,
    parsed,
  };
}

export function shouldPrintFinalSummary(streamedBody: string, finalText: string): boolean {
  const ft = finalText.trim();
  if (!ft) {
    return false;
  }
  const sb = streamedBody.trim();
  if (!sb) {
    return true;
  }
  return !(sb === ft || sb.endsWith(ft));
}

export interface AetherClientOptions {
  baseUrl: string;
  authToken: string;
  deviceName?: string;
  endpointId?: string;
  defaultCallerAgent?: string;
  fetchImpl?: typeof fetch;
}

/**
 * Official TypeScript/Node.js client for AetherDesk's built-in P2P A2A Agent Hub Gateway.
 */
export class AetherAgentHubClient {
  readonly baseUrl: string;
  readonly deviceName: string;
  readonly endpointId: string;
  private readonly authToken: string;
  private readonly defaultCallerAgent: string;
  private readonly fetchImpl: typeof fetch;
  private rpcCounter = 0;

  constructor(options: AetherClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.authToken = options.authToken;
    this.deviceName = options.deviceName ?? "local";
    this.endpointId = options.endpointId ?? "";
    this.defaultCallerAgent = options.defaultCallerAgent ?? "aetherdesk-js-sdk";
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  }

  /**
   * Auto-discover and connect to the running local AetherDesk Agent Hub (`agent-hub.json`).
   */
  static async fromLocalGateway(
    descriptorPath?: string,
    defaultCallerAgent?: string,
  ): Promise<AetherAgentHubClient> {
    const desc: AgentHubDescriptor = await loadGatewayDescriptor(descriptorPath);
    return new AetherAgentHubClient({
      baseUrl: desc.base_url,
      authToken: desc.auth_token,
      deviceName: desc.device_name,
      endpointId: desc.endpoint_id,
      defaultCallerAgent,
    });
  }

  private nextId(): string {
    this.rpcCounter += 1;
    return `js-${this.rpcCounter}`;
  }

  private authHeaders(extra: Record<string, string> = {}): Record<string, string> {
    return {
      Authorization: `Bearer ${this.authToken}`,
      ...extra,
    };
  }

  private async requestJson<T>(
    method: string,
    route: string,
    opts?: {
      body?: string | Uint8Array;
      headers?: Record<string, string>;
      timeoutMs?: number;
      authenticated?: boolean;
    },
  ): Promise<T> {
    const controller = new AbortController();
    const timeoutMs = opts?.timeoutMs ?? 30_000;
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const headers =
        opts?.authenticated === false
          ? { ...(opts.headers ?? {}) }
          : this.authHeaders(opts?.headers);
      const resp = await this.fetchImpl(`${this.baseUrl}${route}`, {
        method,
        headers,
        body: opts?.body as RequestInit["body"],
        signal: controller.signal,
      });
      const text = await resp.text();
      if (!resp.ok) {
        throw new Error(`AetherDesk Hub HTTP ${resp.status} ${route}: ${text}`);
      }
      return JSON.parse(text) as T;
    } finally {
      clearTimeout(timer);
    }
  }

  async health(timeoutMs = 5_000): Promise<{
    ok: boolean;
    device_name: string;
    endpoint_id: string;
    app_version: string;
  }> {
    return this.requestJson("GET", "/health", {
      authenticated: false,
      timeoutMs,
    });
  }

  async getStatus(timeoutMs = 5_000): Promise<HubStatusSnapshot> {
    return this.requestJson("GET", "/hub/v1/status", { timeoutMs });
  }

  async listAgents(timeoutMs = 5_000): Promise<HubAgentsSnapshot> {
    return this.requestJson("GET", "/hub/v1/agents", { timeoutMs });
  }

  async discoverPeers(timeoutMs = 25_000): Promise<RemotePeerSnapshot[]> {
    return this.requestJson("POST", "/hub/v1/discover", {
      body: "{}",
      headers: {
        "Content-Type": "application/json",
        "X-Aether-Caller-Agent": this.defaultCallerAgent,
      },
      timeoutMs,
    });
  }

  async listTasks(timeoutMs = 5_000): Promise<TaskSummary[]> {
    return this.requestJson("GET", "/hub/v1/tasks", { timeoutMs });
  }

  async registerAgent(agent: LocalAgentRegistration): Promise<{ ok: boolean; id: string }> {
    return this.requestJson("POST", "/hub/v1/agents/register", {
      body: JSON.stringify(agent),
      headers: { "Content-Type": "application/json" },
    });
  }

  async unregisterAgent(agentId: string): Promise<{ ok: boolean }> {
    return this.requestJson("DELETE", `/hub/v1/agents/${encodeURIComponent(agentId)}`);
  }

  async fetchAgentCard(target?: string): Promise<AgentCard> {
    if (!target) {
      return this.requestJson("GET", "/.well-known/agent-card.json", {
        authenticated: false,
      });
    }
    const { peer, agentId } = splitTarget(target);
    const route = peer
      ? `/a2a/peers/${encodeURIComponent(peer)}/${encodeURIComponent(agentId)}/card`
      : `/a2a/local/${encodeURIComponent(agentId)}/card`;
    return this.requestJson("GET", route);
  }

  async stageBytes(
    bytes: Uint8Array,
    filename: string,
    mimeType = "application/octet-stream",
    timeoutMs = 60_000,
  ): Promise<StagedArtifact> {
    return this.requestJson("POST", "/hub/v1/artifacts", {
      body: bytes,
      headers: {
        "Content-Type": mimeType,
        "X-Aether-Filename": filename,
      },
      timeoutMs,
    });
  }

  async stageFile(
    filePath: string,
    opts?: { filename?: string; mimeType?: string; timeoutMs?: number },
  ): Promise<StagedArtifact> {
    const data = await readFile(filePath);
    const filename = opts?.filename ?? path.basename(filePath);
    return this.stageBytes(data, filename, opts?.mimeType, opts?.timeoutMs);
  }

  private routeForTarget(target: string): string {
    const { peer, agentId } = splitTarget(target);
    if (!agentId) {
      throw new Error(`Invalid agent target '${target}': missing agent id`);
    }
    return peer
      ? `/a2a/peers/${encodeURIComponent(peer)}/${encodeURIComponent(agentId)}/rpc`
      : `/a2a/local/${encodeURIComponent(agentId)}/rpc`;
  }

  private async resolveFileParts(opts?: SendTaskOptions): Promise<A2aFileContent[]> {
    const fileParts: A2aFileContent[] = [...(opts?.fileParts ?? [])];
    for (const f of opts?.files ?? []) {
      const staged = await this.stageFile(f);
      fileParts.push({
        name: staged.name,
        mimeType: staged.mime_type,
        uri: staged.uri,
      });
    }
    return fileParts;
  }

  /**
   * Send a unary A2A `message/send` task to a local or remote peer Agent.
   */
  async sendTask(
    target: string,
    prompt: string,
    opts?: SendTaskOptions,
  ): Promise<JsonRpcResponse<A2aTask>> {
    const fileParts = await this.resolveFileParts(opts);
    const rpc = buildMessageRpcRequest(
      this.nextId(),
      "message/send",
      prompt,
      fileParts,
      opts?.contextId,
      opts?.taskId,
    );
    return this.requestJson("POST", this.routeForTarget(target), {
      body: JSON.stringify(rpc),
      headers: {
        "Content-Type": "application/json",
        "X-Aether-Caller-Agent": opts?.callerAgent ?? this.defaultCallerAgent,
      },
      timeoutMs: opts?.timeoutMs ?? 620_000,
    });
  }

  /**
   * Stream incremental A2A `message/stream` events over SSE from a local or remote peer Agent.
   */
  async *streamTask(
    target: string,
    prompt: string,
    opts?: SendTaskOptions,
  ): AsyncGenerator<StreamEvent, void, void> {
    const fileParts = await this.resolveFileParts(opts);
    const rpc = buildMessageRpcRequest(
      this.nextId(),
      "message/stream",
      prompt,
      fileParts,
      opts?.contextId,
      opts?.taskId,
    );

    const controller = new AbortController();
    const timeoutMs = opts?.timeoutMs ?? 620_000;
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const resp = await this.fetchImpl(`${this.baseUrl}${this.routeForTarget(target)}`, {
        method: "POST",
        headers: this.authHeaders({
          "Content-Type": "application/json",
          Accept: "text/event-stream, application/json",
          "X-Aether-Caller-Agent": opts?.callerAgent ?? this.defaultCallerAgent,
        }),
        body: JSON.stringify(rpc),
        signal: controller.signal,
      });
      if (!resp.ok) {
        const errText = await resp.text();
        throw new Error(`AetherDesk Hub stream HTTP ${resp.status}: ${errText}`);
      }
      const ct = (resp.headers.get("content-type") ?? "").toLowerCase();
      if (!ct.includes("text/event-stream") || !resp.body) {
        const raw = await resp.text();
        yield classifyStreamEvent(raw);
        return;
      }

      const reader = resp.body.getReader();
      const decoder = new TextDecoder("utf-8");
      let buf = "";
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          break;
        }
        buf += decoder.decode(value, { stream: true });
        let nl = buf.indexOf("\n");
        while (nl !== -1) {
          const line = buf.slice(0, nl).replace(/\r$/, "");
          buf = buf.slice(nl + 1);
          if (line.startsWith("data:")) {
            const payload = line.slice(5).trim();
            if (payload && payload !== "[DONE]") {
              yield classifyStreamEvent(payload);
            }
          }
          nl = buf.indexOf("\n");
        }
      }
      const tail = buf.trim();
      if (tail.startsWith("data:")) {
        const payload = tail.slice(5).trim();
        if (payload && payload !== "[DONE]") {
          yield classifyStreamEvent(payload);
        }
      }
    } finally {
      clearTimeout(timer);
    }
  }

  async getTask(
    target: string,
    taskId: string,
    timeoutMs = 15_000,
  ): Promise<JsonRpcResponse<A2aTask>> {
    return this.requestJson("POST", this.routeForTarget(target), {
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: this.nextId(),
        method: "tasks/get",
        params: { id: taskId },
      }),
      headers: {
        "Content-Type": "application/json",
        "X-Aether-Caller-Agent": this.defaultCallerAgent,
      },
      timeoutMs,
    });
  }

  async cancelTask(
    target: string,
    taskId: string,
    timeoutMs = 15_000,
  ): Promise<JsonRpcResponse<A2aTask>> {
    return this.requestJson("POST", this.routeForTarget(target), {
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: this.nextId(),
        method: "tasks/cancel",
        params: { id: taskId },
      }),
      headers: {
        "Content-Type": "application/json",
        "X-Aether-Caller-Agent": this.defaultCallerAgent,
      },
      timeoutMs,
    });
  }

  /**
   * Authorize another peer to observe a task (and optionally cancel it), or revoke an existing
   * viewer authorization. Only the task owner (or local user) may grant or revoke access; the
   * host records the change in the task and audit log.
   */
  async authorizeTask(
    target: string,
    taskId: string,
    viewerPeerId: string,
    opts?: { canCancel?: boolean; revoked?: boolean; timeoutMs?: number },
  ): Promise<JsonRpcResponse<A2aTask>> {
    return this.requestJson("POST", this.routeForTarget(target), {
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: this.nextId(),
        method: "tasks/authorize",
        params: {
          id: taskId,
          viewerPeerId,
          canCancel: opts?.canCancel ?? false,
          revoked: opts?.revoked ?? false,
        },
      }),
      headers: {
        "Content-Type": "application/json",
        "X-Aether-Caller-Agent": this.defaultCallerAgent,
      },
      timeoutMs: opts?.timeoutMs ?? 15_000,
    });
  }
}
