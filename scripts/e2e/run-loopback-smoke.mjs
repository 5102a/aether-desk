#!/usr/bin/env node
/**
 * Real Windows/local host -> viewer loopback smoke runner.
 *
 * The runner uses the real aether-host/aether-viewer binaries, isolated key
 * files and an isolated AETHER_CONFIG_DIR. It never emits endpoint IDs or
 * local addresses; only a sanitized evidence summary is written to stdout
 * and, optionally, to a JSON file.
 */

import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

export function parseArgs(argv) {
  const args = {
    host: process.env.AETHER_HOST_BIN || "",
    viewer: process.env.AETHER_VIEWER_BIN || "",
    frames: 5,
    out: null,
    timeoutMs: 30000,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--host" || token === "--viewer" || token === "--out") {
      const value = argv[++i];
      if (!value) throw new Error(`${token} 缺少参数值`);
      if (token === "--host") args.host = value;
      else if (token === "--viewer") args.viewer = value;
      else args.out = value;
    } else if (token === "--frames") {
      const value = Number(argv[++i]);
      if (!Number.isInteger(value) || value <= 0) throw new Error("--frames 必须是正整数");
      args.frames = value;
    } else if (token === "--timeout-ms") {
      const value = Number(argv[++i]);
      if (!Number.isInteger(value) || value <= 0) throw new Error("--timeout-ms 必须是正整数");
      args.timeoutMs = value;
    } else {
      throw new Error(`未知参数: ${token}`);
    }
  }
  if (!args.host || !args.viewer) {
    throw new Error("必须提供 --host <aether-host.exe> 与 --viewer <aether-viewer.exe>");
  }
  return args;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function fileInfo(filePath) {
  const stat = fs.statSync(filePath);
  return { bytes: stat.size, sha256: sha256File(filePath) };
}

function sha256File(filePath) {
  return crypto.createHash("sha256").update(fs.readFileSync(filePath)).digest("hex");
}

export function sanitizeLog(text) {
  const lines = [];
  for (const line of String(text).split(/\r?\n/)) {
    if (!line.trim()) continue;
    if (/authorized peer connected|aether-host ready|aether-viewer initialized|authorized peer|Route A2 handshake|received (?:P2P FEC|MoQ relay) video frame|sent synthetic demo frame|StillRefinementFrame|telemetry snapshot|E2E Route A2 verification/.test(line)) {
      lines.push(
        line
          .replace(/(endpoint_id|direct_addr|direct_addrs|peer|host)=([^\s,}\]]+)/g, "$1=<redacted>")
          .replace(/\b(?:\d{1,3}\.){3}\d{1,3}:\d+\b/g, "<redacted-addr>")
          .replace(/\b[0-9a-f]{32,}\b/gi, "<redacted-id>"),
      );
    }
  }
  return lines;
}

export function countMatches(text, pattern) {
  return (String(text).match(pattern) || []).length;
}

