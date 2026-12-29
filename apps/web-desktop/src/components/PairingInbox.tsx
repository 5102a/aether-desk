import { type PeerEntry, pairingState } from "@aetherdesk/contracts";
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
    return watchPairingInbox(setRequests, () => notify("暂时无法读取配对申请", "error"));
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
  if (!current) return null;
  const { ticket, peer } = current;
  async function decide(allow: boolean) {
    if (busy || (allow && !canGrant)) return;
    setBusy(true);
    try {
      const grant = await invoke<PeerEntry | null>("decide_pairing", { ticket, peer, allow });
      if (grant) useAetherStore.getState().upsertAllowedPeer(grant);
      clear(ticket);
      notify(grant ? "已配对，对方可以连接本机" : "已拒绝配对", "success");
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
          <ShieldCheck size={14} weight="regular" /> 处理配对申请 · {count}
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
          配对申请{count > 1 ? ` · ${count} 待处理` : ""}
        </>
      }
      footer={
        <>
          <Button
            size="sm"
            variant="secondary"
            isDisabled={busy}
            onPress={() => void decide(false)}
          >
            拒绝
          </Button>
          <Button
            size="sm"
            variant="primary"
            isDisabled={busy || !canGrant}
            onPress={() => void decide(true)}
          >
            确认配对
          </Button>
        </>
      }
    >
      <PairingScope peer={peer} />
      {!canGrant && (
        <p className="text-ad-fg m-0 text-[12px]">本机正在被控，请先结束当前会话再配对。</p>
      )}
      {inputDisabled && (
        <p className="text-ad-fg m-0 text-[12px]">本机已禁用远程键鼠，配对不会开启它。</p>
      )}
      <MacAccessStatus {...permissions} warningsOnly canRequest={canGrant} />
    </AetherModal>
  );
}

function PairingScope({ peer }: { peer: string }) {
  return (
    <>
      <div className="text-ad-fg text-[13px]">请与对方核对完整设备 ID，只配对你信任的设备。</div>
      <code className="bg-ad-accent-soft text-ad-fg tabular-telemetry rounded-[8px] p-[12px] text-[13px] break-all select-text">
        {peer}
      </code>
      <div className="text-ad-fg text-[13px]">
        配对默认仅授予观看本机屏幕，其他能力（操作键鼠、同步剪贴板和音频、读写文件、终端执行命令、转发端口、防窥和
        Agent 服务）需在本机显式开启。
      </div>
      <div className="text-ad-muted text-[12px]">
        配对长期有效，重连无需再确认。可在本机设置中解除，反向连接需对方单独同意。仍受服务开关和系统权限限制，不会自动开放端口或新增电源与审计权限。
      </div>
    </>
  );
}

export function PairedDevices() {
  const peers = useAetherStore((s) => s.config.allowed_peers);
  const host = useAetherStore((s) => s.hostStatus.state);
  const canGrant = host === "listening" || host === "stopped";
  const [busy, setBusy] = useState(false);
  const [action, setAction] = useState<{ peer: string; upgrade: boolean } | null>(null);
  if (!isTauriRuntime() || !peers.length) return null;
  async function apply(peer: string, upgrade: boolean) {
    if (busy || (upgrade && !canGrant)) return;
    setBusy(true);
    try {
      if (upgrade) {
        const entry = await invoke<PeerEntry>("upgrade_pairing", { peer });
        useAetherStore.getState().upsertAllowedPeer(entry);
        notify("已更新配对，对方默认仅可查看屏幕，其他能力需显式开启", "success");
      } else {
        await invoke("revoke_pairing", { peer });
        useAetherStore.getState().removeAllowedPeer(peer);
        notify("已解除对方连接本机的权限", "success");
      }
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setAction(null);
      setBusy(false);
    }
  }
  return (
    <details className="text-ad-fg border-ad-border rounded-[12px] border px-[14px] py-[10px] text-[12px]">
      <summary className="cursor-pointer">可连接本机的设备与旧记录 · {peers.length}</summary>
      {peers.map((p) => {
        const status = pairingState(p);
        return (
          <div key={p.id} className="mt-[10px] flex flex-wrap items-center gap-[8px]">
            <code className="tabular-telemetry min-w-[170px] flex-1 break-all select-text">
              {p.id}
            </code>
            <span className="text-ad-muted">
              {status === "paired"
                ? "已配对"
                : status === "expired"
                  ? "已过期，请对方重新申请"
                  : "旧授权受限"}
            </span>
            {status === "restricted" && (
              <Button
                size="sm"
                variant="secondary"
                isDisabled={busy}
                onPress={() => setAction({ peer: p.id, upgrade: true })}
              >
                更新配对
              </Button>
            )}
            <Button
              size="sm"
              variant="ghost"
              isDisabled={busy}
              onPress={() => setAction({ peer: p.id, upgrade: false })}
            >
              {status === "expired" ? "删除记录" : "解除配对"}
            </Button>
          </div>
        );
      })}
      {action && (
        <AetherModal
          open
          onClose={() => setAction(null)}
          title={action.upgrade ? "更新为长期配对" : "解除本机配对"}
          footer={
            <>
              <Button
                size="sm"
                variant="secondary"
                isDisabled={busy}
                onPress={() => setAction(null)}
              >
                取消
              </Button>
              <Button
                size="sm"
                variant={action.upgrade ? "primary" : "danger-soft"}
                isDisabled={busy || (action.upgrade && !canGrant)}
                onPress={() => void apply(action.peer, action.upgrade)}
              >
                {action.upgrade ? "确认配对" : "确认解除"}
              </Button>
            </>
          }
        >
          {action.upgrade ? (
            <>
              <PairingScope peer={action.peer} />
              {!canGrant && <p>请结束远控并等待服务就绪，再在本机确认。</p>}
            </>
          ) : (
            <>
              <code className="tabular-telemetry break-all">{action.peer}</code>
              <p>移除此设备的本机授权记录，断开它与本机的连接。对方授予本机的权限不受影响。</p>
            </>
          )}
        </AetherModal>
      )}
    </details>
  );
}
