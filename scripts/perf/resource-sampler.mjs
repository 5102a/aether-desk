import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import path from "node:path";
import os from "node:os";
import { summarizeSamples, summarizeTrend } from "./lib.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const WINDOWS_SAMPLER = path.join(HERE, "windows-resource-sampler.ps1");

function killChild(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  try {
    child.kill();
  } catch {
    // The sampler may have already exited.
  }
}

export function summarizeResourceSamples(samples) {
  const cpu = [];
  const rss = [];
  for (const sample of samples ?? []) {
    if (Number.isFinite(sample?.cpu_percent)) cpu.push(sample.cpu_percent);
    if (Number.isFinite(sample?.rss_mb)) rss.push(sample.rss_mb);
  }
  return {
    cpu_percent: summarizeSamples(cpu),
    rss_mb: summarizeSamples(rss),
  };
}

export function summarizeGpuSamples(samples) {
  const util = [];
  const memory = [];
  for (const sample of samples ?? []) {
    if (Number.isFinite(sample?.gpu_percent)) util.push(sample.gpu_percent);
    if (Number.isFinite(sample?.gpu_memory_mb)) memory.push(sample.gpu_memory_mb);
  }
  return {
    gpu_percent: summarizeSamples(util),
    gpu_memory_mb: summarizeSamples(memory),
  };
}

function parseWindowsLine(line, roleByPid, elapsedMs, samplesByRole) {
  const text = line.trim();
  if (!text) return;
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    return;
  }
  const parsedSamples = Array.isArray(parsed?.samples)
    ? parsed.samples
    : parsed?.samples
      ? [parsed.samples]
      : [];
  for (const sample of parsedSamples) {
    const role = roleByPid.get(Number(sample.pid));
    if (!role) continue;
    samplesByRole[role].push({
      elapsed_ms: Math.round(elapsedMs * 1000) / 1000,
      timestamp_utc: sample.timestamp_utc ?? null,
      cpu_percent: Number.isFinite(sample.cpu_percent) ? sample.cpu_percent : null,
      rss_mb: Number.isFinite(sample.rss_mb) ? sample.rss_mb : null,
    });
  }
}

function startWindowsProcessSampler({ roles, intervalMs, samplesByRole, startedAt }) {
  const roleByPid = new Map();
  for (const [role, pid] of Object.entries(roles)) {
    if (Number.isInteger(pid) && pid > 0) roleByPid.set(pid, role);
  }
  if (roleByPid.size === 0) return null;
  const pids = [...roleByPid.keys()].join(",");
  const child = spawn(
    "powershell.exe",
    [
      "-NoProfile",
      "-NonInteractive",
      "-WindowStyle",
      "Hidden",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      WINDOWS_SAMPLER,
      "-Pids",
      pids,
      "-IntervalMs",
      String(intervalMs),
    ],
    { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] },
  );
  let buffer = "";
  child.stdout.on("data", (chunk) => {
    buffer += chunk.toString("utf8");
    let newline = buffer.indexOf("\n");
    while (newline >= 0) {
      const line = buffer.slice(0, newline);
      buffer = buffer.slice(newline + 1);
      parseWindowsLine(line, roleByPid, performance.now() - startedAt, samplesByRole);
      newline = buffer.indexOf("\n");
    }
  });
  child.on("error", () => {});
  return child;
}

function startUnixProcessSampler({ roles, intervalMs, samplesByRole, startedAt }) {
  const roleByPid = new Map();
  for (const [role, pid] of Object.entries(roles)) {
    if (Number.isInteger(pid) && pid > 0) roleByPid.set(pid, role);
  }
  if (roleByPid.size === 0) return null;
  const logical = Math.max(1, os.cpus().length);
  const timer = setInterval(() => {
    const proc = spawnSync("ps", ["-o", "pid=,pcpu=,rss="], {
      encoding: "utf8",
      windowsHide: true,
      timeout: 2000,
    });
    if (proc.status !== 0) return;
    for (const line of proc.stdout.split(/\r?\n/)) {
      const [pidRaw, pcpuRaw, rssRaw] = line.trim().split(/\s+/);
      const role = roleByPid.get(Number(pidRaw));
      if (!role) continue;
      samplesByRole[role].push({
        elapsed_ms: Math.round((performance.now() - startedAt) * 1000) / 1000,
        timestamp_utc: new Date().toISOString(),
        cpu_percent: Number.isFinite(Number(pcpuRaw)) ? Number(pcpuRaw) / logical : null,
        rss_mb: Number.isFinite(Number(rssRaw)) ? Number(rssRaw) / 1024 : null,
      });
    }
  }, intervalMs);
  return { kill: () => clearInterval(timer), unixTimer: true };
}

