import type { RuntimeBridge } from "@aetherdesk/core";
import { openSharedFrames } from "./webview2-frames";

// Little-endian FourCCs follow the width and height in the compact IPC response.
const NV12 = 0x3231564e;
const RGBA = 0x41424752;

export function drawViewerFrame(
  canvas: HTMLCanvasElement,
  buffer: ArrayBuffer,
  compact: boolean,
  shared = false,
) {
  const offset = compact ? 12 : 8;
  if (buffer.byteLength < offset) throw new Error("画面数据不完整");
  const view = new DataView(buffer);
  const width = view.getUint32(0, true);
  const height = view.getUint32(4, true);
  const format = compact ? view.getUint32(8, true) : RGBA;
  const pixels = width * height;
  if (
    !pixels ||
    width > 8192 ||
    height > 8192 ||
    pixels > 8192 * 4320 ||
    (format !== RGBA && format !== NV12) ||
    (format === NV12 && (width % 2 || height % 2)) ||
    buffer.byteLength !== offset + pixels * (format === NV12 ? 1.5 : 4)
  )
    throw new Error("不支持的画面格式");

  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  const ctx = canvas.getContext("2d", { alpha: false, desynchronized: true });
  if (!ctx) throw new Error("无法打开本机画布");
  if (format === NV12) {
    const init: VideoFrameBufferInit & { transfer?: ArrayBuffer[] } = {
      format: "NV12",
      codedWidth: width,
      codedHeight: height,
      timestamp: Math.round(performance.now() * 1000),
      colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false },
      // WebView2 owns the shared mapping. It must never be detached or
      // transferred to an asynchronously drawn VideoFrame.
      ...(shared ? {} : { transfer: [buffer] }),
    };
    const frame = new VideoFrame(new Uint8Array(buffer, offset), init);
    try {
      ctx.drawImage(frame, 0, 0);
    } finally {
      frame.close();
    }
  } else {
    ctx.putImageData(new ImageData(new Uint8ClampedArray(buffer, offset), width, height), 0, 0);
  }
}

export type FrameState = "waiting" | "recovering" | "timeout" | "live";
type FrameBridge = Pick<
  RuntimeBridge,
  "takeLatestFrame" | "selectDisplay" | "requestViewerKeyframe" | "subscribeEvents"
>;

/** Match the decoder's empty-to-occupied wakeup. Coalesce every burst into one more pull. */
export function startViewerFrames(
  bridge: FrameBridge,
  canvas: HTMLCanvasElement,
  displayId: number | undefined,
  changed: (state: FrameState) => void,
  onDrawRate?: (fps: number) => void,
) {
  let active = true;
  let drawn = 0;
  let measuredAt = performance.now();
  let draining = false;
  let pending = false;
  let compact = typeof VideoFrame !== "undefined";
  let shared = compact ? openSharedFrames() : undefined;
  let state: FrameState = "waiting";
  const update = (next: FrameState) => {
    if (active && state !== next) {
      state = next;
      changed(next);
    }
  };
  const request = () => {
    if (active && displayId != null) {
      void bridge.requestViewerKeyframe?.(displayId).catch(() => {});
    }
  };
  const drain = async () => {
    if (!active || !bridge.takeLatestFrame) return;
    if (draining) {
      pending = true;
      return;
    }
    draining = true;
    try {
      let buffer: ArrayBuffer | null;
      if (shared) {
        try {
          buffer = await shared.read(displayId);
        } catch {
          shared.close();
          shared = undefined;
          request();
          return;
        }
      } else {
        buffer = await bridge.takeLatestFrame(displayId, compact);
      }
      if (!active || !buffer) return;
      try {
        drawViewerFrame(canvas, buffer, compact, !!shared);
        if (state !== "live")
          canvas.setAttribute?.("aria-label", shared ? "远控画面 · 共享内存" : "远控画面");
      } catch (error) {
        // Some WebViews expose VideoFrame but reject NV12, transfer lists or canvas import.
        if (!compact) throw error;
        if (shared) {
          shared.close();
          shared = undefined;
        } else {
          compact = false;
        }
        request();
        return;
      }
      drawn++;
      update("live");
    } catch {
      if (state !== "timeout") update(state === "live" ? "timeout" : "recovering");
    } finally {
      draining = false;
      if (active && pending) {
        pending = false;
        void drain();
      }
    }
  };

  const unsubscribe = bridge.subscribeEvents?.({ onViewerFrameReady: drain });
  // A previous ready event can predate the UI subscription, especially on resume.
  // Never block the drain on a display selection acknowledgement.
  if (displayId != null) {
    void bridge.selectDisplay?.(displayId).catch(() => {
      if (state !== "live") update("recovering");
    });
  }
  void drain();
  const poll = setInterval(() => {
    if (!active) return;
    const now = performance.now();
    if (onDrawRate && now - measuredAt >= 1000) {
      onDrawRate(Math.round((drawn * 1000) / (now - measuredAt)));
      drawn = 0;
      measuredAt = now;
    }
    void drain();
  }, 200);
  const timers = [1000, 2500, 5000, 8000].map((delay) =>
    setTimeout(() => {
      if (!active || state === "live") return;
      if (delay === 8000) {
        update("timeout");
        return;
      }
      update("recovering");
      request();
    }, delay),
  );
  return () => {
    active = false;
    shared?.close();
    unsubscribe?.();
    clearInterval(poll);
    for (const timer of timers) clearTimeout(timer);
  };
}
