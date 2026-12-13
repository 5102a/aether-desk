import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { after, before, describe, it } from "node:test";
import {
  AetherAgentHubClient,
  classifyStreamEvent,
  defaultDescriptorPath,
  handleMcpRequest,
  loadGatewayDescriptor,
  shouldPrintFinalSummary,
  splitTarget,
} from "../src/index.js";

describe("@5102a/aetherdesk-sdk unit & mock gateway tests", () => {
  const AUTH_TOKEN = "test-bearer-token-synthetic-0001";
  let server: http.Server;
  let baseUrl: string;
  let tmpDir: string;

  before(async () => {
    tmpDir = await mkdtemp(path.join(os.tmpdir(), "aether-js-sdk-test-"));
    server = http.createServer(async (req, res) => {
      const url = req.url ?? "/";
      if (req.method === "GET" && url === "/health") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            ok: true,
            device_name: "TestHost",
            endpoint_id: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            app_version: "0.7.0",
          }),
        );
        return;
      }

      const auth = req.headers.authorization ?? "";
      if (auth !== `Bearer ${AUTH_TOKEN}`) {
        res.writeHead(401, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: "unauthorized" }));
        return;
      }

      const chunks: Buffer[] = [];
      for await (const c of req) {
        chunks.push(Buffer.isBuffer(c) ? c : Buffer.from(c));
      }
      const bodyBuf = Buffer.concat(chunks);

      if (req.method === "GET" && url === "/hub/v1/agents") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            device_name: "TestHost",
            endpoint_id: "ep-test",
            gateway_url: baseUrl,
            local_agents: [
              {
                id: "codex",
                name: "Codex CLI",
                description: "Coding agent",
                adapter: "codex-cli",
                skills: ["coding"],
                streaming: true,
                auto_wake: true,
                available: true,
                model: "",
                card_json: "{}",
              },
            ],
            remote_peers: [],
          }),
        );
        return;
      }

      if (req.method === "POST" && url === "/hub/v1/discover") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify([
            {
              peer_id: "peer-1",
              peer_label: "RemoteNode",
              device_name: "RemoteNode",
              os: "macOS",
              arch: "aarch64",
              discovery_enabled: true,
              online: true,
              hub_enabled: true,
              agents: [],
              last_refreshed_unix: 1700000000,
              error: null,
            },
          ]),
        );
        return;
      }

      if (req.method === "POST" && url === "/hub/v1/artifacts") {
        const filename = String(req.headers["x-aether-filename"] ?? "file.bin");
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            artifact_id: "art_test_1",
            name: filename,
            mime_type: String(req.headers["content-type"] ?? "application/octet-stream"),
            size_bytes: bodyBuf.length,
            blake3_hex: "a".repeat(64),
            uri: `aether://artifact/ep-test/art_test_1/${filename}`,
          }),
        );
        return;
      }

      if (req.method === "POST" && url.endsWith("/rpc")) {
        const rpc = JSON.parse(bodyBuf.toString("utf8")) as {
          id: string;
          method: string;
          params?: { id?: string; message?: { parts?: Array<{ kind: string; text?: string; file?: { uri?: string } }> } };
        };

        if (rpc.method === "message/stream") {
          res.writeHead(200, { "Content-Type": "text/event-stream; charset=utf-8" });
          const ev1 = JSON.stringify({
            jsonrpc: "2.0",
            id: rpc.id,
            result: {
              kind: "status-update",
              final: false,
              status: { state: "working", message: { role: "agent", parts: [{ kind: "text", text: "Hello " }] } },
            },
          });
          const ev2 = JSON.stringify({
            jsonrpc: "2.0",
            id: rpc.id,
            result: {
              kind: "status-update",
              final: false,
              status: { state: "working", message: { role: "agent", parts: [{ kind: "text", text: "world\n" }] } },
            },
          });
          const evFinal = JSON.stringify({
            jsonrpc: "2.0",
            id: rpc.id,
            result: {
              kind: "status-update",
              final: true,
              status: { state: "completed", message: { role: "agent", parts: [{ kind: "text", text: "Hello world" }] } },
            },
          });
          res.write(`data: ${ev1}\n\n`);
          res.write(`data: ${ev2}\n\n`);
          res.write(`data: ${evFinal}\n\n`);
          res.write("data: [DONE]\n\n");
          res.end();
          return;
        }

        if (rpc.method === "tasks/cancel") {
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(
            JSON.stringify({
              jsonrpc: "2.0",
              id: rpc.id,
              result: {
                id: rpc.params?.id ?? "task_1",
                contextId: "ctx_1",
                status: { state: "canceled" },
              },
            }),
          );
          return;
        }

        const fileUri = rpc.params?.message?.parts?.find((p) => p.kind === "file")?.file?.uri ?? "";
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: rpc.id,
            result: {
              id: "task_echo_1",
              contextId: "ctx_1",
              status: {
                state: "completed",
                message: {
                  role: "agent",
                  parts: [{ kind: "text", text: `OK:${fileUri}` }],
                },
              },
            },
          }),
        );
        return;
      }

      res.writeHead(404, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "not found" }));
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const addr = server.address();
    assert.ok(addr && typeof addr === "object");
    baseUrl = `http://127.0.0.1:${addr.port}`;
  });

  after(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(tmpDir, { recursive: true, force: true });
  });

  it("resolves cross-platform descriptor paths and loads descriptor JSON", async () => {
    const winRoot = path.join("D:", "synthetic-profile");
    const unixRoot = "/var/tmp/synthetic-profile";
    assert.ok(
      defaultDescriptorPath("win32", { APPDATA: path.join(winRoot, "AppData", "Roaming") }, winRoot).endsWith(
        "agent-hub.json",
      ),
    );
    assert.ok(defaultDescriptorPath("darwin", {}, unixRoot).includes("Application Support"));
    assert.ok(defaultDescriptorPath("linux", {}, unixRoot).includes(".config"));
    assert.equal(
      defaultDescriptorPath("linux", { AETHER_HUB_DESCRIPTOR: "/tmp/custom-hub.json" }, unixRoot),
      "/tmp/custom-hub.json",
    );

    const descPath = path.join(tmpDir, "agent-hub.json");
    await writeFile(
      descPath,
      JSON.stringify({
        base_url: `${baseUrl}/`,
        auth_token: AUTH_TOKEN,
        endpoint_id: "ep-test",
        device_name: "TestHost",
      }),
      "utf8",
    );
    const desc = await loadGatewayDescriptor(descPath);
    assert.equal(desc.base_url, baseUrl);
    assert.equal(desc.auth_token, AUTH_TOKEN);
  });

  it("splits local and remote targets and deduplicates SSE stream frames", () => {
    assert.deepEqual(splitTarget("codex"), { peer: null, agentId: "codex" });
    assert.deepEqual(splitTarget("local:claude"), { peer: null, agentId: "claude" });
    assert.deepEqual(splitTarget("RemoteNode:claude"), { peer: "RemoteNode", agentId: "claude" });

    const delta = classifyStreamEvent(
      JSON.stringify({
        jsonrpc: "2.0",
        id: "1",
        result: {
          kind: "status-update",
          final: false,
          status: { state: "working", message: { parts: [{ kind: "text", text: "Hello\n" }] } },
        },
      }),
    );
    assert.equal(delta.isLiveDelta, true);
    assert.equal(delta.text, "Hello\n");
    assert.equal(shouldPrintFinalSummary("Hello\n", "Hello"), false);
    assert.equal(shouldPrintFinalSummary("", "Hello"), true);
  });

  it("supports health, agent listing, file staging, unary send, SSE stream, and cancel", async () => {
    const client = new AetherAgentHubClient({ baseUrl, authToken: AUTH_TOKEN });
    const h = await client.health();
    assert.equal(h.ok, true);

    const agents = await client.listAgents();
    assert.equal(agents.local_agents.length, 1);
    assert.equal(agents.local_agents[0].id, "codex");

    const samplePath = path.join(tmpDir, "note.txt");
    await writeFile(samplePath, "hello aether", "utf8");
    const sent = await client.sendTask("RemoteNode:claude", "Read note", { files: [samplePath] });
    assert.equal(sent.result?.status.state, "completed");
    assert.equal(sent.result?.status.message?.parts[0]?.kind, "text");
    assert.equal(
      (sent.result?.status.message?.parts[0] as { text: string }).text,
      "OK:aether://artifact/ep-test/art_test_1/note.txt",
    );

    const deltas: string[] = [];
    let sawFinal = false;
    for await (const ev of client.streamTask("local:codex", "Stream test")) {
      if (ev.isLiveDelta && ev.text) {
        deltas.push(ev.text);
      } else if (ev.state === "completed") {
        sawFinal = true;
      }
    }
    assert.equal(deltas.join(""), "Hello world\n");
    assert.equal(sawFinal, true);

    const canceled = await client.cancelTask("local:codex", "task_echo_1");
    assert.equal(canceled.result?.status.state, "canceled");
  });

  it("serves MCP initialize, tools/list, and tools/call over JSON-RPC", async () => {
    const client = new AetherAgentHubClient({ baseUrl, authToken: AUTH_TOKEN });
    const resolveClient = async () => client;

    const init = await handleMcpRequest({ jsonrpc: "2.0", id: 1, method: "initialize" }, resolveClient);
    assert.equal((init?.result as { serverInfo: { name: string } }).serverInfo.name, "aetherdesk-agent-hub");

    const tools = await handleMcpRequest({ jsonrpc: "2.0", id: 2, method: "tools/list" }, resolveClient);
    const toolList = (tools?.result as { tools: Array<{ name: string }> }).tools;
    assert.equal(toolList.length, 5);

    const call = await handleMcpRequest(
      {
        jsonrpc: "2.0",
        id: 3,
        method: "tools/call",
        params: { name: "hub_list_agents", arguments: { refresh: true } },
      },
      resolveClient,
    );
    assert.equal((call?.result as { isError: boolean }).isError, false);
    const text = (call?.result as { content: Array<{ text: string }> }).content[0].text;
    assert.ok(text.includes('"codex"'));
  });
});
