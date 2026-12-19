#!/usr/bin/env node
/**
 * Environment collectors for Android and PICO E2E readiness.
 * They only probe local environment/artifacts. A discovered device is NOT an E2E pass.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");

function nonEmpty(value) {
  return typeof value === "string" && value.trim().length > 0;
}

export function parseAdbDevices(output) {
  const devices = [];
  for (const line of String(output || "").split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("List of devices") || trimmed.startsWith("* daemon")) continue;
    const tokens = trimmed.split(/\s+/);
    if (tokens.length < 2) continue;
    const serial = tokens[0];
    const state = tokens[1];
    const attrs = {};
    for (const token of tokens.slice(2)) {
      const idx = token.indexOf(":");
      if (idx > 0) attrs[token.slice(0, idx)] = token.slice(idx + 1);
    }
    devices.push({
      serial,
      state,
      model: attrs.model || "",
      product: attrs.product || "",
      device: attrs.device || "",
      transport_id: attrs.transport_id || "",
      physical_serial: "",
    });
  }
  return devices;
}

export function isPicoDevice(device) {
  const haystack = `${device.model || ""} ${device.product || ""} ${device.device || ""}`.toLowerCase();
  return /(pico|a8110|spatial|pheye|merlin|seurat|hollywood)/.test(haystack);
}

function serialFromAdbTransport(serial) {
  if (!serial.startsWith("adb-")) return "";
  const remainder = serial.slice(4);
  const separator = remainder.indexOf("-");
  return separator > 0 ? remainder.slice(0, separator) : remainder;
}

export function adbDeviceIdentity(device) {
  if (nonEmpty(device.physical_serial)) return `physical:${device.physical_serial.trim()}`;
  const embedded = serialFromAdbTransport(device.serial || "");
  if (embedded) return `physical:${embedded}`;
  return `transport:${device.serial || device.transport_id || "unknown"}`;
}

export function uniqueAdbDevices(devices) {
  // Prefer the device's own ro.serialno. adb-<serial>-... TLS serials already
  // embed that serial; a wireless IP serial does not, so the collector resolves
  // it with adb shell getprop before calling this function.
  const byIdentity = new Map();
  for (const device of devices) {
    const key = adbDeviceIdentity(device);
    if (!byIdentity.has(key)) byIdentity.set(key, device);
  }
  return [...byIdentity.values()];
}

export function resolveAdbPhysicalSerial(adbPath, device, {
  timeoutMs = 8000,
  env = process.env,
  adbRunner = runAdb,
} = {}) {
  if (device.physical_serial) return { serial: device.physical_serial, source: "provided" };
  const embedded = serialFromAdbTransport(device.serial || "");
  if (embedded) return { serial: embedded, source: "adb_transport_serial" };
  if (!adbPath || !device.serial) return { serial: "", source: "unavailable" };
  const result = adbRunner(adbPath, ["-s", device.serial, "shell", "getprop", "ro.serialno"], {
    timeoutMs,
    env,
  });
  const serial = String(result.stdout || "").trim();
  if (result.ok && /^[A-Za-z0-9._:-]+$/.test(serial)) {
    return { serial, source: "ro.serialno" };
  }
  return { serial: "", source: "unavailable", error: result.error || "" };
}

function pathCandidates(env) {
  const names = process.platform === "win32" ? ["adb.exe", "adb"] : ["adb"];
  const dirs = [];
  if (nonEmpty(env.ADB_PATH)) dirs.push(path.dirname(env.ADB_PATH));
  for (const key of ["ANDROID_HOME", "ANDROID_SDK_ROOT"]) {
    if (nonEmpty(env[key])) dirs.push(path.join(env[key], "platform-tools"));
  }
  const pathValue = env.PATH || env.Path || "";
  dirs.push(...pathValue.split(path.delimiter).filter(Boolean));
  const out = [];
  for (const dir of dirs) {
    for (const name of names) out.push(path.join(dir, name));
  }
  if (process.platform === "win32" && nonEmpty(env.LOCALAPPDATA)) {
    out.push(path.join(env.LOCALAPPDATA, "Android", "Sdk", "platform-tools", "adb.exe"));
  }
  return [...new Set(out)];
}

export function findAdb(env = process.env) {
  if (nonEmpty(env.ADB_PATH) && fs.existsSync(env.ADB_PATH)) return env.ADB_PATH;
  for (const candidate of pathCandidates(env)) {
    try {
      if (fs.statSync(candidate).isFile()) return candidate;
    } catch {
      // continue
    }
  }
  return null;
}

export function runAdb(adbPath, args, { timeoutMs = 8000, env = process.env } = {}) {
  if (!adbPath) return { ok: false, status: null, stdout: "", stderr: "adb not found", error: "adb not found" };
  const proc = spawnSync(adbPath, args, {
    encoding: "utf8",
    timeout: timeoutMs,
    windowsHide: true,
    env: { ...env, PATHEXT: env.PATHEXT || ".COM;.EXE;.BAT;.CMD", ComSpec: env.ComSpec || "C:\\Windows\\System32\\cmd.exe" },
  });
  if (proc.error) {
    return { ok: false, status: null, stdout: proc.stdout || "", stderr: proc.stderr || "", error: proc.error.message };
  }
  return {
    ok: proc.status === 0,
    status: proc.status,
    stdout: proc.stdout || "",
    stderr: proc.stderr || "",
    error: proc.status === 0 ? null : (proc.stderr || proc.stdout || `adb exited ${proc.status}`).trim(),
  };
}

function statFile(filePath) {
  try {
    const stat = fs.statSync(filePath);
    return { path: filePath, exists: stat.isFile(), size_bytes: stat.size };
  } catch {
    return { path: filePath, exists: false, size_bytes: 0 };
  }
}

export function collectAndroid({
  env = process.env,
  repoRoot = REPO_ROOT,
  adbPath = findAdb(env),
  timeoutMs = 8000,
  adbRunner = runAdb,
} = {}) {
  const adbResult = adbPath
    ? adbRunner(adbPath, ["devices", "-l"], { timeoutMs, env })
    : { ok: false, status: null, stdout: "", stderr: "adb not found", error: "adb not found" };
  const allDevices = parseAdbDevices(adbResult.stdout);
  const onlineDevices = allDevices.filter((d) => d.state === "device");
  const identityFailures = [];
  const resolvedOnlineDevices = onlineDevices.map((device) => {
    const resolved = resolveAdbPhysicalSerial(adbPath, device, { timeoutMs, env, adbRunner });
    if (!resolved.serial) identityFailures.push({ serial: device.serial, error: resolved.error || resolved.source });
    return { ...device, physical_serial: resolved.serial, physical_serial_source: resolved.source };
  });
  const uniqueDevices = uniqueAdbDevices(resolvedOnlineDevices);
  const duplicateTransports = resolvedOnlineDevices.filter(
    (device) => uniqueDevices.find((unique) => adbDeviceIdentity(unique) === adbDeviceIdentity(device)) !== device,
  );
  const apkCandidates = [
    path.join(repoRoot, "apps", "android", "app", "build", "outputs", "apk", "debug", "app-debug.apk"),
    path.join(repoRoot, "apps", "android", "app", "build", "outputs", "apk", "release", "app-release.apk"),
  ];
  const aarCandidates = [
    path.join(repoRoot, "apps", "android", "aether-client-sdk", "build", "outputs", "aar", "aether-client-sdk-release.aar"),
    path.join(repoRoot, "apps", "android", "aether-client-sdk", "build", "outputs", "aar", "aether-client-sdk-debug.aar"),
  ];
  const apks = apkCandidates.map(statFile);
  const aars = aarCandidates.map(statFile);
  const apkBuilt = apks.some((item) => item.exists && item.size_bytes > 0);
  const aarBuilt = aars.some((item) => item.exists && item.size_bytes > 0);

  const blockers = [];
  if (!adbPath) blockers.push("adb_not_found");
  else if (!adbResult.ok) blockers.push(`adb_devices_failed:${adbResult.error || "unknown"}`);
  if (uniqueDevices.length === 0) blockers.push("no_android_device");
  if (!apkBuilt) blockers.push("android_apk_not_built");
  if (!aarBuilt) blockers.push("android_sdk_aar_not_built");
  if (uniqueDevices.length > 0 && uniqueDevices.length < 2) blockers.push("single_device_only_no_second_peer");

  return {
    schema: "aetherdesk.mobile-collector/v1",
    generated_at: new Date().toISOString(),
    platform: "android",
    host: { platform: process.platform, arch: process.arch, release: os.release() },
    adb: {
      path: adbPath,
      available: Boolean(adbPath),
      command_exit_code: adbResult.status,
      error: adbResult.error,
      raw_devices: allDevices,
      online_devices: onlineDevices,
      resolved_online_devices: resolvedOnlineDevices,
      unique_online_devices: uniqueDevices,
      duplicate_transports: duplicateTransports,
      identity_resolution_failures: identityFailures,
    },
    artifacts: { apks, aars, apk_built: apkBuilt, aar_built: aarBuilt },
    prerequisites: {
      adb: Boolean(adbPath),
      android_device: uniqueDevices.length > 0,
      second_peer: uniqueDevices.length >= 2,
      signed_apk: apkBuilt,
      sdk_aar: aarBuilt,
      system_capture_consent: false,
      accessibility_enabled: false,
      e2e_runner_configured: false,
    },
    e2e_status: "blocked",
    reason: blockers.length > 0 ? blockers.join("; ") : "Android device/artifacts detected, but no real E2E runner executed.",
    blockers,
    note: "Device detection is readiness evidence only; it is never a pass for pairing, streaming, input, clipboard or disconnect.",
  };
}

export function collectPico({
  env = process.env,
  repoRoot = REPO_ROOT,
  adbPath = findAdb(env),
  timeoutMs = 8000,
  adbRunner = runAdb,
} = {}) {
  const adbResult = adbPath
    ? adbRunner(adbPath, ["devices", "-l"], { timeoutMs, env })
    : { ok: false, status: null, stdout: "", stderr: "adb not found", error: "adb not found" };
  const devices = parseAdbDevices(adbResult.stdout);
  const onlinePicoDevices = devices
    .filter((d) => d.state === "device" && isPicoDevice(d))
    .map((device) => {
      const resolved = resolveAdbPhysicalSerial(adbPath, device, { timeoutMs, env, adbRunner });
      return { ...device, physical_serial: resolved.serial, physical_serial_source: resolved.source };
    });
  const picoDevices = uniqueAdbDevices(onlinePicoDevices);
  const spatialWorkbenchPath = env.SPATIAL_WORKBENCH_PATH || "";
  const spatialWorkbenchExists = Boolean(spatialWorkbenchPath && fs.existsSync(spatialWorkbenchPath));
  const aarCandidates = [
    path.join(repoRoot, "apps", "android", "aether-client-sdk", "build", "outputs", "aar", "aether-client-sdk-release.aar"),
    path.join(repoRoot, "apps", "android", "aether-client-sdk", "build", "outputs", "aar", "aether-client-sdk-debug.aar"),
  ];
  const aars = aarCandidates.map(statFile);
  const aarBuilt = aars.some((item) => item.exists && item.size_bytes > 0);
  const blockers = [];
  if (!nonEmpty(env.PICO_DEVICE_SERIAL) && picoDevices.length === 0) blockers.push("no_pico_device");
  if (!spatialWorkbenchExists) blockers.push("spatial_workbench_host_missing");
  if (!aarBuilt) blockers.push("aether_client_sdk_aar_not_built");
  blockers.push("pico_slot_surface_runner_not_configured");

  return {
    schema: "aetherdesk.pico-collector/v1",
    generated_at: new Date().toISOString(),
    platform: "pico",
    host: { platform: process.platform, arch: process.arch, release: os.release() },
    adb: {
      path: adbPath,
      available: Boolean(adbPath),
      command_exit_code: adbResult.status,
      error: adbResult.error,
      pico_devices: picoDevices,
    },
    environment: {
      PICO_DEVICE_SERIAL_set: nonEmpty(env.PICO_DEVICE_SERIAL),
      SPATIAL_WORKBENCH_PATH_set: nonEmpty(spatialWorkbenchPath),
      spatial_workbench_exists: spatialWorkbenchExists,
    },
    artifacts: { aars, aar_built: aarBuilt },
    prerequisites: {
      pico_os_6: false,
      spatial_workbench_host: spatialWorkbenchExists,
      sdk_aar_0_8_4: aarBuilt,
      multi_slot_runner: false,
      surface_hot_switch_probe: false,
      input_mapping_probe: false,
      rotation_probe: false,
      disconnect_probe: false,
    },
    e2e_status: "unavailable",
    reason: blockers.join("; "),
    blockers,
    note: "PICO requires real headset + Spatial Workbench runtime. No PICO case can be marked pass from static source inspection.",
  };
}

export function parseCollectorArgs(argv, platform) {
  const args = { out: null, json: false, help: false, platform };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--help" || token === "-h") args.help = true;
    else if (token === "--json") args.json = true;
    else if (token === "--out") {
      const value = argv[++i];
      if (!value) throw new Error("--out 缺少参数值");
      args.out = value;
    } else throw new Error(`未知参数: ${token}`);
  }
  return args;
}

export function runCollector(platform, argv, io = { stdout: process.stdout, stderr: process.stderr }) {
  let args;
  try {
    args = parseCollectorArgs(argv, platform);
  } catch (error) {
    io.stderr.write(`${error.message}\n`);
    return 2;
  }
  if (args.help) {
    io.stdout.write(`Usage: node scripts/e2e/collect-${platform}.mjs [--out <path>] [--json]\n`);
    return 0;
  }
  const result = platform === "android" ? collectAndroid() : collectPico();
  if (args.out) {
    const target = path.resolve(args.out);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, JSON.stringify(result, null, 2) + "\n", "utf8");
  }
  if (args.json) io.stdout.write(JSON.stringify(result, null, 2) + "\n");
  else {
    io.stdout.write(
      `${result.platform}: status=${result.e2e_status}; blockers=${result.blockers.join(",") || "none"}; reason=${result.reason}\n`,
    );
  }
  return result.e2e_status === "pass" ? 0 : 1;
}
