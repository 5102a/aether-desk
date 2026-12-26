import type { PeerEntry } from "@aetherdesk/contracts";
import { useAetherStore } from "@aetherdesk/core";
import { Button } from "@heroui/react";
import { ShieldCheck } from "@phosphor-icons/react";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { isTauriRuntime } from "../bridge/desktop-bridge";
import { type IncomingRequest, watchPairingInbox } from "../bridge/incoming-pairing";
import { MacAccessStatus, useMacHostAccess } from "./MacHostAccess";
import { AetherModal } from "./Modals";
import { notify } from "./Notifications";

// The app shell owns a single subscription, even while routes, modals and the
// immersive viewer mount and unmount. A remote session must never approve a peer.
export function usePairingInbox() {
  const host = useAetherStore((s) => s.hostStatus.state);
  const viewing = useAetherStore((s) => s.activeViewer !== null);
  const enabled = isTauriRuntime() && (host === "listening" || host === "connected");
  const [requests, setRequests] = useState<IncomingRequest[]>([]);
  const [choice, setChoice] = useState<{ ticket: number; open: boolean } | null>(null);
  useEffect(() => {
    if (!enabled) {
      setRequests([]);
      return;
    }
    return watchPairingInbox(setRequests, () => notify("暂时无法读取授权申请", "error"));
  }, [enabled]);

  const current = enabled ? requests[0] : undefined;
  const open =
    !!current &&
    (choice?.ticket === current.ticket ? choice.open : !viewing && host === "listening");
  return {
    current,
    open,
    count: requests.length,
    canGrant: host === "listening",
    show: (next: boolean) => current && setChoice({ ticket: current.ticket, open: next }),
    clear: (ticket: number) =>
      setRequests((items) => items.filter((item) => item.ticket !== ticket)),
  };
}

export function PairingInbox({
  current,
  open,
  count,
  canGrant,
  show,
  clear,
}: ReturnType<typeof usePairingInbox>) {
  const [busy, setBusy] = useState(false);
  const inputDisabled = useAetherStore((s) => s.config.disable_os_input);
  const permissions = useMacHostAccess(open && !!current);
  const canControl = canGrant && !inputDisabled && permissions.access?.keyboard !== false;
  if (!current) return null;
  const { ticket, peer } = current;
  async function decide(allow: boolean, viewOnly: boolean) {
    if (busy || (allow && (!canGrant || (!viewOnly && !canControl)))) return;
    setBusy(true);
    try {
      const grant = await invoke<PeerEntry | null>("decide_pairing", { ticket, allow, viewOnly });
      if (grant) useAetherStore.getState().upsertAllowedPeer(grant);
      clear(ticket);
      notify(
        grant
          ? grant.permissions?.input_control
            ? "已授权对方查看本机屏幕并操作键鼠"
            : "已授权对方查看本机屏幕"
          : "已拒绝授权申请",
        "success",
      );
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setBusy(false);
    }
  }
  if (!open)
    return (
      <div data-react-aria-top-layer="" className="fixed top-[48px] right-[16px] z-[9998]">
        <Button size="sm" variant="primary" onPress={() => show(true)}>
          <ShieldCheck size={14} weight="regular" /> 处理授权申请 · {count}
        </Button>
      </div>
    );
  return (
    <AetherModal
      key={ticket}
      open={open}
      onClose={() => show(false)}
      title={
        <>
          <ShieldCheck size={17} weight="regular" className="text-ad-accent" />
          远控授权申请{count > 1 ? ` · ${count} 待处理` : ""}
        </>
      }
      footer={
        <>
          <Button
            size="sm"
            variant="secondary"
            isDisabled={busy}
            onPress={() => void decide(false, true)}
          >
            拒绝
          </Button>
          <div className="flex gap-[8px]">
            <Button
              size="sm"
              variant="secondary"
              isDisabled={busy || !canGrant}
              onPress={() => void decide(true, true)}
            >
              仅查看
            </Button>
            <Button
              size="sm"
              variant="primary"
              isDisabled={busy || !canControl}
              onPress={() => void decide(true, false)}
            >
              允许远控
            </Button>
          </div>
        </>
      }
    >
      <div className="text-ad-fg text-[13px]">请核对申请方的完整设备 ID，陌生设备请拒绝。</div>
      <code className="bg-ad-accent-soft text-ad-fg tabular-telemetry rounded-[8px] p-[12px] text-[13px] break-all select-text">
        {peer}
      </code>
      <div className="text-ad-muted text-[12px]">
        「仅查看」只共享屏幕。「允许远控」还允许操作键鼠。授权持续到你撤销，反向连接需单独申请。
      </div>
      {!canGrant && (
        <p className="text-ad-fg m-0 text-[12px]">本机正在被控，请先结束当前会话再授权。</p>
      )}
      {inputDisabled && (
        <p className="text-ad-fg m-0 text-[12px]">本机已禁用远程键鼠，只能授予查看权限。</p>
      )}
      <MacAccessStatus {...permissions} warningsOnly canRequest={canGrant} />
    </AetherModal>
  );
}

export function PairedDevices() {
  const peers = useAetherStore((s) => s.config.allowed_peers);
  const inputDisabled = useAetherStore((s) => s.config.disable_os_input);
  const [busy, setBusy] = useState(false);
  const [revoke, setRevoke] = useState<string | null>(null);
  if (!isTauriRuntime() || !peers.length) return null;
  async function remove(peer: string) {
    if (busy) return;
    setBusy(true);
    try {
      await invoke("revoke_pairing", { peer });
      useAetherStore.getState().removeAllowedPeer(peer);
      notify("已撤销该设备的授权", "success");
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setRevoke(null);
      setBusy(false);
    }
  }
  return (
    <details className="text-ad-fg border-ad-border rounded-[12px] border px-[14px] py-[10px] text-[12px]">
      <summary className="cursor-pointer">本机被控授权列表 · {peers.length}</summary>
      {peers.map((p) => (
        <div key={p.id} className="mt-[10px] flex flex-wrap items-center gap-[8px]">
          <code className="min-w-[170px] flex-1 break-all">{p.id}</code>
          <span className="text-ad-muted">
            {!inputDisabled && p.permissions?.desktop_view && p.permissions.input_control
              ? "可操作键鼠"
              : p.permissions?.desktop_view
                ? "可查看屏幕"
                : "无屏幕权限"}
          </span>
          {revoke === p.id ? (
            <>
              <Button size="sm" variant="secondary" onPress={() => setRevoke(null)}>
                取消
              </Button>
              <Button
                size="sm"
                variant="danger-soft"
                isDisabled={busy}
                onPress={() => void remove(p.id)}
              >
                确认撤销全部权限
              </Button>
            </>
          ) : (
            <Button size="sm" variant="ghost" isDisabled={busy} onPress={() => setRevoke(p.id)}>
              撤销授权
            </Button>
          )}
        </div>
      ))}
    </details>
  );
}
