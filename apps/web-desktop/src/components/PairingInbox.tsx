import type { PeerEntry } from "@aetherdesk/contracts";
import { useAetherStore } from "@aetherdesk/core";
import { Button, Card } from "@heroui/react";
import { ShieldCheck } from "@phosphor-icons/react";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { isTauriRuntime } from "../bridge/desktop-bridge";
import { notify } from "./Notifications";

type Request = { ticket: number; peer: string };

export function PairingInbox({ requestsOnly = false }: { requestsOnly?: boolean }) {
  const listening = useAetherStore(
    (s) => s.hostStatus.state === "listening" || s.hostStatus.state === "connected",
  );
  const peers = useAetherStore((s) => s.config.allowed_peers);
  const [requests, setRequests] = useState<Request[]>([]);
  const [busy, setBusy] = useState(false);
  const [revoke, setRevoke] = useState<string | null>(null);
  const native = isTauriRuntime();
  useEffect(() => {
    if (!native || busy || !listening) {
      if (!listening) setRequests([]);
      return;
    }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    let failed = false;
    async function poll() {
      try {
        const list = await invoke<Request[]>("pairing_requests");
        if (!stopped)
          setRequests((old) =>
            old.length === list.length &&
            old.every((r, i) => r.ticket === list[i]?.ticket && r.peer === list[i]?.peer)
              ? old
              : list,
          );
        failed = false;
      } catch {
        if (!stopped) {
          setRequests([]);
          if (!failed) notify("暂时无法读取授权申请", "error");
          failed = true;
        }
      }
      if (!stopped) timer = setTimeout(poll, 2000);
    }
    void poll();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [native, busy, listening]);
  if (!native) return null;
  async function decide(ticket: number, allow: boolean, viewOnly = false) {
    if (busy) return;
    setBusy(true);
    try {
      const grant = await invoke<PeerEntry | null>("decide_pairing", { ticket, allow, viewOnly });
      if (grant) useAetherStore.getState().upsertAllowedPeer(grant);
      notify(
        grant ? (viewOnly ? "已允许查看屏幕" : "已允许查看屏幕与操作键鼠") : "已拒绝授权申请",
        "success",
      );
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setRequests((items) => items.filter((item) => item.ticket !== ticket));
      setBusy(false);
    }
  }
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
    <>
      {requests.map(({ ticket, peer }) => (
        <Card key={ticket} className="border-ad-accent/40 gap-[8px] rounded-[14px] border p-[16px]">
          <div className="text-ad-fg flex items-center gap-[6px] text-[14px] font-semibold">
            <ShieldCheck size={18} weight="regular" className="text-ad-accent" />
            远控授权申请
          </div>
          <div className="text-ad-muted text-[12px]">
            请核对申请方的完整设备 ID。「允许远控」会开放屏幕和键鼠，授权持续到你撤销。
          </div>
          <code className="bg-ad-accent-soft text-ad-fg rounded-[8px] p-[9px] text-[12px] break-all">
            {peer}
          </code>
          <Card.Footer className="flex-wrap justify-end gap-[8px]">
            <Button
              size="sm"
              variant="secondary"
              isDisabled={busy}
              onPress={() => void decide(ticket, false)}
            >
              拒绝
            </Button>
            <Button
              size="sm"
              variant="secondary"
              isDisabled={busy}
              onPress={() => void decide(ticket, true, true)}
            >
              仅查看
            </Button>
            <Button
              size="sm"
              variant="primary"
              isDisabled={busy}
              onPress={() => void decide(ticket, true)}
            >
              允许远控
            </Button>
          </Card.Footer>
        </Card>
      ))}
      {!requestsOnly && peers.length > 0 ? (
        <details className="text-ad-fg border-ad-border rounded-[12px] border px-[14px] py-[10px] text-[12px]">
          <summary className="cursor-pointer">本机被控授权列表 · {peers.length}</summary>
          {peers.map((p) => (
            <div key={p.id} className="mt-[10px] flex flex-wrap items-center gap-[8px]">
              <code className="min-w-[170px] flex-1 break-all">{p.id}</code>
              <span className="text-ad-muted">
                {p.permissions?.input_control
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
      ) : null}
    </>
  );
}
