import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { watchPairingInbox } from "./incoming-pairing";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

const stop = vi.fn();
const changed = () => {
  const handler = vi.mocked(listen).mock.lastCall?.[1];
  if (!handler) throw new Error("not subscribed");
  // The notification is never itself a grant target.
  handler({ event: "aether://pairing-changed", id: 0, payload: { ticket: 777, peer: "invalid" } });
};
const initial = [{ ticket: 1, peer: "a".repeat(64) }];
const update = vi.fn();
const unavailable = vi.fn();
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("window", new EventTarget());
  vi.mocked(listen).mockResolvedValue(stop);
  vi.mocked(invoke).mockResolvedValue([]);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

it("reads ready tickets on subscription, refreshes withdrawals and does not poll an idle host", async () => {
  vi.mocked(invoke).mockResolvedValueOnce(initial);
  const close = watchPairingInbox(update, unavailable);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(update).toHaveBeenCalledExactlyOnceWith(initial);
  expect(listen).toHaveBeenCalledWith("aether://pairing-changed", expect.any(Function));
  expect(invoke).toHaveBeenCalledExactlyOnceWith("pairing_requests");
  changed();
  await vi.advanceTimersByTimeAsync(0);
  expect(update).toHaveBeenLastCalledWith([]);
  close();
  expect(stop).toHaveBeenCalledOnce();
  window.dispatchEvent(new Event("focus"));
  expect(invoke).toHaveBeenCalledTimes(2);
});

it("does not resurrect a cancelled request from a late response or a stopped host", async () => {
  let deliver: (r: typeof initial) => void = () => {};
  vi.mocked(invoke).mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        deliver = resolve;
      }),
  );
  const close = watchPairingInbox(update, unavailable);
  await vi.advanceTimersByTimeAsync(0);
  changed();
  await vi.advanceTimersByTimeAsync(0);
  deliver(initial);
  await vi.advanceTimersByTimeAsync(0);
  expect(update).toHaveBeenCalledExactlyOnceWith([]);
  vi.mocked(invoke).mockResolvedValueOnce(initial);
  window.dispatchEvent(new Event("focus"));
  close();
  await vi.advanceTimersByTimeAsync(0);
  expect(update).toHaveBeenCalledOnce();
});

it("recovers from a broken subscription and a failed read without reloading the page", async () => {
  vi.mocked(listen).mockRejectedValueOnce(Error("unavailable"));
  vi.mocked(invoke).mockRejectedValueOnce(Error("unavailable")).mockResolvedValue(initial);
  const close = watchPairingInbox(update, unavailable);
  await vi.advanceTimersByTimeAsync(3_100);
  expect(unavailable).toHaveBeenCalledOnce();
  expect(listen).toHaveBeenCalledTimes(2);
  expect(update).toHaveBeenLastCalledWith(initial);
  close();
  expect(stop).toHaveBeenCalledOnce();
});

it("detaches a late listener when the service stops while subscribing", async () => {
  const close = watchPairingInbox(update, unavailable);
  close();
  await vi.advanceTimersByTimeAsync(0);
  expect(stop).toHaveBeenCalledOnce();
  expect(invoke).not.toHaveBeenCalled();
});
