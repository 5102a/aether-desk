import { afterEach, expect, it, vi } from "vitest";
import { openSharedFrames } from "./webview2-frames";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

function fixture() {
  type Handler = (event: {
    additionalData: { stream: number; serial: number; kind: string };
    getBuffer: () => ArrayBuffer;
  }) => void;
  let notify: Handler = () => {};
  const view = {
    addEventListener: vi.fn((_name: string, callback: Handler) => {
      notify = callback;
    }),
    releaseBuffer: vi.fn(),
  };
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {}, chrome: { webview: view } });
  invoke.mockResolvedValue(undefined);
  const reader = openSharedFrames();
  if (!reader) throw new Error("missing shared reader");
  function offer(serial: number, bytes: ArrayBuffer) {
    const stream = invoke.mock.calls[0]?.[1]?.stream;
    notify({ additionalData: { stream, serial, kind: "ad-frame" }, getBuffer: () => bytes });
  }
  return { view, reader, offer };
}

afterEach(() => {
  vi.unstubAllGlobals();
  invoke.mockReset();
  vi.useRealTimers();
});

it("handles either arrival order and releases resized and detached mappings", async () => {
  const { view, reader, offer } = fixture();
  const a = new ArrayBuffer(12);
  const b = new ArrayBuffer(20);
  invoke.mockResolvedValueOnce(1).mockResolvedValueOnce(1).mockResolvedValueOnce(2);
  const initial = reader.read(4);
  offer(1, a);
  expect(await initial).toBe(a);
  expect(await reader.read(4)).toBe(a);
  const resized = reader.read(4);
  await Promise.resolve();
  offer(2, b);
  expect(await resized).toBe(b);
  expect(view.releaseBuffer).toHaveBeenCalledWith(a);
  reader.close();
  reader.close();
  expect(view.releaseBuffer).toHaveBeenCalledWith(b);
  expect(view.releaseBuffer).toHaveBeenCalledTimes(2);
  offer(3, new ArrayBuffer(12));
  expect(view.releaseBuffer).toHaveBeenCalledTimes(3);
});

it("never hands a closed reader a late frame", async () => {
  const { view, reader, offer } = fixture();
  invoke.mockResolvedValueOnce(1);
  const pending = reader.read(0);
  await Promise.resolve();
  reader.close();
  offer(1, new ArrayBuffer(12));
  expect(await pending).toBeNull();
  expect(view.releaseBuffer).toHaveBeenCalledOnce();
});

it("bounds the wait on a runtime without a mapping notification", async () => {
  vi.useFakeTimers();
  const { reader } = fixture();
  invoke.mockResolvedValueOnce(5);
  const timedOut = expect(reader.read(0)).rejects.toThrow("共享画面不可用");
  await vi.advanceTimersByTimeAsync(1001);
  await timedOut;
  reader.close();
  expect(vi.getTimerCount()).toBe(0);
});
