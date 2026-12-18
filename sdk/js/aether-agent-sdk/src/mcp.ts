import readline from "node:readline";
import { AetherAgentHubClient } from "./client.js";

export const MCP_PROTOCOL_VERSION = "2024-11-05";
export const SDK_VERSION = "0.8.2";

export function mcpToolDefinitions() {
  return [
    {
      name: "hub_list_agents",
      description:
        "List local and remote A2A AI Agents discovered across connected AetherDesk devices. Set refresh=true to run live P2P discovery over QUIC.",
      inputSchema: {
        type: "object",
        properties: {
          refresh: {
            type: "boolean",
            description: "Query all enabled remote peers live before listing.",
          },
        },
      },
    },
    {
      name: "hub_send_task",
      description:
        "Send an A2A task to a remote or local AI Agent (e.g. target='MacBook-Pro:claude' or 'local:codex'). Optional local file paths are staged as zero-copy aether://artifact URIs.",
      inputSchema: {
        type: "object",
        required: ["target", "prompt"],
        properties: {
          target: {
            type: "string",
            description: "Target agent in '<peer>:<agent_id>' format (or '<agent_id>' for local).",
          },
          prompt: {
            type: "string",
            description: "Instruction or question for the target agent.",
          },
          files: {
            type: "array",
            items: { type: "string" },
            description: "Optional local file paths to transfer with the task.",
          },
          context_id: {
            type: "string",
            description: "Optional A2A context ID for multi-turn continuation.",
          },
        },
      },
    },
    {
      name: "hub_get_task",
      description: "Query the status and output of an A2A task by task_id.",
      inputSchema: {
        type: "object",
        required: ["target", "task_id"],
        properties: {
          target: { type: "string" },
          task_id: { type: "string" },
        },
      },
    },
    {
      name: "hub_cancel_task",
      description: "Cancel a running A2A task on a local or remote agent.",
      inputSchema: {
        type: "object",
        required: ["target", "task_id"],
        properties: {
          target: { type: "string" },
          task_id: { type: "string" },
        },
      },
    },
    {
      name: "hub_stage_file",
      description: "Stage a local file into AetherDesk's BLAKE3 artifact store and return its aether://artifact/... URI.",
      inputSchema: {
        type: "object",
        required: ["path"],
        properties: {
          path: { type: "string", description: "Absolute or relative path to local file." },
        },
      },
    },
  ];
}

export async function executeMcpTool(
  toolName: string,
  args: Record<string, unknown>,
  client: AetherAgentHubClient,
): Promise<string> {
  switch (toolName) {
    case "hub_list_agents": {
      if (args.refresh === true) {
        await client.discoverPeers();
      }
      const list = await client.listAgents();
      return JSON.stringify(list, null, 2);
    }
    case "hub_send_task": {
      const target = String(args.target ?? "").trim();
      const prompt = String(args.prompt ?? "");
      if (!target) {
        throw new Error("missing required argument 'target'");
      }
      const files = Array.isArray(args.files)
        ? args.files.filter((x): x is string => typeof x === "string" && x.trim().length > 0)
        : undefined;
      const contextId = typeof args.context_id === "string" ? args.context_id : undefined;
      const resp = await client.sendTask(target, prompt, {
        files,
        contextId,
        callerAgent: "mcp-client",
      });
      return JSON.stringify(resp, null, 2);
    }
    case "hub_get_task": {
      const target = String(args.target ?? "").trim();
      const taskId = String(args.task_id ?? "").trim();
      if (!target || !taskId) {
        throw new Error("missing required arguments 'target' and 'task_id'");
      }
      const resp = await client.getTask(target, taskId);
      return JSON.stringify(resp, null, 2);
    }
    case "hub_cancel_task": {
      const target = String(args.target ?? "").trim();
      const taskId = String(args.task_id ?? "").trim();
      if (!target || !taskId) {
        throw new Error("missing required arguments 'target' and 'task_id'");
      }
      const resp = await client.cancelTask(target, taskId);
      return JSON.stringify(resp, null, 2);
    }
    case "hub_stage_file": {
      const filePath = String(args.path ?? "").trim();
      if (!filePath) {
        throw new Error("missing required argument 'path'");
      }
      const staged = await client.stageFile(filePath);
      return JSON.stringify(staged, null, 2);
    }
    default:
      throw new Error(`unknown MCP tool '${toolName}'`);
  }
}

export async function handleMcpRequest(
  req: Record<string, unknown>,
  resolveClient: () => Promise<AetherAgentHubClient>,
): Promise<Record<string, unknown> | null> {
  if (!("id" in req) || req.id === undefined) {
    // JSON-RPC notifications have no id and expect no reply.
    return null;
  }
  const id = req.id;
  const method = typeof req.method === "string" ? req.method : "";
  const params = (req.params && typeof req.params === "object"
    ? req.params
    : {}) as Record<string, unknown>;

  switch (method) {
    case "initialize":
      return {
        jsonrpc: "2.0",
        id,
        result: {
          protocolVersion: MCP_PROTOCOL_VERSION,
          capabilities: { tools: {} },
          serverInfo: {
            name: "aetherdesk-agent-hub",
            version: SDK_VERSION,
          },
        },
      };
    case "ping":
      return { jsonrpc: "2.0", id, result: {} };
    case "tools/list":
      return {
        jsonrpc: "2.0",
        id,
        result: { tools: mcpToolDefinitions() },
      };
    case "tools/call": {
      const toolName = typeof params.name === "string" ? params.name : "";
      const toolArgs = (params.arguments && typeof params.arguments === "object"
        ? params.arguments
        : {}) as Record<string, unknown>;
      try {
        const client = await resolveClient();
        const text = await executeMcpTool(toolName, toolArgs, client);
        return {
          jsonrpc: "2.0",
          id,
          result: {
            content: [{ type: "text", text }],
            isError: false,
          },
        };
      } catch (err) {
        return {
          jsonrpc: "2.0",
          id,
          result: {
            content: [{ type: "text", text: `Error: ${err instanceof Error ? err.message : String(err)}` }],
            isError: true,
          },
        };
      }
    }
    default:
      return {
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: `Method not found: ${method}` },
      };
  }
}

/**
 * Run AetherDesk's standard MCP stdio server directly in Node.js, bridging local AI IDEs/CLIs
 * (`Codex`, `Claude Code`, `Antigravity`, `Cursor`) to the running AetherDesk A2A Gateway.
 */
export async function runMcpHubStdio(descriptorPath?: string): Promise<void> {
  const rl = readline.createInterface({
    input: process.stdin,
    crlfDelay: Infinity,
  });

  const resolveClient = () => AetherAgentHubClient.fromLocalGateway(descriptorPath, "mcp-hub-js");

  for await (const rawLine of rl) {
    const trimmed = rawLine.trim();
    if (!trimmed) {
      continue;
    }
    let req: Record<string, unknown>;
    try {
      req = JSON.parse(trimmed) as Record<string, unknown>;
    } catch {
      continue;
    }
    const resp = await handleMcpRequest(req, resolveClient);
    if (resp) {
      process.stdout.write(`${JSON.stringify(resp)}\n`);
    }
  }
}
