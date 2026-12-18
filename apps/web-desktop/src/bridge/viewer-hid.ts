import type { RuntimeBridge } from "@aetherdesk/core";
import { domButtonToPointerButton, domCodeToHidUsage } from "./hid-map";

// The DOM box includes the black bars around a centered object-contain frame.
export function framePoint(
  canvas: HTMLCanvasElement,
  event: Pick<MouseEvent, "clientX" | "clientY">,
  dragging = false,
): [number, number] | null {
  const rect = canvas.getBoundingClientRect();
  if (!canvas.width || !canvas.height || !rect.width || !rect.height) return null;
  const scale = Math.min(rect.width / canvas.width, rect.height / canvas.height);
  const width = canvas.width * scale;
  const height = canvas.height * scale;
  const x = (event.clientX - rect.left - (rect.width - width) / 2) / width;
  const y = (event.clientY - rect.top - (rect.height - height) / 2) / height;
  if (!dragging && (x < 0 || x > 1 || y < 0 || y > 1)) return null;
  return [Math.min(1, Math.max(0, x)), Math.min(1, Math.max(0, y))];
}

export function bindViewerInput(
  canvas: HTMLCanvasElement,
  bridge: RuntimeBridge,
  displayId: number,
) {
  const controller = new AbortController();
  const { signal } = controller;
  const keys = new Set<number>();
  let drag: { id: number; button: number; point: [number, number] } | undefined;

  function release() {
    const pointer = drag;
    drag = undefined;
    if (pointer) {
      bridge.sendMouseButton?.(
        displayId,
        ...pointer.point,
        domButtonToPointerButton(pointer.button),
        false,
      );
      if (canvas.hasPointerCapture(pointer.id)) canvas.releasePointerCapture(pointer.id);
    }
    if (pointer || keys.size) bridge.releaseAllKeys?.();
    keys.clear();
  }

  function key(e: KeyboardEvent) {
    const hid = domCodeToHidUsage(e.code);
    if (hid == null || !bridge.sendKey) return;
    const down = e.type === "keydown";
    if (down) {
      if (e.defaultPrevented || (e.target !== document.body && e.target !== canvas)) return;
      if (e.repeat && !keys.has(hid)) return;
      keys.add(hid);
    } else if (!keys.delete(hid)) return;
    e.preventDefault();
    bridge.sendKey(hid, down);
  }

  window.addEventListener("keydown", key, { signal });
  window.addEventListener("keyup", key, { signal });
  window.addEventListener("blur", release, { signal });
  document.addEventListener("visibilitychange", release, { signal });
  canvas.addEventListener(
    "pointerdown",
    (e) => {
      if (drag || !bridge.sendMouseButton || e.button < 0 || e.button > 4) return;
      const point = framePoint(canvas, e);
      if (!point) return;
      // Prevent WebView middle-click autoscroll from taking pointer capture.
      e.preventDefault();
      canvas.focus({ preventScroll: true });
      canvas.setPointerCapture(e.pointerId);
      drag = { id: e.pointerId, button: e.button, point };
      bridge.sendMouseButton(displayId, ...point, domButtonToPointerButton(e.button), true);
    },
    { signal },
  );
  canvas.addEventListener(
    "pointermove",
    (e) => {
      if (drag && e.pointerId !== drag.id) return;
      const point = framePoint(canvas, e, !!drag);
      if (point && drag) drag.point = point;
      if (point) bridge.sendPointerMove?.(displayId, ...point, e.movementX, e.movementY);
    },
    { signal },
  );
  canvas.addEventListener(
    "pointerup",
    (e) => {
      if (drag?.id !== e.pointerId) return;
      const point = framePoint(canvas, e, true);
      if (!point) return release();
      const button = drag.button;
      drag = undefined;
      bridge.sendMouseButton?.(displayId, ...point, domButtonToPointerButton(button), false);
    },
    { signal },
  );
  function cancel(e: PointerEvent) {
    if (drag?.id === e.pointerId) release();
  }
  canvas.addEventListener("pointercancel", cancel, { signal });
  canvas.addEventListener("lostpointercapture", cancel, { signal });
  canvas.addEventListener(
    "wheel",
    (e) => {
      const point = framePoint(canvas, e);
      if (!point) return;
      e.preventDefault();
      bridge.sendMouseWheel?.(displayId, ...point, -e.deltaX / 120, -e.deltaY / 120);
    },
    { signal, passive: false },
  );

  return () => {
    controller.abort();
    release();
  };
}
