import { useAetherStore } from "@aetherdesk/core";
import { Channel, invoke } from "@tauri-apps/api/core";
import { create } from "zustand";
import { notify } from "../components/Notifications";
import { isTauriRuntime } from "./desktop-bridge";

const messages = {
  accepted: "对方已授权，可连接设备",
  declined: "对方已拒绝授权",
  busy: "对方已有待处理申请或当前繁忙",
  expired: "申请已失效，请重新申请",
};
type Verdict = keyof typeof messages;
type Phase = "saving" | "sending" | "pending" | Verdict | "failed";
export const usePairing = create<Record<string, Phase>>(() => ({}));
export function waiting(phase?: Phase) {
  return phase === "saving" || phase === "sending" || phase === "pending";
}
function saved(id: string) {
  return useAetherStore.getState().config.saved_hosts.some((h) => h.id === id);
}
export function queuePairing(id: string) {
  if (isTauriRuntime() && !waiting(usePairing.getState()[id]))
    usePairing.setState({ [id]: "saving" });
}
// Only manually imported links are queued. Existing saved hosts never auto-request.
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
export async function requestPairing(id: string) {
  const phase = usePairing.getState()[id];
  if (!isTauriRuntime() || !saved(id) || phase === "sending" || phase === "pending") return;
  const progress = new Channel<string>();
  usePairing.setState({ [id]: "sending" });
  progress.onmessage = () => {
    if (usePairing.getState()[id] === "sending") usePairing.setState({ [id]: "pending" });
  };
  try {
    const result = await invoke<Verdict>("request_pairing", { hostId: id, progress });
    usePairing.setState({ [id]: result });
    if (saved(id)) notify(messages[result], result === "accepted" ? "success" : "info");
  } catch (err) {
    usePairing.setState({ [id]: "failed" });
    if (saved(id)) notify(String(err), "error");
  }
}
