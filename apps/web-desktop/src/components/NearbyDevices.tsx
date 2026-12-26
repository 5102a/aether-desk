import { buildPairUri, compactEndpointId } from "@aetherdesk/core";
import { Button, Card } from "@heroui/react";
import { MagnifyingGlass } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import {
  discoverNearby,
  type NearbyDevice,
  nearbySecondsLeft,
  setNearbyVisible,
} from "../bridge/pairing";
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
  const [seconds, setSeconds] = useState(0);
  useEffect(
    () => () => {
      void setNearbyVisible(false).catch(() =>
        notify("无法关闭发现，本次可见期最长 2 分钟", "error"),
      );
    },
    [],
  );
  const showing = seconds > 0;
  useEffect(() => {
    if (!showing) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      const left = await nearbySecondsLeft().catch(() => 0);
      if (!active) return;
      setSeconds(left);
      if (left) timer = setTimeout(refresh, 1000);
      else void setNearbyVisible(false).catch(() => {});
    };
    timer = setTimeout(refresh, 1000);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [showing]);

  async function toggle() {
    setBusy(true);
    try {
      await setNearbyVisible(!showing);
      setSeconds(showing ? 0 : 120);
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="flex items-center justify-between gap-[10px]">
      <p className="text-ad-muted m-0 text-[12px]">
        {showing
          ? "本机可被发现。关闭此窗口即停止展示，收到申请后请核对设备 ID。"
          : "局域网内会公布本机名称、设备 ID 和本地地址。新设备仍需手动授权。"}
      </p>
      <Button size="sm" variant="secondary" isPending={busy} onPress={() => void toggle()}>
        {showing ? `停止发现 · ${seconds}s` : "允许发现 2 分钟"}
      </Button>
    </div>
  );
}
