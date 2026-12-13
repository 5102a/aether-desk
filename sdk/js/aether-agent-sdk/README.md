# `@5102a/aetherdesk-sdk`

Official **TypeScript / Node.js SDK**, **CLI (`aether-hub`)**, and **MCP stdio server (`aether-mcp-hub`)** for [AetherDesk](https://github.com/5102a/aether-desk)'s built-in end-to-end encrypted P2P **A2A (Agent2Agent) Agent Hub**.

- **Zero runtime dependencies** (Node.js 18.18+ built-in `fetch` & Web Streams).
- **Auto-discovers** the local AetherDesk A2A Gateway (`agent-hub.json`) on Windows, macOS, and Linux.
- **Cross-device A2A RPC & SSE streaming** (`message/send`, `message/stream`, `tasks/get`, `tasks/cancel`).
- **Cross-device BLAKE3 artifact transfer** (`stageFile` / `files: [...]` -> `aether://artifact/...`).
- **Built-in MCP stdio server** (`npx -y -p @5102a/aetherdesk-sdk aether-mcp-hub`) for Codex, Claude Code, Antigravity, and Cursor.

## Installation

```bash
npm install @5102a/aetherdesk-sdk
```

Or run directly with `npx`:

```bash
npx -y -p @5102a/aetherdesk-sdk aether-hub list
npx -y -p @5102a/aetherdesk-sdk aether-hub discover
npx -y -p @5102a/aetherdesk-sdk aether-hub send MacBook-Pro:claude "Summarize this log" --file ./app.log --stream
```

## TypeScript Quickstart

```ts
import { AetherAgentHubClient } from "@5102a/aetherdesk-sdk";

const hub = await AetherAgentHubClient.fromLocalGateway();

// 1. Discover remote peers & list available agents
await hub.discoverPeers();
const catalog = await hub.listAgents();
console.log("Local:", catalog.local_agents.map((a) => a.id));

// 2. Send a task with a file attachment and stream incremental deltas
for await (const ev of hub.streamTask("MacBook-Pro:claude", "Review the attached diff", {
  files: ["./changes.patch"],
})) {
  if (ev.isLiveDelta && ev.text) {
    process.stdout.write(ev.text);
  }
}
```

## MCP Client Configuration (Codex / Claude Code / Cursor / Antigravity)

```json
{
  "mcpServers": {
    "aetherdesk-hub": {
      "command": "npx",
      "args": ["-y", "-p", "@5102a/aetherdesk-sdk", "aether-mcp-hub"]
    }
  }
}
```

## License

Dual-licensed under **MIT OR Apache-2.0**.
