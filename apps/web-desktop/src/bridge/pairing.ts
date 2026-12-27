import { useAetherStore } from "@aetherdesk/core";
import { Channel, invoke } from "@tauri-apps/api/core";
import { create } from "zustand";
import { notify } from "../components/Notifications";
import { isTauriRuntime } from "./desktop-bridge";

const messages = {
  accepted: "对方已同意配对，可连接设备",
  declined: "对方已拒绝配对",
  busy: "对方已有待处理申请或当前繁忙",
  expired: "申请已失效，请重新申请",
};
type Verdict = keyof typeof messages;
type Phase = "saving" | "sending" | "pending" | "cancelling" | "cancelled" | Verdict | "failed";
export const usePairing = create<Record<string, Phase>>(() => ({}));
export function waiting(phase?: Phase) {
  return phase === "saving" || phase === "sending" || phase === "pending" || phase === "cancelling";
}
function saved(id: string) {
  return useAetherStore.getState().config.saved_hosts.some((h) => h.id === id);
}
export function queuePairing(id: string) {
  if (isTauriRuntime() && !waiting(usePairing.getState()[id]))
    usePairing.setState({ [id]: "saving" });
}
// Only explicitly added devices are queued. Existing saved hosts never auto-request.
export function afterSave(hosts: readonly { id: string }[], success: boolean) {
  for (const { id } of hosts) {
    if (usePairing.getState()[id] !== "saving") continue;
    if (!success || !saved(id)) {
      usePairing.setState({ [id]: "failed" });
      continue;
    }
    void requestPairing(id);
  }
}
export async function cancelPairing(id: string) {
  if (!isTauriRuntime() || usePairing.getState()[id] !== "pending") return;
  usePairing.setState({ [id]: "cancelling" });
  try {
    await invoke("cancel_pairing", { hostId: id });
  } catch (err) {
    if (usePairing.getState()[id] === "cancelling") {
      usePairing.setState({ [id]: "pending" });
      notify(String(err), "error");
    }
  }
}

export async function requestPairing(id: string) {
  const phase = usePairing.getState()[id];
  if (!isTauriRuntime() || !saved(id) || (waiting(phase) && phase !== "saving")) return;
  const progress = new Channel<string>();
  usePairing.setState({ [id]: "sending" });
  progress.onmessage = () => {
    if (usePairing.getState()[id] === "sending") usePairing.setState({ [id]: "pending" });
  };
  try {
    const result = await invoke<Verdict | null>("request_pairing", { hostId: id, progress });
    if (result === null) {
      usePairing.setState({ [id]: "cancelled" });
      if (saved(id)) notify("已停止等待。已完成的配对可在对方电脑上解除。", "info");
      return;
    }
    usePairing.setState({ [id]: result });
    if (saved(id)) {
      notify(messages[result], result === "accepted" ? "success" : "info");
      if (result === "accepted") {
        void invoke("probe_saved_hosts_command").catch(() => {});
      }
    }
  } catch (err) {
    usePairing.setState({ [id]: "failed" });
    if (saved(id)) notify(String(err), "error");
  }
}

export type NearbyDevice = { id: string; label: string; direct_addr: string };

export function discoverNearby() {
  return invoke<NearbyDevice[]>("discover_nearby");
}

export function nearbySecondsLeft() {
  return invoke<number>("nearby_seconds_left");
}

// A modal can close while "show this device" is still in flight. Apply the
// final hide after that invocation even if the next dialog is already open.
let visibilityWrite = Promise.resolve();
export function setNearbyVisible(visible: boolean) {
  const write = visibilityWrite.then(() => invoke<void>("set_nearby_visible", { visible }));
  visibilityWrite = write.catch(() => {});
  return write;
}
