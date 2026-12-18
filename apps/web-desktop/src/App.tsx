import { useAetherStore } from "@aetherdesk/core";
import { shouldShowPcDeviceInspector } from "@aetherdesk/ui-shared";
import { Button, Card, Chip } from "@heroui/react";
import { DownloadSimple, X } from "@phosphor-icons/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  createDesktopRuntimeBridge,
  createInitialDemoApprovals,
  isTauriRuntime,
} from "./bridge/desktop-bridge";
import { CommandPalette } from "./components/CommandPalette";
import { DeviceInspector } from "./components/DeviceInspector";
import { ControlCenterModal, PairDeviceModal, SafetyOrbModal } from "./components/Modals";
import { SidebarNav } from "./components/SidebarNav";
import { TitleBar } from "./components/TitleBar";
import { AgentHubView } from "./views/AgentHubView";
import { ImmersiveRemoteView } from "./views/ImmersiveRemoteView";
import { SettingsView } from "./views/SettingsView";
import { TopologyView } from "./views/TopologyView";
import { WorkbenchView } from "./views/WorkbenchView";

const queryClient = new QueryClient();

function AetherShell() {
  const [viewerNotice, setViewerNotice] = useState("");
  const [privacyActive, setPrivacyActive] = useState<boolean | null>(null);
  useEffect(() => {
    if (!viewerNotice) return;
    const timer = window.setTimeout(() => setViewerNotice(""), 7000);
    return () => window.clearTimeout(timer);
  }, [viewerNotice]);
  const bridge = useMemo(() => createDesktopRuntimeBridge(), []);
  const config = useAetherStore((s) => s.config);
  const activeTab = useAetherStore((s) => s.activeTab);
  const setActiveTab = useAetherStore((s) => s.setActiveTab);
  const activeViewer = useAetherStore((s) => s.activeViewer);
  const setActiveViewer = useAetherStore((s) => s.setActiveViewer);
  const updateActiveViewerDisplays = useAetherStore((s) => s.updateActiveViewerDisplays);
  const setLiveTelemetry = useAetherStore((s) => s.setLiveTelemetry);
  const setViewerError = useAetherStore((s) => s.setViewerError);
  const pcInspectorOpen = useAetherStore((s) => s.pcInspectorOpen);
  const hydrateConfig = useAetherStore((s) => s.hydrateConfig);
  const setHostStatus = useAetherStore((s) => s.setHostStatus);
  const upsertHostProbe = useAetherStore((s) => s.upsertHostProbe);
  const setAgentHubSnapshot = useAetherStore((s) => s.setAgentHubSnapshot);
  const appendTaskStreamDelta = useAetherStore((s) => s.appendTaskStreamDelta);
  const enqueueToolApproval = useAetherStore((s) => s.enqueueToolApproval);
  const disconnectViewerSession = useAetherStore((s) => s.disconnectViewerSession);
  const setSettingsRoleTab = useAetherStore((s) => s.setSettingsRoleTab);
  const updateInfo = useAetherStore((s) => s.updateInfo);
  const updateProgress = useAetherStore((s) => s.updateProgress);
  const updateBusy = useAetherStore((s) => s.updateBusy);
  const updateDismissedTag = useAetherStore((s) => s.updateDismissedTag);
  const setUpdateInfo = useAetherStore((s) => s.setUpdateInfo);
  const setUpdateProgress = useAetherStore((s) => s.setUpdateProgress);
  const setUpdateBusy = useAetherStore((s) => s.setUpdateBusy);
  const dismissUpdateTag = useAetherStore((s) => s.dismissUpdateTag);

  const [hydrated, setHydrated] = useState(false);
  const saveQueue = useRef(Promise.resolve());
  const previousHosts = useRef(config.saved_hosts);
  const [saveFailed, setSaveFailed] = useState(false);
  const [retrySave, setRetrySave] = useState(0);
  const [commandOpen, setCommandOpen] = useState(false);
  const [pairModalOpen, setPairModalOpen] = useState(false);
  const [controlCenterOpen, setControlCenterOpen] = useState(false);
  const [safetyOrbOpen, setSafetyOrbOpen] = useState(false);

  useEffect(() => {
    const unsubscribe = bridge.subscribeEvents?.({
      onHostStatus: (status) => setHostStatus(status),
      onHostProbe: (probe) => upsertHostProbe(probe),
      onViewerConnected: (info) => {
        setViewerError(null);
        setActiveViewer(info);
      },
      onViewerPrivacy: (status) => {
        setPrivacyActive(status.active);
        setViewerNotice(
          status.error ||
            (status.active
              ? status.blocking_local_input
                ? "防窥已开启，本机键鼠已锁定"
                : "防窥已开启"
              : "防窥已关闭"),
        );
      },
      onViewerNotice: ({ message }) => setViewerNotice(message),
      onViewerDisplays: (displays) => updateActiveViewerDisplays(displays),
      onViewerTelemetry: (telemetry) => setLiveTelemetry(telemetry),
      onViewerDisconnected: (reason) => {
        setViewerNotice("");
        setPrivacyActive(null);
        disconnectViewerSession();
        setControlCenterOpen(false);
        if (reason && reason !== "已主动断开连接" && reason !== "已取消连接")
          setViewerError(reason);
      },
      onUpdateProgress: (progress) => setUpdateProgress(progress),
    });
    return () => unsubscribe?.();
  }, [
    bridge,
    setHostStatus,
    upsertHostProbe,
    setActiveViewer,
    updateActiveViewerDisplays,
    setLiveTelemetry,
    disconnectViewerSession,
    setViewerError,
    setUpdateProgress,
  ]);

  // Silent background check for new releases shortly after launch (never blocks startup)
  useEffect(() => {
    if (!isTauriRuntime() || !bridge.checkForUpdate) return;
    const timer = setTimeout(() => {
      void bridge
        .checkForUpdate?.()
        .then((res) => setUpdateInfo(res))
        .catch(() => undefined);
    }, 2500);
    return () => clearTimeout(timer);
  }, [bridge, setUpdateInfo]);

  useEffect(() => {
    void (async () => {
      try {
        const cfg = await bridge.loadConfig();
        hydrateConfig(cfg);
        setHydrated(true);
        if (cfg.theme_mode === "light" || cfg.theme_mode === "dark") {
          document.documentElement.dataset.theme = cfg.theme_mode;
          document.documentElement.classList.toggle("dark", cfg.theme_mode === "dark");
          document.documentElement.classList.toggle("light", cfg.theme_mode === "light");
          const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
          if (meta) meta.content = cfg.theme_mode;
        }
        const localId = await bridge.getLocalIdentity?.();
        if (localId?.endpoint_id) {
          setAgentHubSnapshot({
            ...useAetherStore.getState().agentHub,
            local_endpoint_id: localId.endpoint_id,
            local_device_name: cfg.device_name || localId.device_name,
          });
        }
        if (isTauriRuntime()) {
          if (cfg.auto_start_host) {
            void bridge
              .startHost()
              .then((started) => setHostStatus(started))
              .catch((err) => console.warn("[AetherDesk] auto-start host failed:", err));
          }
          void bridge.probeHosts?.();
          void bridge
            .discoverAgents()
            .then((hub) => setAgentHubSnapshot(hub))
            .catch((err) => console.warn("[AetherDesk] discoverAgents failed:", err));
        } else {
          const hub = await bridge.discoverAgents();
          setAgentHubSnapshot(hub);
          const started = await bridge.startHost();
          setHostStatus(started);
          for (const req of createInitialDemoApprovals()) {
            enqueueToolApproval(req);
          }
        }
      } catch (err) {
        console.error("[AetherDesk] bootstrap failed:", err);
      }
    })();
  }, [bridge, hydrateConfig, setAgentHubSnapshot, setHostStatus, enqueueToolApproval]);

  useEffect(() => {
    if (!hydrated) return;
    const removed = previousHosts.current.length > config.saved_hosts.length;
    previousHosts.current = config.saved_hosts;
    const save = () => {
      // A previous write must never finish after a newer device removal.
      saveQueue.current = saveQueue.current.then(async () => {
        try {
          await bridge.saveConfig(config);
          setSaveFailed(false);
        } catch (err) {
          console.warn("[AetherDesk] saveConfig failed:", err);
          setSaveFailed(true);
        }
      });
    };
    if (removed) return save();
    const timer = setTimeout(save, 350);
    return () => clearTimeout(timer);
  }, [bridge, config, hydrated, retrySave]);

  const handleQuickDispatch = (agentId: string, targetPeerId?: string) => {
    setActiveTab("agents");
    const taskId = `a2a-quick-${Date.now()}`;
    void bridge.dispatchAgentTask(
      {
        agentId,
        targetPeerId: targetPeerId ?? null,
        prompt: "检查当前节点健康状态与在制任务摘要",
      },
      (delta) => appendTaskStreamDelta(taskId, delta),
    );
  };

  const handleForceDisconnectHost = async () => {
    await bridge.hostDisconnectActivePeer?.();
  };

  const handleQuickInstallUpdate = async () => {
    if (!updateInfo?.update_available || !bridge.installUpdate || updateBusy) return;
    setActiveTab("settings");
    setSettingsRoleTab("app");
    setUpdateBusy(true);
    try {
      const outcome = await bridge.installUpdate(updateInfo, (p) => setUpdateProgress(p));
      setUpdateProgress({
        stage: outcome.status === "restarting" ? "restarting" : "installing",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: 100,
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

  // Full-Window App-Wide Immersive Remote Mode (hides TitleBar, Sidebar, Workbench, Inspector!)
  if (activeViewer) {
    return (
      <>
        <ImmersiveRemoteView
          privacyActive={privacyActive}
          viewerNotice={viewerNotice}
          inputBlocked={controlCenterOpen || safetyOrbOpen}
          bridge={bridge}
          onOpenControlCenter={() => setControlCenterOpen(true)}
          onOpenSafetyOrb={() => setSafetyOrbOpen(true)}
        />
        <ControlCenterModal
          bridge={bridge}
          open={controlCenterOpen}
          onClose={() => setControlCenterOpen(false)}
        />
        <SafetyOrbModal
          bridge={bridge}
          open={safetyOrbOpen}
          onClose={() => setSafetyOrbOpen(false)}
          onForceDisconnect={() => void handleForceDisconnectHost()}
        />
      </>
    );
  }

  const normalizedRoute =
    activeTab === "topology" || activeTab === "agents" || activeTab === "settings"
      ? activeTab
      : "workbench";

  // Strictly enforce Design System rule: Right single-device Inspector ONLY appears on Workbench & Topology!
  const showRightInspector = shouldShowPcDeviceInspector(normalizedRoute) && pcInspectorOpen;

  return (
    <div className="spatial-backdrop text-ad-fg flex h-screen flex-col overflow-hidden">
      <TitleBar
        onOpenCommandPalette={() => setCommandOpen(true)}
        onOpenPairModal={() => setPairModalOpen(true)}
      />

      <div className="flex min-h-0 flex-1 overflow-hidden">
        <SidebarNav bridge={bridge} onOpenSafetyOrb={() => setSafetyOrbOpen(true)} />

        <main className="aether-scroll min-w-0 flex-1 overflow-y-auto px-[20px] py-[18px]">
          {saveFailed ? (
            <div
              role="alert"
              className="text-ad-danger mb-[12px] flex flex-wrap items-center gap-[8px]"
            >
              配置保存失败，重启后可能丢失更改。
              <Button size="sm" variant="secondary" onPress={() => setRetrySave((n) => n + 1)}>
                重新保存
              </Button>
            </div>
          ) : null}
          {updateInfo?.update_available && updateDismissedTag !== updateInfo.latest_tag ? (
            <Card className="border-ad-accent/35 bg-ad-accent-soft/45 mb-[14px] flex flex-row items-center justify-between gap-[12px] rounded-[14px] border px-[14px] py-[10px]">
              <div className="flex min-w-0 flex-1 items-center gap-[10px]">
                <Chip size="sm" variant="soft" color="accent">
                  <Chip.Label>发现新版本 {updateInfo.latest_tag}</Chip.Label>
                </Chip>
                <span className="text-ad-fg truncate text-[12.5px]">
                  {updateProgress?.stage === "downloading" || updateProgress?.stage === "verifying"
                    ? updateProgress.message
                    : `当前 v${updateInfo.current_version}，支持 SHA-256 校验后应用内一键原地升级`}
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-[6px]">
                <Button
                  size="sm"
                  variant="primary"
                  isDisabled={updateBusy}
                  onPress={() => void handleQuickInstallUpdate()}
                >
                  <DownloadSimple size={14} weight="regular" />
                  {updateBusy ? "正在升级…" : "立即应用内升级"}
                </Button>
                <Button
                  isIconOnly
                  size="sm"
                  variant="ghost"
                  aria-label="稍后提醒更新"
                  onPress={() => dismissUpdateTag(updateInfo.latest_tag)}
                >
                  <X size={14} weight="regular" />
                </Button>
              </div>
            </Card>
          ) : null}
          {normalizedRoute === "workbench" ? (
            <WorkbenchView bridge={bridge} onOpenPairModal={() => setPairModalOpen(true)} />
          ) : null}
          {normalizedRoute === "topology" ? <TopologyView bridge={bridge} /> : null}
          {normalizedRoute === "agents" ? <AgentHubView bridge={bridge} /> : null}
          {normalizedRoute === "settings" ? (
            <SettingsView
              bridge={bridge}
              onOpenPairModal={() => setPairModalOpen(true)}
              onOpenSafetyOrb={() => setSafetyOrbOpen(true)}
            />
          ) : null}
        </main>

        {showRightInspector ? (
          <DeviceInspector
            onOpenSafetyOrb={() => setSafetyOrbOpen(true)}
            onQuickDispatchHostAgent={(agentId, hostId) => handleQuickDispatch(agentId, hostId)}
          />
        ) : null}
      </div>

      <CommandPalette
        open={commandOpen}
        onOpenChange={setCommandOpen}
        onQuickDispatchAgent={handleQuickDispatch}
        onOpenPairModal={() => setPairModalOpen(true)}
      />
      <PairDeviceModal open={pairModalOpen} onClose={() => setPairModalOpen(false)} />
      <ControlCenterModal
        bridge={bridge}
        open={controlCenterOpen}
        onClose={() => setControlCenterOpen(false)}
      />
      <SafetyOrbModal
        bridge={bridge}
        open={safetyOrbOpen}
        onClose={() => setSafetyOrbOpen(false)}
        onForceDisconnect={() => void handleForceDisconnectHost()}
      />
    </div>
  );
}

export function App() {
  return (
    <QueryClientProvider client={queryClient}>
      <AetherShell />
    </QueryClientProvider>
  );
}
