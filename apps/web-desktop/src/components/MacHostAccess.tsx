import { Button } from "@heroui/react";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { windowChrome } from "../bridge/window-chrome";
import { notify } from "./Notifications";

export type MacAccess = { screen: boolean; keyboard: boolean };

// A negative capture preflight can be stale. Leave real capture available,
// and never trigger a system prompt just by rendering the desktop or inbox.
export function useMacHostAccess(enabled = true) {
  const { mac } = windowChrome();
  const [access, setAccess] = useState<MacAccess | null>(null);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    if (!mac || !enabled) {
      setAccess(null);
      return;
    }
    let stopped = false;
    const refresh = async () => {
      const current = await invoke<MacAccess | null>("mac_host_access").catch(() => null);
      if (!stopped) setAccess(current);
    };
    void refresh();
    window.addEventListener("focus", refresh);
    return () => {
      stopped = true;
      window.removeEventListener("focus", refresh);
    };
  }, [mac, enabled, revision]);

  async function request(kind: keyof MacAccess) {
    try {
      await invoke("request_mac_access", { kind });
      setRevision((value) => value + 1);
    } catch (err) {
      notify(String(err), "error");
    }
  }
  return { access, request };
}

export function MacAccessStatus({
  access,
  request,
  warningsOnly = false,
  canRequest = true,
}: ReturnType<typeof useMacHostAccess> & { warningsOnly?: boolean; canRequest?: boolean }) {
  if (!access) return null;
  const ready = access.screen && access.keyboard;
  if (warningsOnly && ready) return null;
  return (
    <div className="text-ad-fg-2 flex flex-col gap-[4px] text-[12px]">
      <span>
        macOS · 屏幕录制{access.screen ? "已允许" : "待确认"} · 辅助功能
        {access.keyboard ? "已允许" : "待确认"}
      </span>
      {!ready && (
        <>
          <span className="text-ad-muted">
            请在「系统设置 → 隐私与安全性」中检查 AetherDesk 的权限。
            {!access.screen && "共享画面需要屏幕录制。"}
            {!access.keyboard && "远程键鼠需要辅助功能，设备授权不会自动开启它。"}
          </span>
          {canRequest && (
            <div className="flex flex-wrap gap-[8px]">
              {!access.screen && (
                <Button size="sm" variant="secondary" onPress={() => void request("screen")}>
                  申请屏幕录制
                </Button>
              )}
              {!access.keyboard && (
                <Button size="sm" variant="secondary" onPress={() => void request("keyboard")}>
                  申请辅助功能
                </Button>
              )}
            </div>
          )}
        </>
      )}
    </div>
  );
}

export function MacHostAccess(props: { warningsOnly?: boolean; canRequest?: boolean }) {
  const permissions = useMacHostAccess();
  return <MacAccessStatus {...permissions} {...props} />;
}
