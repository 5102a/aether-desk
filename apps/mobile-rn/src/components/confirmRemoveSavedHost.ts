import type { SavedHost } from "@aetherdesk/contracts";
import { type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { Alert } from "react-native";

export function confirmRemoveSavedHost(host: SavedHost, bridge: RuntimeBridge) {
  if (
    useAetherStore
      .getState()
      .suspendedSessions.some((pod) => pod.kind === "remote" && pod.hostId === host.id)
  ) {
    Alert.alert("请先结束此设备的远控会话");
    return;
  }
  Alert.alert(
    "删除已添加设备？",
    `${host.label}\n设备 ID：${host.id}\n\n仅移除本机记录和设置，保留被控授权。`,
    [
      { text: "取消", style: "cancel" },
      {
        text: "删除",
        style: "destructive",
        onPress: async () => {
          const { config, selectedHostId, removeSavedHost, hostProbes } = useAetherStore.getState();
          const index = config.saved_hosts.findIndex((h) => h.id === host.id);
          if (index < 0) return;
          removeSavedHost(host.id);
          const next = useAetherStore.getState();
          try {
            await bridge.saveConfig(next.config);
          } catch {
            // Restore only this row, preserving any concurrent changes and re-pairing.
            useAetherStore.setState((current) => {
              if (current.config.saved_hosts.some((h) => h.id === host.id)) return current;
              const probe = hostProbes[host.id];
              const saved_hosts = [...current.config.saved_hosts];
              saved_hosts.splice(index, 0, config.saved_hosts[index] ?? host);
              return {
                config: { ...current.config, saved_hosts },
                hostProbes: probe
                  ? { ...current.hostProbes, [host.id]: probe }
                  : current.hostProbes,
                selectedHostId:
                  current.selectedHostId === next.selectedHostId
                    ? selectedHostId
                    : current.selectedHostId,
              };
            });
            Alert.alert("删除失败", "设备仍在列表中，请重试。");
          }
        },
      },
    ],
  );
}