function startGpuSampler({ intervalMs, startedAt }) {
  const probe = spawnSync(
    "nvidia-smi",
    ["--query-gpu=name", "--format=csv,noheader"],
    { encoding: "utf8", windowsHide: true, timeout: 4000 },
  );
  if (probe.status !== 0 || !probe.stdout.trim()) {
    return { child: null, samples: [], available: false, reason: "nvidia-smi unavailable" };
  }
  const child = spawn(
    "nvidia-smi",
    [
      "--query-gpu=utilization.gpu,memory.used",
      "--format=csv,noheader,nounits",
      `--loop-ms=${Math.max(100, intervalMs)}`,
    ],
    { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] },
  );
  const samples = [];
  let buffer = "";
  child.stdout.on("data", (chunk) => {
    buffer += chunk.toString("utf8");
    let newline = buffer.indexOf("\n");
    while (newline >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (line) {
        const [utilRaw, memRaw] = line.split(",").map((part) => Number(part.trim()));
        if (Number.isFinite(utilRaw) && Number.isFinite(memRaw)) {
          samples.push({
            elapsed_ms: Math.round((performance.now() - startedAt) * 1000) / 1000,
            timestamp_utc: new Date().toISOString(),
            gpu_percent: utilRaw,
            gpu_memory_mb: memRaw,
          });
        }
      }
      newline = buffer.indexOf("\n");
    }
  });
  child.on("error", () => {});
  return { child, samples, available: true, reason: null };
}

export function buildResourceSamplingReport({
  intervalMs,
  roles,
  samplesByRole,
  gpu,
  gpuSamples,
  gpuAvailable,
  gpuReason,
}) {
  const processes = {};
  let totalSamples = 0;
  for (const [role, pid] of Object.entries(roles)) {
    const samples = samplesByRole?.[role] ?? [];
    totalSamples += samples.length;
    processes[role] = {
      pid: Number.isInteger(pid) ? pid : null,
      samples,
      summary: summarizeResourceSamples(samples),
      trend: {
        cpu_percent: summarizeTrend(samples, "cpu_percent", 2),
        rss_mb: summarizeTrend(samples, "rss_mb", 2),
      },
    };
  }
  const gpuSummary = summarizeGpuSamples(gpuSamples ?? []);
  return {
    status: totalSamples > 0 ? "ok" : "blocked",
    reason: totalSamples > 0 ? null : "no process samples were collected",
    interval_ms: intervalMs,
    cpu_normalization: "percent_of_all_logical_cpus",
    process_sample_count: totalSamples,
    processes,
    gpu: {
      available: Boolean(gpuAvailable),
      reason: gpuReason ?? null,
      scope: "device_level_not_per_process",
      sample_count: (gpuSamples ?? []).length,
      samples: gpuSamples ?? [],
      summary: gpuSummary,
      trend: {
        gpu_percent: summarizeTrend(gpuSamples ?? [], "gpu_percent", 2),
        gpu_memory_mb: summarizeTrend(gpuSamples ?? [], "gpu_memory_mb", 2),
      },
    },
  };
}

export function startResourceSampler({ hostPid, viewerPid, intervalMs = 500 } = {}) {
  const roles = { host: hostPid ?? null, viewer: viewerPid ?? null };
  const samplesByRole = { host: [], viewer: [] };
  const startedAt = performance.now();
  const processChild =
    process.platform === "win32"
      ? startWindowsProcessSampler({ roles, intervalMs, samplesByRole, startedAt })
      : startUnixProcessSampler({ roles, intervalMs, samplesByRole, startedAt });
  const gpu = startGpuSampler({ intervalMs, startedAt });

  let stopped = false;
  return {
    async stop() {
      if (stopped) {
        return buildResourceSamplingReport({
          intervalMs,
          roles,
          samplesByRole,
          gpu: gpu.child,
          gpuSamples: gpu.samples,
          gpuAvailable: gpu.available,
          gpuReason: gpu.reason,
        });
      }
      stopped = true;
      killChild(processChild);
      killChild(gpu.child);
      await new Promise((resolve) => setTimeout(resolve, 80));
      return buildResourceSamplingReport({
        intervalMs,
        roles,
        samplesByRole,
        gpu: gpu.child,
        gpuSamples: gpu.samples,
        gpuAvailable: gpu.available,
        gpuReason: gpu.reason,
      });
    },
  };
}
