import { invoke } from "@tauri-apps/api/core";

type BufferEvent = {
  additionalData?: { kind?: string; stream?: number; serial?: number };
  getBuffer(): ArrayBuffer;
};

interface WebView2 {
  addEventListener(name: "sharedbufferreceived", callback: (event: BufferEvent) => void): void;
  releaseBuffer(buffer: ArrayBuffer): void;
}

type Mapping = { serial: number; bytes: ArrayBuffer };

const listeners = new WeakMap<WebView2, Map<number, (mapping: Mapping) => void>>();
let nextStream = 1;

// A late WebView2 event can outlive the component which requested it. Keep a
// single listener on this WebView so even orphaned read-only views get released.
function register(view: WebView2) {
  const existing = listeners.get(view);
  if (existing) return existing;
  const readers = new Map<number, (mapping: Mapping) => void>();
  view.addEventListener("sharedbufferreceived", (event) => {
    const meta = event.additionalData;
    if (meta?.kind !== "ad-frame") return;
    const bytes = event.getBuffer();
    const reader = meta.stream != null && readers.get(meta.stream);
    if (reader && meta.serial != null) reader({ serial: meta.serial, bytes });
    else view.releaseBuffer(bytes);
  });
  listeners.set(view, readers);
  return readers;
}

// Pull one frame at a time. The native writer will not reuse the slot until
// the synchronous VideoFrame constructor has copied the current pixels.
export function openSharedFrames() {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
  const view = (window as Window & { chrome?: { webview?: WebView2 } }).chrome?.webview;
  if (!view?.releaseBuffer || !view.addEventListener) return;
  const readers = register(view);
  const stream = nextStream++;
  let current: Mapping | undefined;
  let signal: (() => void) | undefined;
  let closed = false;
  readers.set(stream, (mapping) => {
    if (current) view.releaseBuffer(current.bytes);
    current = mapping;
    signal?.();
  });

  return {
    async read(displayId?: number) {
      const serial = await invoke<number | null>("take_shared_viewer_frame", {
        stream,
        displayId: displayId ?? null,
      });
      if (closed || serial == null) return null;
      // The metadata response and the initial mapping arrive on different queues.
      if (current?.serial !== serial) {
        await new Promise<void>((resolve) => {
          const timeout = setTimeout(resolve, 1000);
          signal = () => {
            clearTimeout(timeout);
            resolve();
          };
        });
        signal = undefined;
      }
      if (closed) return null;
      if (current?.serial !== serial) throw new Error("共享画面不可用");
      return current.bytes;
    },
    close() {
      if (closed) return;
      closed = true;
      readers.delete(stream);
      signal?.();
      if (current) view.releaseBuffer(current.bytes);
      current = undefined;
      void invoke("release_shared_viewer_frame", { stream }).catch(() => {});
    },
  };
}
