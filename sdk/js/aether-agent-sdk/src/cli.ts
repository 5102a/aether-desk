#!/usr/bin/env node
import {
  AetherAgentHubClient,
  extractDisplayText,
  shouldPrintFinalSummary,
} from "./client.js";
import { runMcpHubStdio } from "./mcp.js";

function printHelp(): void {
  console.log(`@5102a/aetherdesk-sdk — AetherDesk P2P A2A Agent Hub CLI

Usage:
  aether-hub status [--json]
  aether-hub list [--json]
  aether-hub discover [--json]
  aether-hub send <PEER:AGENT | AGENT> <PROMPT> [--file PATH]... [--stream] [--json]
  aether-hub tasks [--json]
  aether-hub get <TARGET> <TASK_ID> [--json]
  aether-hub authorize <TARGET> <TASK_ID> <VIEWER_PEER_ID> [--can-cancel] [--revoke] [--json]
  aether-hub cancel <TARGET> <TASK_ID> [--json]
  aether-hub mcp-hub                          Start MCP stdio server for Codex/Claude/Cursor/Agy
`);
}

function printRpcFailure(resp: { error?: { code: number; message: string } }, asJson: boolean): boolean {
  if (!resp.error) {
    return false;
  }
  if (asJson) {
    console.log(JSON.stringify(resp, null, 2));
  } else {
    console.error(`A2A error (${resp.error.code}): ${resp.error.message}`);
  }
  return true;
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  const cmd = args[0] ?? "help";
  const rest = args.slice(1);
  const asJson = rest.includes("--json");

  if (cmd === "help" || cmd === "-h" || cmd === "--help") {
    printHelp();
    return;
  }

  if (cmd === "mcp-hub") {
    await runMcpHubStdio();
    return;
  }

  const client = await AetherAgentHubClient.fromLocalGateway(undefined, "aether-hub-cli");

  switch (cmd) {
    case "status": {
      const snap = await client.getStatus();
      if (asJson) {
        console.log(JSON.stringify(snap, null, 2));
        return;
      }
      console.log(`AetherDesk A2A Agent Hub: ONLINE (${client.baseUrl})`);
      console.log(`  Device: ${snap.device_name} (${snap.endpoint_id})`);
      console.log(`  Local Agents (${snap.local_probes.length}):`);
      for (const p of snap.local_probes) {
        console.log(`    - ${p.id.padEnd(12)} [${p.available ? "ready" : "missing"}] ${p.resolved_path ?? p.detail}`);
      }
      console.log(`  Saved Peers (${snap.remote_peers.length}):`);
      for (const peer of snap.remote_peers) {
        console.log(
          `    - ${peer.peer_label.padEnd(16)} discovery=${peer.discovery_enabled} online=${peer.online} agents=${peer.agents.length}`,
        );
      }
      return;
    }
    case "list":
    case "ls": {
      const snap = await client.listAgents();
      if (asJson) {
        console.log(JSON.stringify(snap, null, 2));
        return;
      }
      console.log(`Local Agents (${snap.device_name}):`);
      for (const a of snap.local_agents) {
        console.log(`  local:${a.id.padEnd(12)} ${a.name.padEnd(18)} adapter=${a.adapter.padEnd(10)} available=${a.available}`);
      }
      console.log("\nRemote Peer Agents:");
      for (const p of snap.remote_peers) {
        if (p.agents.length === 0) {
          console.log(`  ${p.peer_label} (discovery=${p.discovery_enabled}, online=${p.online}, 0 agents)`);
        } else {
          for (const a of p.agents) {
            console.log(
              `  ${p.peer_label}:${a.id.padEnd(12)} ${a.name.padEnd(18)} adapter=${a.adapter.padEnd(10)} available=${a.available}`,
            );
          }
        }
      }
      return;
    }
    case "discover": {
      const peers = await client.discoverPeers();
      if (asJson) {
        console.log(JSON.stringify(peers, null, 2));
        return;
      }
      for (const p of peers) {
        console.log(`Peer ${p.peer_label}: online=${p.online}, agents=${p.agents.length}`);
        if (p.error) {
          console.log(`  note: ${p.error}`);
        }
        for (const a of p.agents) {
          console.log(`  -> ${p.peer_label}:${a.id} (${a.name}) [${a.adapter}]`);
        }
      }
      return;
    }
    case "tasks": {
      const tasks = await client.listTasks();
      if (asJson) {
        console.log(JSON.stringify(tasks, null, 2));
        return;
      }
      if (tasks.length === 0) {
        console.log("No A2A tasks recorded yet.");
        return;
      }
      for (const t of tasks) {
        console.log(`${t.task_id}  [${t.state}]  ${t.target_peer}:${t.target_agent}  prompt=${t.prompt_preview}`);
      }
      return;
    }
    case "get": {
      const [target, taskId] = rest.filter((tok) => tok !== "--json");
      if (!target || !taskId) {
        throw new Error("usage: aether-hub get <PEER:AGENT | AGENT> <TASK_ID> [--json]");
      }
      const resp = await client.getTask(target, taskId);
      if (printRpcFailure(resp, asJson)) {
        process.exitCode = 1;
        return;
      }
      if (asJson) {
        console.log(JSON.stringify(resp, null, 2));
        return;
      }
      const task = resp.result;
      console.log(`Task ${task?.id ?? taskId} [${task?.status?.state ?? "unknown"}]`);
      for (const auth of task?.authorizations ?? []) {
        console.log(`  viewer ${auth.peerId} canCancel=${auth.canCancel} revoked=${auth.revoked}`);
      }
      for (const art of task?.artifacts ?? []) {
        console.log(`  artifact ${art.artifactId} name=${art.name ?? ""}`);
      }
      const text = extractDisplayText(resp);
      if (text) {
        console.log(text);
      }
      return;
    }
    case "authorize":
    case "authorise": {
      const positional: string[] = [];
      let canCancel = false;
      let revoked = false;
      for (const tok of rest) {
        if (tok === "--can-cancel") {
          canCancel = true;
        } else if (tok === "--revoke") {
          revoked = true;
        } else if (tok === "--json") {
          // handled via asJson
        } else {
          positional.push(tok);
        }
      }
      const [target, taskId, viewerPeerId] = positional;
      if (!target || !taskId || !viewerPeerId) {
        throw new Error(
          "usage: aether-hub authorize <PEER:AGENT | AGENT> <TASK_ID> <VIEWER_PEER_ID> [--can-cancel] [--revoke] [--json]",
        );
      }
      const effectiveCanCancel = revoked ? false : canCancel;
      const resp = await client.authorizeTask(target, taskId, viewerPeerId, {
        canCancel: effectiveCanCancel,
        revoked,
      });
      if (printRpcFailure(resp, asJson)) {
        process.exitCode = 1;
        return;
      }
      if (asJson) {
        console.log(JSON.stringify(resp, null, 2));
        return;
      }
      console.log(
        `${revoked ? "Revoked" : "Authorized"} ${viewerPeerId} on task ${taskId} (canCancel=${effectiveCanCancel}, revoked=${revoked})`,
      );
      return;
    }
    case "cancel": {
      const [target, taskId] = rest.filter((tok) => tok !== "--json");
      if (!target || !taskId) {
        throw new Error("usage: aether-hub cancel <PEER:AGENT | AGENT> <TASK_ID> [--json]");
      }
      const resp = await client.cancelTask(target, taskId);
      if (printRpcFailure(resp, asJson)) {
        process.exitCode = 1;
        return;
      }
      if (asJson) {
        console.log(JSON.stringify(resp, null, 2));
        return;
      }
      console.log(`Task ${resp.result?.id ?? taskId} [${resp.result?.status?.state ?? "unknown"}]`);
      return;
    }
    case "send":
    case "call": {
      const files: string[] = [];
      const positional: string[] = [];
      let stream = false;
      let taskId: string | undefined;
      for (let i = 0; i < rest.length; i += 1) {
        const tok = rest[i];
        if (tok === "--file" || tok === "-f") {
          const val = rest[++i];
          if (!val) {
            throw new Error("missing value for --file");
          }
          files.push(val);
        } else if (tok === "--stream" || tok === "-s") {
          stream = true;
        } else if (tok === "--task-id") {
          const val = rest[++i];
          if (!val) {
            throw new Error("missing value for --task-id");
          }
          taskId = val;
        } else if (tok === "--json") {
          // handled via asJson
        } else {
          positional.push(tok);
        }
      }
      if (positional.length < 2) {
        throw new Error("usage: aether-hub send <PEER:AGENT | AGENT> <PROMPT> [--file PATH]... [--stream] [--task-id TASK_ID] [--json]");
      }
      const target = positional[0];
      const prompt = positional.slice(1).join(" ");

      if (stream) {
        let streamedBody = "";
        let endedWithNewline = true;
        let lastFinalText = "";
        let lastState = "";
        for await (const ev of client.streamTask(target, prompt, { files, taskId })) {
          if (asJson) {
            console.log(ev.raw);
            continue;
          }
          if (ev.isLiveDelta && ev.text) {
            if (!ev.text.startsWith("Waking ")) {
              streamedBody += ev.text;
            }
            endedWithNewline = ev.text.endsWith("\n");
            process.stdout.write(ev.text);
          } else {
            if (ev.text) {
              lastFinalText = ev.text;
            }
            if (ev.state) {
              lastState = ev.state;
            }
          }
        }
        if (!asJson) {
          if (!endedWithNewline) {
            process.stdout.write("\n");
          }
          if (shouldPrintFinalSummary(streamedBody, lastFinalText)) {
            const label = lastState && lastState !== "completed" ? lastState : "final";
            console.log(`--- ${label} ---\n${lastFinalText}`);
          }
        }
        return;
      }

      const resp = await client.sendTask(target, prompt, { files, taskId });
      if (asJson) {
        console.log(JSON.stringify(resp, null, 2));
        return;
      }
      if (printRpcFailure(resp, false)) {
        process.exitCode = 1;
        return;
      }
      const tid = resp.result?.id;
      const state = resp.result?.status?.state;
      if (tid) {
        console.log(`Task ${tid} [${state ?? "unknown"}]`);
      }
      const text = extractDisplayText(resp);
      console.log(text ?? JSON.stringify(resp, null, 2));
      return;
    }
    default:
      throw new Error(`unknown subcommand '${cmd}'. Run 'aether-hub --help'.`);
  }
}

main().catch((err) => {
  console.error(err instanceof Error ? err.message : String(err));
  process.exit(1);
});
