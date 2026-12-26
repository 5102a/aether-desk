import { buildPairUri, compactEndpointId } from "@aetherdesk/core";
import { Button, Card } from "@heroui/react";
import { MagnifyingGlass } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { discoverNearby, type NearbyDevice, setNearbyVisible } from "../bridge/pairing";
import { notify } from "./Notifications";

export function NearbyDevices({ onAdd }: { onAdd: (uri: string) => void }) {
  const [devices, setDevices] = useState<NearbyDevice[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function search() {
    setBusy(true);
    setDevices(null);
    setError("");
    try {
      setDevices(await discoverNearby());
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="flex flex-col gap-[8px]">
      <div className="flex items-center justify-between gap-[10px]">
        <div>
          <div className="text-ad-fg text-[13.5px] font-semibold">连接另一台电脑</div>
          <p className="text-ad-muted m-0 mt-[3px] text-[12px]">
            请在对方的「添加设备」里点「允许发现 2 分钟」。
          </p>
        </div>
        <Button size="sm" variant="primary" isPending={busy} onPress={() => void search()}>
          <MagnifyingGlass size={15} weight="regular" />
          {busy ? "查找中…" : devices ? "重新查找" : "查找附近设备"}
        </Button>
      </div>
      <div aria-live="polite" className="text-ad-muted flex flex-col gap-[6px] text-[12px]">
        {error ||
          (devices?.length === 0 ? "未找到设备。请确认双方在同一局域网，或粘贴配对链接。" : null)}
        {devices?.map((device) => (
          <Card
            key={device.id}
            variant="secondary"
            className="flex flex-row items-center gap-[8px] rounded-[12px] p-[10px]"
          >
            <div className="min-w-0 flex-1">
              <div className="text-ad-fg truncate text-[13px] font-medium">
                <bdi>{device.label || "附近的电脑"}</bdi>
              </div>
              <code title={device.id}>{compactEndpointId(device.id)}</code>
            </div>
            <Button
              variant="secondary"
              size="sm"
              onPress={() =>
                onAdd(
                  buildPairUri({
                    endpoint_id: device.id,
                    label: device.label,
                    direct_addr: device.direct_addr,
                    relay_url: "",
                    mac_address: "",
                  }),
                )
              }
            >
              添加并申请
            </Button>
          </Card>
        ))}
      </div>
    </div>
  );
}

export function NearbyVisibility() {
  const [busy, setBusy] = useState(false);
  const [expires, setExpires] = useState(0);
  const [seconds, setSeconds] = useState(0);
  useEffect(
    () => () => {
      void setNearbyVisible(false).catch(() =>
        notify("无法关闭发现，本次可见期最长 2 分钟", "error"),
      );
    },
    [],
  );
  useEffect(() => {
    if (!expires) return;
    const timer = setInterval(() => {
      const left = Math.max(0, Math.ceil((expires - Date.now()) / 1000));
      setSeconds(left);
      if (!left) setExpires(0);
    }, 1000);
    return () => clearInterval(timer);
  }, [expires]);

  async function toggle() {
    setBusy(true);
    try {
      await setNearbyVisible(!expires);
      setExpires(expires ? 0 : Date.now() + 120000);
      setSeconds(expires ? 0 : 120);
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="flex items-center justify-between gap-[10px]">
      <p className="text-ad-muted m-0 text-[12px]">
        {expires
          ? "本机可被发现。关闭此窗口即停止展示，收到申请后请核对设备 ID。"
          : "同一局域网可看到本机名称和设备 ID。新设备需要你手动授权。"}
      </p>
      <Button size="sm" variant="secondary" isPending={busy} onPress={() => void toggle()}>
        {expires ? `停止发现 · ${seconds}s` : "允许发现 2 分钟"}
      </Button>
    </div>
  );
}
