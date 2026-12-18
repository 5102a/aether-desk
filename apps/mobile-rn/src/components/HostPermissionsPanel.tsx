import { useAetherStore } from "@aetherdesk/core";
import { Button } from "heroui-native";
import { useEffect, useState } from "react";
import { Alert, AppState, Text, View } from "react-native";
import {
  androidHostModule,
  desktopAccess,
  getMobileRuntimeBridge,
  type HostPermissions,
} from "../native/AetherNativeBridge";

export async function toggleMobileHost(next: boolean) {
  const bridge = getMobileRuntimeBridge();
  const { config, setHostStatus } = useAetherStore.getState();
  try {
    if (next) {
      await bridge.saveConfig(config);
      if (config.allowed_peers !== useAetherStore.getState().config.allowed_peers) {
        throw new Error("白名单已更改，请重新开启被控");
      }
    }
    setHostStatus(next ? await bridge.startHost() : await bridge.stopHost());
  } catch (error) {
    Alert.alert(next ? "无法开启被控" : "无法关闭被控", String(error));
  }
}

export function HostPermissionsPanel() {
  const mod = androidHostModule();
  const status = useAetherStore((s) => s.hostStatus);
  const peers = useAetherStore((s) => s.config.allowed_peers);
  const connected =
    status.state === "connected"
      ? peers.filter((p) => p.id.trim().toLowerCase() === status.peer_id.trim().toLowerCase())
      : [];
  const access = connected.length === 1 && connected[0] ? desktopAccess(connected[0]) : "denied";
  const [permissions, setPermissions] = useState<HostPermissions>();
  useEffect(() => {
    if (!mod) return;
    let generation = 0;
    const refresh = async () => {
      const request = ++generation;
      try {
        const value = await mod.getHostPermissions();
        if (request === generation) setPermissions(value);
      } catch {
        if (request === generation) setPermissions(undefined);
      }
    };
    void refresh();
    const subscription = AppState.addEventListener("change", (state) => {
      if (state === "active") void refresh();
    });
    return () => {
      generation++;
      subscription.remove();
    };
  }, [mod, status]);
  if (!mod) return null;
  const openSettings = async () => {
    try {
      if (!(await mod.openHostAccessibilitySettings()))
        throw new Error("请在系统设置中打开无障碍服务");
    } catch (error) {
      Alert.alert("无法打开无障碍设置", String(error));
    }
  };
  return (
    <View className="gap-[8px] p-[14px]">
      <Text className="text-ad-fg text-[13px] font-medium">
        {permissions
          ? `屏幕共享${permissions.projectionActive ? "中" : "未开启"} · 无障碍${permissions.accessibilityActive ? "已开启" : "未开启"}`
          : "无法确认系统授权状态"}
      </Text>
      {status.state === "connected" ? (
        <Text className="text-ad-fg text-[13px] font-medium">
          {access === "view" ||
          (access === "control" && permissions && !permissions.accessibilityActive)
            ? "当前设备仅可观看"
            : access === "control" && permissions
              ? "当前设备已获控制权限"
              : "无法确认当前设备权限"}
        </Text>
      ) : null}
      <Text className="text-ad-muted text-[11.5px]">
        开启被控时请在系统弹窗确认共享屏幕。仅共享时对方只能观看。允许远端操作需在系统无障碍设置中手动开启
        AetherDesk，关闭该服务可撤销控制权限。
      </Text>
      <Button variant="secondary" onPress={openSettings} className="h-[48px] rounded-[11px]">
        <Button.Label>打开无障碍设置</Button.Label>
      </Button>
    </View>
  );
}
