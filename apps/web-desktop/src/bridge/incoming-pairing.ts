import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type IncomingRequest = { ticket: number; peer: string };

// Subscribe before the first read. Never use a remote event payload as a grant
// target. The native host owns the live tickets, including explicit withdrawals.
export function watchPairingInbox(
  update: (list: IncomingRequest[]) => void,
  unavailable: () => void,
) {
  let stop: UnlistenFn | undefined;
  let closed = false;
  let failed = false;
  let revision = 0;
  let retry: ReturnType<typeof setTimeout> | undefined;

  async function refresh() {
    if (closed) return;
    clearTimeout(retry);
    const current = ++revision;
    try {
      const requests = await invoke<IncomingRequest[]>("pairing_requests");
      if (closed || revision !== current) return;
      update(requests);
      failed = false;
    } catch {
      if (closed || revision !== current) return;
      update([]);
      if (!failed) unavailable();
      failed = true;
      retry = setTimeout(refresh, 2000);
    }
  }

  async function subscribe() {
    try {
      const unsubscribe = await listen("aether://pairing-changed", refresh);
      if (closed) return unsubscribe();
      stop = unsubscribe;
    } catch {
      if (closed) return;
      // A broken event channel must not make explicit requests invisible.
      retrySubscription = setTimeout(subscribe, 3000);
    }
    void refresh();
  }
  let retrySubscription: ReturnType<typeof setTimeout> | undefined;
  window.addEventListener("focus", refresh);
  void subscribe();
  return () => {
    closed = true;
    stop?.();
    clearTimeout(retry);
    clearTimeout(retrySubscription);
    window.removeEventListener("focus", refresh);
  };
}
