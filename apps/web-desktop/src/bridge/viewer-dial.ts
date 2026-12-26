import type { SavedHost } from "@aetherdesk/contracts";
import { type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { create } from "zustand";
import { isTauriRuntime } from "./desktop-bridge";
import { usePairing } from "./pairing";

// The workbench and topology can unmount during a dial. Keep a single attempt
// alive across tab changes, and finish cancellation before accepting another.
type Pending = { id: string; cancelling: boolean };
export const useViewerDial = create<{ pending: Pending | null }>(() => ({ pending: null }));

// A successful probe or grant can predate a host-side revocation. Invalidate
// both when a dial fails or the remote ends an established session, including
// one suspended in the workbench. Local exits keep the known-good device.
function forgetReadiness(id: string) {
  const state = useAetherStore.getState();
  if (!state.config.saved_hosts.some((host) => host.id === id)) return;
  if (usePairing.getState()[id] === "accepted") usePairing.setState({ [id]: "failed" });
  state.upsertHostProbe({
    id,
    online: false,
    rtt_ms: null,
    os: null,
    path_mode: null,
    privacy_active: false,
  });
}

export function finishDesktop(reason: string) {
  const state = useAetherStore.getState();
  const remote =
    state.activeViewer?.host_id ??
    state.suspendedSessions.find((item) => item.kind === "remote")?.hostId;
  if (reason && reason !== "已主动断开连接" && reason !== "已取消连接") {
    if (remote) forgetReadiness(remote);
    state.setViewerError(reason);
  }
  state.disconnectViewerSession();
}

export async function connectDesktop(bridge: RuntimeBridge, host: SavedHost) {
  if (useViewerDial.getState().pending) return;
  const state = useAetherStore.getState();
  state.setViewerError(null);
  const attempt = { id: host.id, cancelling: false };
  useViewerDial.setState({ pending: attempt });
  try {
    const session = await bridge.connectViewer(host.id, host.direct_addr, host.viewer_overrides);
    // Native events are generation-checked. A late command response must not
    // reopen a session after a disconnect or replace its updated displays.
    if (!isTauriRuntime() && useViewerDial.getState().pending === attempt)
      state.setActiveViewer(session);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    if (message !== "已取消连接" && useViewerDial.getState().pending === attempt) {
      if (isTauriRuntime()) forgetReadiness(host.id);
      state.setViewerError(message);
    }
  } finally {
    if (useViewerDial.getState().pending === attempt) useViewerDial.setState({ pending: null });
  }
}

export async function cancelDesktop(bridge: RuntimeBridge) {
  const pending = useViewerDial.getState().pending;
  if (!pending || pending.cancelling) return;
  useViewerDial.setState({ pending: { ...pending, cancelling: true } });
  try {
    await bridge.disconnectViewer();
  } catch (err) {
    useAetherStore.getState().setViewerError(err instanceof Error ? err.message : String(err));
  } finally {
    useViewerDial.setState({ pending: null });
  }
}
