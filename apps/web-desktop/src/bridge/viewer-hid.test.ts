import type { RuntimeBridge } from "@aetherdesk/core";
import { afterEach, expect, it, vi } from "vitest";
import { bindViewerInput, framePoint } from "./viewer-hid";

function surface() {
  return Object.assign(new EventTarget(), {
    width: 1600,
    height: 900,
    getBoundingClientRect: () => ({ left: 20, top: 36, width: 800, height: 800 }),
    focus: vi.fn(),
    setPointerCapture: vi.fn(),
    hasPointerCapture: () => true,
    releasePointerCapture: vi.fn(),
  });
}

function setup() {
  const canvas = surface();
  const bridge = {
    sendMouseButton: vi.fn(),
    sendMouseWheel: vi.fn(),
    sendKey: vi.fn(),
    releaseAllKeys: vi.fn(),
  };
  const keyboard = new EventTarget();
  vi.stubGlobal("window", keyboard);
  vi.stubGlobal("document", Object.assign(new EventTarget(), { body: keyboard }));
  const cleanup = bindViewerInput(
    canvas as unknown as HTMLCanvasElement,
    bridge as unknown as RuntimeBridge,
    7,
  );
  const pointer = (type: string, clientY: number) =>
    canvas.dispatchEvent(
      Object.assign(new Event(type, { cancelable: true }), {
        pointerId: 6,
        button: 2,
        clientX: 420,
        clientY,
      }),
    );
  const key = (type: string, repeat = false) =>
    keyboard.dispatchEvent(Object.assign(new Event(type), { code: "KeyA", repeat }));
  return { canvas, bridge, cleanup, pointer, key, keyboard };
}

afterEach(() => vi.unstubAllGlobals());

it("accounts for the title bar and both orientations of object-contain", () => {
  const c = surface() as unknown as HTMLCanvasElement;
  expect(framePoint(c, { clientX: 420, clientY: 210 })).toBeNull();
  expect(framePoint(c, { clientX: 420, clientY: 211 })).toEqual([0.5, 0]);
  c.width = 900;
  c.height = 1600;
  expect(framePoint(c, { clientX: 194, clientY: 436 })).toBeNull();
  expect(framePoint(c, { clientX: 195, clientY: 436 })).toEqual([0, 0.5]);
});

it("ignores bars, captures a drag and releases its original button at the edge", () => {
  const { pointer, bridge, canvas, cleanup } = setup();
  pointer("pointerdown", 90);
  pointer("wheel", 90);
  pointer("pointerup", 436);
  expect(bridge.sendMouseWheel).not.toHaveBeenCalled();
  expect(bridge.sendMouseButton).not.toHaveBeenCalled();
  expect(pointer("pointerdown", 436)).toBe(false);
  expect(canvas.setPointerCapture).toHaveBeenCalledWith(6);
  expect(bridge.sendMouseButton).toHaveBeenCalledWith(7, 0.5, 0.5, "right", true);
  pointer("pointerup", 900);
  expect(bridge.sendMouseButton).toHaveBeenLastCalledWith(7, 0.5, 1, "right", false);
  cleanup();
});

it.each(["pointercancel", "lostpointercapture"])("clears held input on %s", (name) => {
  const { pointer, bridge, cleanup } = setup();
  pointer("pointerdown", 436);
  pointer(name, 436);
  expect(bridge.sendMouseButton).toHaveBeenCalledTimes(1);
  expect(bridge.sendMouseButton).toHaveBeenCalledWith(7, 0.5, 0.5, "right", true);
  cleanup();
  expect(bridge.releaseAllKeys).toHaveBeenCalledTimes(1);
});

it("releases on blur and unbinds for dialogs, read-only or display changes", () => {
  const { keyboard, key, bridge, cleanup } = setup();
  key("keydown");
  keyboard.dispatchEvent(new Event("blur"));
  key("keydown", true);
  key("keyup");
  expect(bridge.releaseAllKeys).toHaveBeenCalledOnce();
  key("keydown");
  cleanup();
  key("keydown");
  key("keyup");
  expect(bridge.sendKey).toHaveBeenCalledTimes(2);
  expect(bridge.releaseAllKeys).toHaveBeenCalledTimes(2);
});
