import type { RuntimeBridgeEventHandlers } from "@aetherdesk/core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { drawViewerFrame, startViewerFrames } from "./viewer-frames";

function pixels(compact: boolean) {
  const buffer = new ArrayBuffer(compact ? 18 : 24);
  const header = new DataView(buffer);
  header.setUint32(0, 2, true);
  header.setUint32(4, 2, true);
  if (compact) header.setUint32(8, 0x3231564e, true);
  return buffer;
}

function fixture() {
  let events: RuntimeBridgeEventHandlers = {};
  const unsubscribe = vi.fn();
  const bridge = {
    selectDisplay: vi.fn().mockResolvedValue(undefined),
    requestViewerKeyframe: vi.fn().mockResolvedValue(undefined),
    takeLatestFrame: vi.fn().mockResolvedValue(null),
    subscribeEvents: (handlers: RuntimeBridgeEventHandlers) => {
      events = handlers;
      return unsubscribe;
    },
  };
  const ctx = { drawImage: vi.fn(), putImageData: vi.fn() };
  const canvas = { width: 1, height: 1, getContext: () => ctx } as unknown as HTMLCanvasElement;
  const changed = vi.fn();
  const rate = vi.fn();
  const ready = () => events.onViewerFrameReady?.();
  const start = () => startViewerFrames(bridge, canvas, 7, changed, rate);
  return { bridge, canvas, ctx, changed, rate, start, ready, unsubscribe };
}

const close = vi.fn();
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("ImageData", class {});
  vi.stubGlobal(
    "VideoFrame",
    class {
      close = close;
    },
  );
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it("drains the first available frame before selection acknowledgement and closes it", async () => {
  const f = fixture();
  f.bridge.selectDisplay.mockReturnValue(new Promise(() => {}));
  f.bridge.takeLatestFrame.mockResolvedValueOnce(pixels(true));
  const stop = f.start();
  await vi.advanceTimersByTimeAsync(1010);
  expect(f.bridge.takeLatestFrame).toHaveBeenCalledWith(7, true);
  expect(f.changed).toHaveBeenCalledWith("live");
  expect(f.rate).toHaveBeenCalledWith(1);
  expect(f.bridge.requestViewerKeyframe).not.toHaveBeenCalled();
  expect(f.ctx.drawImage).toHaveBeenCalledOnce();
  expect(close).toHaveBeenCalledOnce();
  stop();
  expect(vi.getTimerCount()).toBe(0);
  expect(f.unsubscribe).toHaveBeenCalledOnce();
});

it("coalesces wakeups while busy and ignores a stale response after switching displays", async () => {
  const f = fixture();
  let release!: (v: ArrayBuffer | null) => void;
  f.bridge.takeLatestFrame.mockImplementation(
    () =>
      new Promise((resolve) => {
        release = resolve;
      }),
  );
  const stop = f.start();
  for (let i = 0; i < 100; i++) f.ready();
  expect(f.bridge.takeLatestFrame).toHaveBeenCalledOnce();
  release(null);
  await Promise.resolve();
  expect(f.bridge.takeLatestFrame).toHaveBeenCalledTimes(2);
  stop();
  release(pixels(true));
  await Promise.resolve();
  f.ready();
  expect(f.ctx.drawImage).not.toHaveBeenCalled();
  expect(f.changed).not.toHaveBeenCalled();
  expect(f.bridge.takeLatestFrame).toHaveBeenCalledTimes(2);
});

it("falls back once to RGBA when a WebView cannot import NV12", async () => {
  const f = fixture();
  f.ctx.drawImage.mockImplementationOnce(() => {
    throw new Error("unsupported");
  });
  f.bridge.takeLatestFrame.mockResolvedValueOnce(pixels(true)).mockResolvedValueOnce(pixels(false));
  const stop = f.start();
  await vi.advanceTimersByTimeAsync(201);
  expect(close).toHaveBeenCalledOnce();
  expect(f.bridge.requestViewerKeyframe).toHaveBeenCalledTimes(1);
  expect(f.bridge.takeLatestFrame).toHaveBeenLastCalledWith(7, false);
  expect(f.ctx.putImageData).toHaveBeenCalledTimes(1);
  expect(f.changed).toHaveBeenCalledWith("live");
  stop();
});

it("limits first-frame recovery requests but still accepts late frames", async () => {
  const f = fixture();
  vi.stubGlobal("VideoFrame", undefined);
  const stop = f.start();
  await vi.advanceTimersByTimeAsync(15000);
  expect(f.changed.mock.calls).toEqual([["recovering"], ["timeout"]]);
  expect(f.bridge.requestViewerKeyframe).toHaveBeenCalledTimes(3);
  f.bridge.takeLatestFrame.mockResolvedValueOnce(pixels(false));
  f.ready();
  await Promise.resolve();
  expect(f.changed).toHaveBeenLastCalledWith("live");
  expect(f.ctx.putImageData).toHaveBeenCalledOnce();
  stop();
});

it("rejects truncated buffers, unknown FourCCs and huge dimensions before resizing", () => {
  const { canvas } = fixture();
  for (const [offset, value] of [
    [0, 0],
    [4, 0xffffffff],
    [8, 1],
    [0, 3],
  ] as const) {
    const buf = pixels(true);
    new DataView(buf).setUint32(offset, value, true);
    expect(() => drawViewerFrame(canvas, buf, true)).toThrow();
  }
  expect(() => drawViewerFrame(canvas, pixels(true).slice(0, -1), true)).toThrow();
  expect(() => drawViewerFrame(canvas, new ArrayBuffer(4), false)).toThrow();
  expect(canvas.width).toBe(1);
});
