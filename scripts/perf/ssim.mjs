import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { summarizeSamples } from "./lib.mjs";

const IMAGE_EXTENSIONS = new Set([".png", ".jpg", ".jpeg", ".bmp", ".webp", ".tif", ".tiff"]);

export function parseSsimOutput(text) {
  if (typeof text !== "string") return null;
  const matches = [...text.matchAll(/All:\s*([0-9]*\.?[0-9]+)/g)];
  if (matches.length === 0) return null;
  const value = Number(matches[matches.length - 1][1]);
  return Number.isFinite(value) && value >= 0 && value <= 1 ? value : null;
}

export function findFfmpeg(explicitPath = null) {
  const candidate = explicitPath || process.env.FFMPEG_PATH || "ffmpeg";
  try {
    const proc = spawnSync(candidate, ["-version"], {
      encoding: "utf8",
      windowsHide: true,
      timeout: 5000,
    });
    if (proc.status !== 0) return null;
    return candidate;
  } catch {
    return null;
  }
}

export function listImagePairs(referenceDir, capturedDir) {
  const listImages = (dir) =>
    readdirSync(dir)
      .filter((name) => IMAGE_EXTENSIONS.has(path.extname(name).toLowerCase()))
      .sort((a, b) => a.localeCompare(b));
  const refs = listImages(referenceDir);
  const caps = listImages(capturedDir);
  const capSet = new Set(caps);
  return refs
    .filter((name) => capSet.has(name))
    .map((name) => ({
      name,
      reference: path.join(referenceDir, name),
      captured: path.join(capturedDir, name),
    }));
}

export function runFfmpegSsim({ reference, captured, ffmpeg = "ffmpeg" }) {
  const proc = spawnSync(
    ffmpeg,
    [
      "-hide_banner",
      "-nostdin",
      "-i",
      reference,
      "-i",
      captured,
      "-lavfi",
      "[0:v][1:v]ssim",
      "-f",
      "null",
      "-",
    ],
    { encoding: "utf8", windowsHide: true, timeout: 30_000, maxBuffer: 10 * 1024 * 1024 },
  );
  const ssim = parseSsimOutput(`${proc.stderr ?? ""}\n${proc.stdout ?? ""}`);
  return {
    status: proc.status,
    ssim,
    error: proc.error ? String(proc.error.message ?? proc.error) : null,
    stderr_tail: (proc.stderr ?? "").split(/\r?\n/).slice(-8).join("\n"),
  };
}

function blocked(reason, requiredResource = "ffmpeg") {
  return {
    status: "blocked",
    reason,
    required_resource: requiredResource,
    tool: null,
    threshold: null,
    passed: null,
    sample_count: 0,
    summary: summarizeSamples([]),
    samples: [],
  };
}

export function runSsimComparison({
  referenceDir = null,
  capturedDir = null,
  pairs = null,
  threshold = 0.97,
  ffmpegPath = null,
} = {}) {
  const ffmpeg = findFfmpeg(ffmpegPath);
  if (!ffmpeg) {
    return {
      ...blocked("ffmpeg is not available on PATH", "ffmpeg"),
      threshold,
    };
  }
  let workPairs = [];
  if (Array.isArray(pairs) && pairs.length > 0) {
    workPairs = pairs.map((pair, index) => ({
      name: pair.name ?? `pair-${index}`,
      reference: pair.reference,
      captured: pair.captured,
    }));
  } else if (referenceDir && capturedDir) {
    if (!existsSync(referenceDir) || !statSync(referenceDir).isDirectory()) {
      return { ...blocked(`reference frame directory not found: ${referenceDir}`, "reference_frames"), threshold, tool: ffmpeg };
    }
    if (!existsSync(capturedDir) || !statSync(capturedDir).isDirectory()) {
      return { ...blocked(`captured frame directory not found: ${capturedDir}`, "captured_frames"), threshold, tool: ffmpeg };
    }
    workPairs = listImagePairs(referenceDir, capturedDir);
  }
  if (workPairs.length === 0) {
    return {
      ...blocked(
        "no matched reference/captured frame pairs were supplied; decoded frame export is not implemented in probe",
        "decoded_frame_export_and_reference_source",
      ),
      threshold,
      tool: ffmpeg,
    };
  }
  const samples = [];
  const errors = [];
  for (const pair of workPairs) {
    const result = runFfmpegSsim({ ...pair, ffmpeg });
    if (result.ssim === null) {
      errors.push(`${pair.name}: ${result.error ?? result.stderr_tail ?? `ffmpeg exit ${result.status}`}`);
      continue;
    }
    samples.push({ name: pair.name, reference: pair.reference, captured: pair.captured, ssim: result.ssim });
  }
  const summary = summarizeSamples(samples.map((sample) => sample.ssim));
  const passed =
    summary.sample_count > 0 &&
    errors.length === 0 &&
    summary.mean !== null &&
    summary.min !== null &&
    summary.mean >= threshold &&
    summary.min >= threshold;
  return {
    status: samples.length > 0 ? (passed ? "passed" : "failed") : "blocked",
    reason: errors.length > 0 ? errors.join("; ") : null,
    required_resource: null,
    tool: ffmpeg,
    threshold,
    passed,
    sample_count: summary.sample_count,
    summary,
    samples,
  };
}