export function evaluateLoopbackResult({ exitCodes, expectedFrames, viewerLog, hostLog }) {
  const receivedP2pFrames = countMatches(viewerLog, /received P2P FEC video frame/g);
  const receivedFrames = countMatches(viewerLog, /received (?:P2P FEC|MoQ relay) video frame/g);
  const sentFrames = countMatches(hostLog, /sent synthetic demo frame/g);
  const stillReceived = viewerLog.includes("received lossless RGB StillRefinementFrame");
  const e2eComplete = viewerLog.includes("E2E Route A2 verification completed successfully");
  const frames = {
    sent: sentFrames,
    received: receivedFrames,
    received_p2p_fec: receivedP2pFrames,
    received_relay_cancellable: receivedFrames - receivedP2pFrames,
    still_refinement_received: stillReceived,
  };
  const failed =
    !Number.isInteger(exitCodes.viewer_print_id) ||
    exitCodes.viewer_print_id !== 0 ||
    exitCodes.viewer !== 0 ||
    exitCodes.host !== 0 ||
    sentFrames !== expectedFrames ||
    receivedFrames !== expectedFrames ||
    !stillReceived ||
    !e2eComplete;
  return {
    status: failed ? "fail" : "pass",
    frames,
    frame_chain_passed: !failed && frames.sent === expectedFrames && frames.received === expectedFrames,
  };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  for (const [label, binary] of [["host", args.host], ["viewer", args.viewer]]) {
    if (!fs.existsSync(binary)) throw new Error(`${label} 二进制不存在: ${binary}`);
  }
  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), "aetherdesk-loopback-"));
  const configDir = path.join(tempRoot, "config");
  const hostKey = path.join(tempRoot, "host.key");
  const viewerKey = path.join(tempRoot, "viewer.key");
  const addrFile = path.join(tempRoot, "host-addr.txt");
  const env = { ...process.env, AETHER_CONFIG_DIR: configDir, RUST_LOG: "info" };
  const hostBin = fileInfo(args.host);
  const viewerBin = fileInfo(args.viewer);
  const result = {
    schema: "aetherdesk.loopback-smoke/v1",
    generated_at: new Date().toISOString(),
    platform: `${process.platform}-${process.arch}`,
    binaries: { host: { ...hostBin, path: path.basename(args.host) }, viewer: { ...viewerBin, path: path.basename(args.viewer) } },
    expected_frames: args.frames,
    config_isolated: true,
    status: "failed",
    exit_codes: { viewer_print_id: null, viewer: null, host: null },
  };
  try {
    const printId = spawnSync(args.viewer, ["--key-file", viewerKey, "--print-id"], {
      encoding: "utf8",
      env,
      windowsHide: true,
      timeout: args.timeoutMs,
    });
    result.exit_codes.viewer_print_id = printId.status;
    if (printId.status !== 0) throw new Error(`viewer --print-id failed: ${printId.stderr || printId.error}`);
    const viewerId = printId.stdout.trim();
    if (!viewerId) throw new Error("viewer --print-id returned empty output");

    const host = spawn(args.host, [
      "--key-file", hostKey,
      "--allow-peer", viewerId,
      "--loopback",
      "--demo-frames", String(args.frames),
      "--once",
      "--print-addr-file", addrFile,
      "--device-name", "OKR-Loopback-Host",
    ], { env, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    let hostStdout = "";
    let hostStderr = "";
    host.stdout.on("data", (chunk) => { hostStdout += chunk.toString(); });
    host.stderr.on("data", (chunk) => { hostStderr += chunk.toString(); });
    const hostDone = new Promise((resolve) => {
      host.on("exit", (code, signal) => resolve({ code, signal }));
      host.on("error", (error) => resolve({ code: null, signal: null, error: error.message }));
    });

    const readyDeadline = Date.now() + args.timeoutMs;
    while (!fs.existsSync(addrFile) && Date.now() < readyDeadline && host.exitCode === null) {
      await sleep(50);
    }
    if (!fs.existsSync(addrFile)) {
      host.kill();
      throw new Error("host addr file was not created before timeout");
    }
    const addrText = fs.readFileSync(addrFile, "utf8");
    const hostId = /^endpoint_id=(.+)$/m.exec(addrText)?.[1]?.trim();
    const directAddr = /^direct_addr=(.+)$/m.exec(addrText)?.[1]?.trim();
    if (!hostId || !directAddr) throw new Error("host addr file did not contain endpoint_id/direct_addr");

    const viewer = spawnSync(args.viewer, [
      "--key-file", viewerKey,
      "--loopback",
      "--connect", hostId,
      "--direct-addr", directAddr,
      "--expect-frames", String(args.frames),
    ], {
      encoding: "utf8",
      env,
      windowsHide: true,
      timeout: args.timeoutMs,
    });
    result.exit_codes.viewer = viewer.status;
    const hostExit = await Promise.race([
      hostDone,
      sleep(Math.min(args.timeoutMs, 10000)).then(() => ({ timeout: true })),
    ]);
    if (hostExit.timeout && host.exitCode === null) host.kill();
    result.exit_codes.host = hostExit.code ?? host.exitCode;

    const viewerLog = `${viewer.stderr || ""}\n${viewer.stdout || ""}`;
    const hostLog = `${hostStderr}\n${hostStdout}`;
    const verdict = evaluateLoopbackResult({
      exitCodes: result.exit_codes,
      expectedFrames: args.frames,
      viewerLog,
      hostLog,
    });
    result.frames = verdict.frames;
    result.logs = {
      host: sanitizeLog(hostStderr + "\n" + hostStdout),
      viewer: sanitizeLog(viewer.stderr + "\n" + viewer.stdout),
    };
    result.status = verdict.status;
    result.frame_chain_passed = verdict.frame_chain_passed;
  } catch (error) {
    result.error = String(error.message || error);
  } finally {
    fs.rmSync(tempRoot, { recursive: true, force: true });
  }
  const output = JSON.stringify(result, null, 2) + "\n";
  if (args.out) {
    const target = path.resolve(args.out);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, output, "utf8");
  }
  process.stdout.write(output);
  process.exitCode = result.status === "pass" ? 0 : 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().catch((error) => {
    process.stderr.write(`${error.message || error}\n`);
    process.exitCode = 1;
  });
}
