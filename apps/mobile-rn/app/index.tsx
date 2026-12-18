import {
  compactEndpointId,
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import type { MobilePrimaryRole } from "@aetherdesk/ui-shared";
import { Alert, Button, Card, Chip, ListGroup, Separator, Switch, Tabs } from "heroui-native";
import {
  ArrowsClockwiseIcon,
  BroadcastIcon,
  MonitorIcon,
  PlugChargingIcon,
  QrCodeIcon,
  ScanIcon,
  ShieldCheckIcon,
  SlidersHorizontalIcon,
  TerminalWindowIcon,
  TrashIcon,
} from "phosphor-react-native";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { Alert as NativeAlert, Platform, ScrollView, Text, View } from "react-native";
import { SafeAreaView } from "react-native-safe-area-context";
import { BrandLogo } from "../src/components/BrandLogo";
import { confirmRemoveSavedHost } from "../src/components/confirmRemoveSavedHost";
import { HostPermissionsPanel, toggleMobileHost } from "../src/components/HostPermissionsPanel";
import { MobileImmersiveRemote } from "../src/components/MobileImmersiveRemote";
import { type MobileSheetKind, MobileSheetsHost } from "../src/components/MobileSheets";
import {
  createDemoMobileSavedHosts,
  createInitialMobileApprovals,
  getMobileHostMeta,
  getMobileRuntimeBridge,
  isNativeMobileRuntime,
} from "../src/native/AetherNativeBridge";
import { MONO_TEXT_STYLE, useMobileTheme } from "../src/theme/useMobileTheme";

/**
 * Mobile Final Edition Connect Screen (Refined F1):
 * - 100% HeroUI Native interactive & surface primitives (Button, Tabs, Card, Chip, ListGroup, Alert, Separator, Switch).
 * - Explicit top actions: "工具" (converged low-freq tools) & "扫码".
 * - Symmetric "连接远端" <-> "本机被控" primary switch via HeroUI Native Tabs.
 * - Live background remote session resume strip ("后台保持 · 继续").
 * - Large live preview Hero card + 48dp CTA + "预览中" highlighted node list.
 */
export default function MobileConnectScreen() {
  const { isDark, palette } = useMobileTheme();
  const bridge = useMemo(() => getMobileRuntimeBridge(), []);
  const nativeRuntime = isNativeMobileRuntime();
  const config = useAetherStore((s) => s.config);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const setSelectedHostId = useAetherStore((s) => s.setSelectedHostId);
  const activeViewer = useAetherStore((s) => s.activeViewer);
  const setActiveViewer = useAetherStore((s) => s.setActiveViewer);
  const disconnectViewerSession = useAetherStore((s) => s.disconnectViewerSession);
  const suspendedSessions = useAetherStore((s) => s.suspendedSessions);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  const setHostStatus = useAetherStore((s) => s.setHostStatus);
  const hostProbes = useAetherStore((s) => s.hostProbes);
  const upsertHostProbe = useAetherStore((s) => s.upsertHostProbe);
  const viewerError = useAetherStore((s) => s.viewerError);
  const setViewerError = useAetherStore((s) => s.setViewerError);
  const setLiveTelemetry = useAetherStore((s) => s.setLiveTelemetry);
  const agentHub = useAetherStore((s) => s.agentHub);
  const hydrateConfig = useAetherStore((s) => s.hydrateConfig);
  const upsertSavedHost = useAetherStore((s) => s.upsertSavedHost);
  const setAgentHubSnapshot = useAetherStore((s) => s.setAgentHubSnapshot);
  const enqueueToolApproval = useAetherStore((s) => s.enqueueToolApproval);
  const updateInfo = useAetherStore((s) => s.updateInfo);
  const updateProgress = useAetherStore((s) => s.updateProgress);
  const updateBusy = useAetherStore((s) => s.updateBusy);
  const updateDismissedTag = useAetherStore((s) => s.updateDismissedTag);
  const setUpdateInfo = useAetherStore((s) => s.setUpdateInfo);
  const setUpdateProgress = useAetherStore((s) => s.setUpdateProgress);
  const setUpdateBusy = useAetherStore((s) => s.setUpdateBusy);
  const dismissUpdateTag = useAetherStore((s) => s.dismissUpdateTag);

  const [roleMode, setRoleMode] = useState<MobilePrimaryRole>("connect");
  const [activeSheet, setActiveSheet] = useState<MobileSheetKind>(null);
  const [pairNotice, setPairNotice] = useState<string | null>(null);
  const [connectingHostId, setConnectingHostId] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);
  const hydratedRef = useRef(false);
  const previousHostCount = useRef(config.saved_hosts.length);

  useEffect(() => {
    const unsub = bridge.subscribeEvents?.({
      onHostStatus: (status) => setHostStatus(status),
      onHostProbe: (probe) => upsertHostProbe(probe),
      onViewerConnected: (session) => {
        setViewerError(null);
        setPairNotice(null);
        setActiveViewer(session);
      },
      onViewerTelemetry: (telemetry) => setLiveTelemetry(telemetry),
      onViewerDisconnected: (reason) => {
        disconnectViewerSession();
        if (reason) setViewerError(reason);
      },
      onUpdateProgress: (progress) => setUpdateProgress(progress),
    });

    void (async () => {
      try {
        const cfg = await bridge.loadConfig();
        hydrateConfig(cfg);
        hydratedRef.current = true;
        const localId = await bridge.getLocalIdentity?.();
        if (localId?.endpoint_id) {
          setAgentHubSnapshot({
            ...useAetherStore.getState().agentHub,
            local_endpoint_id: localId.endpoint_id,
            local_device_name: cfg.device_name || localId.device_name,
          });
        }
        if (Platform.OS !== "android" && (cfg.auto_start_host || !nativeRuntime)) {
          void bridge
            .startHost()
            .then((status) => setHostStatus(status))
            .catch((err) => setViewerError(err instanceof Error ? err.message : String(err)));
        }
        if (!nativeRuntime) {
          for (const req of createInitialMobileApprovals()) {
            enqueueToolApproval(req);
          }
        }
        void bridge
          .discoverAgents()
          .then((hub) => setAgentHubSnapshot(hub))
          .catch(() => undefined);
        void bridge.probeHosts?.().catch(() => undefined);
        void bridge
          .checkForUpdate?.()
          .then((res) => setUpdateInfo(res))
          .catch(() => undefined);
      } catch (err) {
        setViewerError(err instanceof Error ? err.message : String(err));
      }
    })();

    return () => {
      unsub?.();
    };
  }, [
    bridge,
    nativeRuntime,
    hydrateConfig,
    setAgentHubSnapshot,
    setHostStatus,
    upsertHostProbe,
    setActiveViewer,
    setLiveTelemetry,
    disconnectViewerSession,
    setViewerError,
    enqueueToolApproval,
    setUpdateInfo,
    setUpdateProgress,
  ]);

  const handleQuickInstallUpdate = async () => {
    if (!updateInfo?.update_available || !bridge.installUpdate || updateBusy) return;
    setUpdateBusy(true);
    setUpdateProgress(null);
    try {
      const outcome = await bridge.installUpdate(updateInfo, (p) => setUpdateProgress(p));
      setUpdateProgress({
        stage:
          outcome.status === "permission_required"
            ? "permission_required"
            : outcome.status === "installer_launched"
              ? "installing"
              : "up_to_date",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: outcome.status === "installer_launched" ? 100 : null,
        message: outcome.message,
      });
    } catch (err) {
      setUpdateProgress({
        stage: "error",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: null,
        message: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setUpdateBusy(false);
    }
  };

  useEffect(() => {
    const removed = config.saved_hosts.length < previousHostCount.current;
    previousHostCount.current = config.saved_hosts.length;
    // confirmRemoveSavedHost already saves this snapshot and can roll it back on failure.
    if (!hydratedRef.current || removed) return;
    const timer = setTimeout(() => {
      if (config !== useAetherStore.getState().config) return;
      void bridge.saveConfig(config).catch(() => undefined);
    }, 350);
    return () => clearTimeout(timer);
  }, [bridge, config]);

  const savedHosts = config.saved_hosts;
  const previewHost = savedHosts.find((h) => h.id === selectedHostId) ?? savedHosts[0] ?? null;
  const previewMeta = previewHost ? getMobileHostMeta(previewHost, agentHub, hostProbes) : null;
  const previewEff = previewHost
    ? resolveEffectiveViewerSettings(
        extractDefaultViewerSettings(config),
        previewHost.viewer_overrides,
      )
    : null;
  const previewHasOv = hasAnyHostOverride(previewHost?.viewer_overrides);
  const hostOnline = hostStatus.state === "listening" || hostStatus.state === "connected";
  const remotePod = suspendedSessions.find((s) => s.kind === "remote");

  const connectedId = remotePod?.sessionInfo?.host_id;
  const previewConnected = !!connectedId && previewHost?.id === connectedId;

  const handleProbeAll = async () => {
    setProbing(true);
    try {
      await bridge.saveConfig(config);
      setViewerError(null);
      await bridge.probeHosts?.(true);
    } catch (error) {
      setViewerError(error instanceof Error ? error.message : String(error));
    } finally {
      setProbing(false);
    }
  };

  useEffect(() => {
    if (Platform.OS !== "android" || !nativeRuntime) return;
    return useAetherStore.subscribe((next, prev) => {
      if (!hydratedRef.current || next.config.allowed_peers === prev.config.allowed_peers) return;
      if (prev.hostStatus.state !== "listening" && prev.hostStatus.state !== "connected") return;
      const grants = (peers: typeof config.allowed_peers) =>
        peers
          .map((p) =>
            JSON.stringify([
              p.id,
              p.permissions.desktop_view,
              p.permissions.input_control,
              p.expires_at_unix,
              p.bound_nic_mac,
            ]),
          )
          .sort()
          .join(",");
      if (grants(next.config.allowed_peers) === grants(prev.config.allowed_peers)) return;
      void bridge
        .stopHost()
        .then((status) => {
          setHostStatus(status);
          NativeAlert.alert("白名单已更改", "已停止被控，请重新开启并确认屏幕共享。");
        })
        .catch((error) => NativeAlert.alert("停止被控失败，请手动关闭屏幕共享", String(error)));
    });
  }, [bridge, nativeRuntime, setHostStatus]);

  const handleConnectHost = async (hostId: string) => {
    const target = savedHosts.find((h) => h.id === hostId);
    if (!target || connectingHostId) return;
    setPairNotice(null);
    if (remotePod?.hostId === hostId && remotePod.sessionInfo) {
      useAetherStore.getState().resumeViewerSession(remotePod.hostId);
      return;
    }
    const meta = getMobileHostMeta(target, agentHub, hostProbes);
    if (!meta.online && !nativeRuntime) return;
    setSelectedHostId(target.id);
    setViewerError(null);
    setConnectingHostId(target.id);
    try {
      await bridge.saveConfig(config);
      if (remotePod) {
        await bridge.disconnectViewer();
        disconnectViewerSession();
      }
      const session = await bridge.connectViewer(
        target.id,
        target.direct_addr,
        target.viewer_overrides,
      );
      setActiveViewer(session);
    } catch (err) {
      setViewerError(err instanceof Error ? err.message : String(err));
    } finally {
      setConnectingHostId(null);
    }
  };

  const handleDisconnect = async () => {
    try {
      await bridge.disconnectViewer();
      disconnectViewerSession();
    } catch (error) {
      NativeAlert.alert("断开失败", String(error));
    }
  };

  const handleLoadDemoHosts = () => {
    for (const demo of createDemoMobileSavedHosts()) {
      upsertSavedHost(demo);
    }
  };

  return (
    <SafeAreaView edges={["top", "left", "right"]} style={{ flex: 1 }} className="bg-ad-bg">
      {activeViewer ? (
        <View className="flex-1 p-[12px]">
          <MobileImmersiveRemote
            bridge={bridge}
            onOpenControlCenter={() => setActiveSheet("control-center")}
            onDisconnect={() => void handleDisconnect()}
          />
        </View>
      ) : (
        <ScrollView contentContainerClassName="gap-[12px] px-[14px] pt-[12px] pb-[20px]">
          {/* Explicit Top Bar: Brand + Clear HeroUI Native "工具" & "扫码" buttons */}
          <View className="flex-row items-center justify-between">
            <View className="flex-row items-center gap-[8px]">
              <BrandLogo size={24} />
              <Text className="text-ad-fg text-[17px] font-semibold">AetherDesk</Text>
            </View>
            <View className="flex-row items-center gap-[6px]">
              <Button
                size="sm"
                variant="secondary"
                onPress={() => setActiveSheet("tools")}
                className="h-[32px] flex-row items-center gap-[5px] rounded-[8px] px-[10px]"
              >
                <TerminalWindowIcon
                  size={14}
                  weight="regular"
                  color={isDark ? palette.accentCyan : palette.accent}
                />
                <Button.Label className="text-[12px] font-medium">工具</Button.Label>
              </Button>
              <Button
                size="sm"
                variant="secondary"
                onPress={() => setActiveSheet("pair")}
                className="h-[32px] flex-row items-center gap-[5px] rounded-[8px] px-[10px]"
              >
                <ScanIcon
                  size={14}
                  weight="regular"
                  color={isDark ? palette.accentCyan : palette.accent}
                />
                <Button.Label className="text-[12px] font-medium">扫码</Button.Label>
              </Button>
            </View>
          </View>

          {/* Symmetric Primary Switch: 连接远端 <-> 本机被控 */}
          <Tabs
            value={roleMode}
            onValueChange={(value) => setRoleMode(value as MobilePrimaryRole)}
            variant="primary"
          >
            <Tabs.List className="border-ad-border-soft bg-ad-surface-warm w-full rounded-[11px] border p-[3px]">
              <Tabs.Indicator className="rounded-[8px]" />
              <Tabs.Trigger
                value="connect"
                className="h-[34px] flex-1 flex-row items-center justify-center gap-[6px] rounded-[8px]"
              >
                <MonitorIcon
                  size={14}
                  weight="regular"
                  color={
                    roleMode === "connect"
                      ? isDark
                        ? palette.accentCyan
                        : palette.accent
                      : palette.muted
                  }
                />
                <Tabs.Label className="text-[12.5px] font-medium">连接远端</Tabs.Label>
              </Tabs.Trigger>
              <Tabs.Trigger
                value="host"
                className="h-[34px] flex-1 flex-row items-center justify-center gap-[6px] rounded-[8px]"
              >
                <BroadcastIcon
                  size={14}
                  weight="regular"
                  color={roleMode === "host" ? palette.success : palette.muted}
                />
                <Tabs.Label className="text-[12.5px] font-medium">本机被控</Tabs.Label>
              </Tabs.Trigger>
            </Tabs.List>
          </Tabs>

          {/* Auto-detected New Version In-App Upgrade Banner */}
          {updateInfo?.update_available && updateDismissedTag !== updateInfo.latest_tag ? (
            <Alert
              status={updateProgress?.stage === "error" ? "danger" : "accent"}
              className="rounded-[12px] px-[12px] py-[10px]"
            >
              <Alert.Content className="gap-[8px]">
                <View className="flex-row items-center justify-between gap-[8px]">
                  <View className="min-w-0 flex-1">
                    <Alert.Title className="text-[12.5px] font-semibold">
                      发现新版本 {updateInfo.latest_tag}
                    </Alert.Title>
                    <Alert.Description className="text-[11px]">
                      {updateProgress?.stage === "error" ||
                      updateProgress?.stage === "downloading" ||
                      updateProgress?.stage === "verifying" ||
                      updateProgress?.stage === "permission_required"
                        ? updateProgress.message
                        : `当前 v${updateInfo.current_version}，支持 SHA-256 校验后应用内直接升级`}
                    </Alert.Description>
                  </View>
                  <Button
                    size="sm"
                    variant="ghost"
                    onPress={() => dismissUpdateTag(updateInfo.latest_tag)}
                    className="h-[26px] shrink-0 rounded-[6px] px-[8px]"
                  >
                    <Button.Label className="text-[11px]">稍后</Button.Label>
                  </Button>
                </View>
                <Button
                  size="sm"
                  variant="primary"
                  isDisabled={updateBusy}
                  onPress={() => void handleQuickInstallUpdate()}
                  className="h-[34px] w-full rounded-[8px]"
                >
                  <Button.Label className="text-[12px]">
                    {updateBusy
                      ? updateProgress?.percent != null
                        ? `正在下载 ${updateProgress.percent}%…`
                        : "正在准备更新…"
                      : updateProgress?.stage === "permission_required"
                        ? "继续安装（已校验缓存）"
                        : "立即应用内升级"}
                  </Button.Label>
                </Button>
              </Alert.Content>
            </Alert>
          ) : null}

          {/* Pair Success Banner */}
          {pairNotice ? (
            <Alert status="success" className="rounded-[12px] px-[12px] py-[10px]">
              <Alert.Content className="flex-row items-center justify-between gap-[8px]">
                <Alert.Description className="flex-1 text-[11.5px]">{pairNotice}</Alert.Description>
                <Button
                  size="sm"
                  variant="ghost"
                  onPress={() => setPairNotice(null)}
                  className="h-[26px] rounded-[6px] px-[8px]"
                >
                  <Button.Label className="text-[11px]">知道了</Button.Label>
                </Button>
              </Alert.Content>
            </Alert>
          ) : null}

          {/* Live Runtime Error Banner */}
          {viewerError ? (
            <Alert status="danger" className="rounded-[12px] px-[12px] py-[10px]">
              <Alert.Content className="flex-row items-center justify-between gap-[8px]">
                <Alert.Description className="flex-1 text-[11.5px]">
                  {viewerError}
                </Alert.Description>
                <Button
                  size="sm"
                  variant="ghost"
                  onPress={() => setViewerError(null)}
                  className="h-[26px] rounded-[6px] px-[8px]"
                >
                  <Button.Label className="text-[11px]">关闭</Button.Label>
                </Button>
              </Alert.Content>
            </Alert>
          ) : null}

          {/* Live Background Remote Session Resume Strip */}
          {remotePod ? (
            <Card className="border-ad-success/35 bg-ad-success-soft flex-row items-center justify-between gap-[8px] rounded-[12px] border px-[11px] py-[8px]">
              <View className="flex-1 gap-[2px]">
                <View className="flex-row items-center gap-[6px]">
                  <Chip size="sm" variant="soft" color="success">
                    <Chip.Label className="text-[10px]">后台保持</Chip.Label>
                  </Chip>
                  <Text className="text-ad-fg flex-1 text-[12px] font-semibold" numberOfLines={1}>
                    {remotePod.title}
                  </Text>
                </View>
                <Text className="text-ad-muted text-[10.5px]" numberOfLines={1}>
                  {remotePod.meta}
                </Text>
              </View>
              <Button
                size="sm"
                variant="primary"
                onPress={() => {
                  setPairNotice(null);
                  if (remotePod.sessionInfo) {
                    useAetherStore.getState().resumeViewerSession(remotePod.hostId);
                  } else {
                    void handleConnectHost(remotePod.hostId);
                  }
                }}
                className="h-[30px] rounded-[7px] px-[12px]"
              >
                <Button.Label>继续</Button.Label>
              </Button>
            </Card>
          ) : null}

          {roleMode === "host" ? (
            <Card className="border-ad-border bg-ad-surface gap-[12px] rounded-[18px] border p-[16px]">
              <View className="flex-row items-center justify-between gap-[10px]">
                <View className="flex-1">
                  <Text className="text-ad-fg text-[15px] font-semibold">允许本机被远程连接</Text>
                  <Text className="text-ad-muted mt-[2px] text-[11.5px]">
                    {hostStatus.state === "connected"
                      ? `已连接设备 ${compactEndpointId(hostStatus.peer_id)}`
                      : hostOnline
                        ? "正在等待白名单设备连接"
                        : "已关闭，外部无法发起连接"}
                  </Text>
                </View>
                <Switch
                  isSelected={hostOnline}
                  onSelectedChange={(v) => void toggleMobileHost(v)}
                />
              </View>

              <HostPermissionsPanel />
              <Separator />

              <View className="flex-row items-center justify-between gap-[8px]">
                <View className="flex-1">
                  <Text className="text-ad-muted text-[11px]">本机设备识别码</Text>
                  <Text
                    style={MONO_TEXT_STYLE}
                    className="text-ad-fg mt-[2px] text-[12px] font-medium"
                  >
                    {compactEndpointId(
                      agentHub.local_endpoint_id ||
                        "51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f",
                    )}
                  </Text>
                </View>
                <Button
                  size="sm"
                  variant="secondary"
                  onPress={() => setActiveSheet("whitelist")}
                  className="h-[30px] rounded-[7px] px-[10px]"
                >
                  <Button.Label className="text-[11.5px] font-medium">
                    白名单 ({config.allowed_peers.length})
                  </Button.Label>
                </Button>
              </View>

              <Alert status="success" className="rounded-[10px] px-[10px] py-[8px]">
                <Alert.Indicator>
                  <ShieldCheckIcon size={15} weight="regular" color={palette.success} />
                </Alert.Indicator>
                <Alert.Content>
                  <Alert.Description className="text-[11.5px]">
                    仅允许白名单设备连接，更改白名单后需重新开启被控
                  </Alert.Description>
                </Alert.Content>
              </Alert>

              <Button
                variant="primary"
                size="lg"
                onPress={() => setActiveSheet("my-card")}
                className="h-[48px] w-full flex-row items-center justify-center gap-[6px] rounded-[11px]"
              >
                <QrCodeIcon size={17} weight="regular" color="#FFFFFF" />
                <Button.Label>展示本机被控二维码</Button.Label>
              </Button>
            </Card>
          ) : (
            <>
              {/* Large Unconnected Preview Hero Card */}
              {previewHost && previewMeta && previewEff ? (
                <Card className="border-ad-border bg-ad-surface gap-[10px] rounded-[18px] border p-[14px]">
                  <View className="flex-row items-center justify-between gap-[8px]">
                    <View className="flex-1">
                      <Text className="text-ad-fg text-[14.5px] font-semibold" numberOfLines={1}>
                        {previewHost.label}
                      </Text>
                      <Text className="text-ad-muted mt-[2px] text-[11px]" numberOfLines={2}>
                        {previewConnected
                          ? "已连接 · 后台保持"
                          : previewMeta.online
                            ? `${previewMeta.pathLabel} · ${previewMeta.rttMs !== null ? `${previewMeta.rttMs.toFixed(1)} ms` : "直连就绪"} · ${previewHasOv ? "单机覆写" : "默认画质"}`
                            : previewHost.direct_addr
                              ? `未收到探测心跳 · ${previewHost.direct_addr}`
                              : "尚未确认在线状态"}
                      </Text>
                    </View>
                    <Button
                      isIconOnly
                      size="sm"
                      variant="secondary"
                      aria-label="单机覆写与控制中心"
                      onPress={() => setActiveSheet("control-center")}
                      className="h-[32px] w-[32px] rounded-[8px]"
                    >
                      <SlidersHorizontalIcon size={15} weight="regular" color={palette.fg2} />
                    </Button>
                  </View>

                  {/* Always-dark balanced 16:9.5 preview frame */}
                  <View className="h-[116px] justify-between rounded-[12px] border border-white/12 bg-[#0d1c34] p-[11px]">
                    <View className="flex-row items-center justify-between">
                      <Text
                        className="min-w-0 flex-1 text-[11px] font-medium text-sky-300"
                        numberOfLines={1}
                      >
                        {previewConnected ? remotePod?.badge : previewMeta.primaryDisplay}
                      </Text>
                      <Chip
                        size="sm"
                        variant="soft"
                        color={previewConnected || previewMeta.online ? "success" : "default"}
                        className={
                          previewConnected || previewMeta.online
                            ? "bg-emerald-500/20"
                            : "bg-white/10"
                        }
                      >
                        <Chip.Label
                          className={
                            previewConnected || previewMeta.online
                              ? "text-[10.5px] text-emerald-300"
                              : "text-[10.5px] text-slate-300"
                          }
                        >
                          {previewConnected
                            ? "已连接"
                            : previewMeta.online
                              ? `${previewMeta.fps} fps`
                              : "未确认"}
                        </Chip.Label>
                      </Chip>
                    </View>
                    <Text className="text-[11px] text-slate-300">
                      {previewConnected
                        ? remotePod?.meta
                        : previewMeta.online
                          ? `${previewMeta.codecLabel} · 实时未连接缩略预览`
                          : "未确认在线状态，可尝试连接"}
                    </Text>
                  </View>

                  <Button
                    variant="primary"
                    size="lg"
                    isDisabled={
                      connectingHostId !== null ||
                      (!previewConnected && !previewMeta.online && !nativeRuntime)
                    }
                    onPress={() => void handleConnectHost(previewHost.id)}
                    className="h-[48px] w-full flex-row items-center justify-center gap-[6px] rounded-[11px]"
                  >
                    <PlugChargingIcon size={17} weight="regular" color="#FFFFFF" />
                    <Button.Label>
                      {connectingHostId === previewHost.id
                        ? "正在加密连接…"
                        : previewConnected
                          ? "继续"
                          : previewMeta.online
                            ? `全屏远控（${previewEff.quality_preset === "CodingSharp" ? "锐利" : previewEff.quality_preset === "Smooth" ? "流畅" : "省流"}）`
                            : nativeRuntime
                              ? `尝试直连（${previewEff.quality_preset === "CodingSharp" ? "锐利" : previewEff.quality_preset === "Smooth" ? "流畅" : "省流"}）`
                              : "设备离线"}
                    </Button.Label>
                  </Button>
                </Card>
              ) : (
                <Card className="border-ad-border bg-ad-surface gap-[10px] rounded-[18px] border p-[16px]">
                  <Text className="text-ad-fg text-[14.5px] font-semibold">尚无已配对远端设备</Text>
                  <Text className="text-ad-muted text-[12px]">
                    扫码或粘贴配对链接，添加远端设备。
                  </Text>
                  <View className="flex-row gap-[8px]">
                    <Button
                      variant="primary"
                      size="md"
                      onPress={() => setActiveSheet("pair")}
                      className="h-[44px] flex-1 rounded-[10px]"
                    >
                      <Button.Label>添加设备</Button.Label>
                    </Button>
                    <Button
                      variant="secondary"
                      size="md"
                      onPress={handleLoadDemoHosts}
                      className="h-[44px] rounded-[10px] px-[12px]"
                    >
                      <Button.Label>示例节点</Button.Label>
                    </Button>
                  </View>
                </Card>
              )}

              {/* All Connectable Nodes with explicit "预览中" Indicator via HeroUI Native ListGroup */}
              {savedHosts.length > 0 ? (
                <View className="gap-[6px]">
                  <View className="flex-row items-center justify-between px-[4px]">
                    <Text className="text-ad-muted text-[11px] font-medium">
                      全部设备 · 点名称预览
                    </Text>
                    <Button
                      size="sm"
                      variant="ghost"
                      isDisabled={probing}
                      onPress={() => void handleProbeAll()}
                      className="h-[24px] flex-row items-center gap-[4px] rounded-[6px] px-[6px]"
                    >
                      <ArrowsClockwiseIcon size={12} weight="regular" color={palette.muted} />
                      <Button.Label className="text-[11px]">
                        {probing ? "探测中…" : "探测在线"}
                      </Button.Label>
                    </Button>
                  </View>
                  <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
                    {savedHosts.map((host, idx) => {
                      const meta = getMobileHostMeta(host, agentHub, hostProbes);
                      const connected = host.id === connectedId;
                      const isPreviewing = host.id === previewHost?.id;
                      const isConnecting = connectingHostId === host.id;
                      return (
                        <Fragment key={host.id}>
                          {idx > 0 ? <Separator /> : null}
                          <ListGroup.Item
                            onPress={() => setSelectedHostId(host.id)}
                            className={
                              isPreviewing
                                ? "bg-ad-accent-soft min-h-[54px] px-[13px] py-[10px]"
                                : "min-h-[54px] px-[13px] py-[10px]"
                            }
                          >
                            <ListGroup.ItemPrefix>
                              <View
                                className={
                                  connected || meta.online
                                    ? "bg-ad-success h-[7px] w-[7px] rounded-full"
                                    : "bg-ad-meta h-[7px] w-[7px] rounded-full"
                                }
                              />
                            </ListGroup.ItemPrefix>
                            <ListGroup.ItemContent>
                              <View className="flex-row items-center gap-[6px]">
                                <ListGroup.ItemTitle
                                  className="text-ad-fg min-w-0 flex-1 text-[13px] font-medium"
                                  numberOfLines={1}
                                >
                                  {host.label || compactEndpointId(host.id)}
                                </ListGroup.ItemTitle>
                                {isPreviewing ? (
                                  <Chip size="sm" variant="soft" color="accent">
                                    <Chip.Label className="text-[10px]">预览中</Chip.Label>
                                  </Chip>
                                ) : null}
                              </View>
                              <ListGroup.ItemDescription
                                className="text-ad-muted text-[10.5px]"
                                numberOfLines={1}
                              >
                                {connected
                                  ? "已连接 · 后台保持"
                                  : meta.online
                                    ? `${meta.rttMs !== null ? `${meta.rttMs.toFixed(1)} ms` : "在线"} · ${host.last_os || "Desktop"}`
                                    : host.direct_addr || "未确认在线状态"}
                              </ListGroup.ItemDescription>
                            </ListGroup.ItemContent>
                            <ListGroup.ItemSuffix className="shrink-0 flex-row items-center gap-[8px]">
                              {connected || meta.online || nativeRuntime ? (
                                <Button
                                  size="sm"
                                  variant={connected || meta.online ? "primary" : "secondary"}
                                  isDisabled={connectingHostId !== null}
                                  onPress={() => void handleConnectHost(host.id)}
                                  className="h-[32px] rounded-[8px] px-[12px]"
                                >
                                  <Button.Label>
                                    {isConnecting
                                      ? "连接中"
                                      : connected
                                        ? "继续"
                                        : meta.online
                                          ? "连接"
                                          : "直连"}
                                  </Button.Label>
                                </Button>
                              ) : (
                                <Chip size="sm" variant="soft" color="default">
                                  <Chip.Label className="text-[11px]">离线</Chip.Label>
                                </Chip>
                              )}
                              <Button
                                isIconOnly
                                size="sm"
                                variant="ghost"
                                aria-label={`删除设备${host.label || host.id}`}
                                isDisabled={isConnecting}
                                onPress={() => confirmRemoveSavedHost(host, bridge)}
                                className="h-[40px] w-[40px] rounded-[11px]"
                              >
                                <TrashIcon size={17} weight="regular" color={palette.danger} />
                              </Button>
                            </ListGroup.ItemSuffix>
                          </ListGroup.Item>
                        </Fragment>
                      );
                    })}
                  </ListGroup>
                </View>
              ) : null}
            </>
          )}
        </ScrollView>
      )}

      <MobileSheetsHost
        bridge={bridge}
        activeSheet={activeSheet}
        onOpenSheet={setActiveSheet}
        onPairSuccess={(label) => {
          setRoleMode("connect");
          setPairNotice(`已通过扫码/链接添加信任设备「${label}」，正在探测在线状态`);
        }}
        onClose={() => setActiveSheet(null)}
      />
    </SafeAreaView>
  );
}
