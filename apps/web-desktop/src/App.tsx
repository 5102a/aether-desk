import { useAetherStore } from "@aetherdesk/core";
import { shouldShowPcDeviceInspector } from "@aetherdesk/ui-shared";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  createDesktopRuntimeBridge,
  createInitialDemoApprovals,
  isTauriRuntime,
} from "./bridge/desktop-bridge";
import { afterSave } from "./bridge/pairing";
import { finishDesktop, useViewerDial } from "./bridge/viewer-dial";
import { CommandPalette } from "./components/CommandPalette";
import { DeviceInspector } from "./components/DeviceInspector";
import { ControlCenterModal, PairDeviceModal, SafetyOrbModal } from "./components/Modals";
import { dismiss, Notifications, notify } from "./components/Notifications";
import { PairingInbox, usePairingInbox } from "./components/PairingInbox";
import { SidebarNav } from "./components/SidebarNav";
import { TitleBar } from "./components/TitleBar";
import { AgentHubView } from "./views/AgentHubView";
import { ConnectingView } from "./views/ConnectingView";
import { ImmersiveRemoteView } from "./views/ImmersiveRemoteView";
import { SettingsView } from "./views/SettingsView";
import { TopologyView } from "./views/TopologyView";
import { WorkbenchView } from "./views/WorkbenchView";

const queryClient = new QueryClient();

function AetherShell({ approving }: { approving: boolean }) {
  const [privacyActive, setPrivacyActive] = useState<boolean | null>(null);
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
  const dialPending = useViewerDial((s) => s.pending);
  const hydrateConfig = useAetherStore((s) => s.hydrateConfig);
  const setHostStatus = useAetherStore((s) => s.setHostStatus);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  useEffect(() => {
    if (hostStatus.state === "error") notify(hostStatus.message, "error");
  }, [hostStatus]);
  const upsertHostProbe = useAetherStore((s) => s.upsertHostProbe);
  const setAgentHubSnapshot = useAetherStore((s) => s.setAgentHubSnapshot);
  const appendTaskStreamDelta = useAetherStore((s) => s.appendTaskStreamDelta);
  const enqueueToolApproval = useAetherStore((s) => s.enqueueToolApproval);
  const viewerError = useAetherStore((s) => s.viewerError);
  const updateProgress = useAetherStore((s) => s.updateProgress);
  useEffect(() => {
    if (viewerError) {
      notify(viewerError, "error");
      setViewerError(null);
    }
  }, [viewerError, setViewerError]);
  useEffect(() => {
    if (updateProgress?.stage === "error" || updateProgress?.stage === "up_to_date")
      notify(updateProgress.message, updateProgress.stage === "error" ? "error" : "success");
  }, [updateProgress]);
  const setUpdateInfo = useAetherStore((s) => s.setUpdateInfo);
  const setUpdateProgress = useAetherStore((s) => s.setUpdateProgress);
  const saveNotice = useRef<number | null>(null);
  const [hydrated, setHydrated] = useState(false);
  const [revision, setRevision] = useState<string>();
  const saveQueue = useRef(Promise.resolve());
  const previousHosts = useRef(config.saved_hosts);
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
        if (useViewerDial.getState().pending?.cancelling) return;
        setViewerError(null);
        setActiveViewer(info);
      },
      onViewerReconnecting: (attempt) => {
        setPrivacyActive(null);
        setControlCenterOpen(false);
        useAetherStore.getState().setViewerReconnecting(attempt);
      },
      onViewerResumed: (info) => updateActiveViewerDisplays(info.displays, info),
      onViewerPrivacy: (status) => {
        setPrivacyActive(status.active);
        notify(
          status.error ||
            (status.active
              ? status.blocking_local_input
                ? "防窥已开启，本机键鼠已锁定"
                : "防窥已开启"
              : "防窥已关闭"),
          status.error ? "error" : "info",
        );
      },
      onViewerNotice: ({ message }) => {
        if (message.trim()) notify(message);
      },
      onViewerDisplays: (displays) => updateActiveViewerDisplays(displays),
      onViewerTelemetry: (telemetry) => setLiveTelemetry(telemetry),
      onViewerDisconnected: (reason) => {
        setPrivacyActive(null);
        setControlCenterOpen(false);
        finishDesktop(reason);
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
    setViewerError,
    setUpdateProgress,
  ]);

  // Silent background check for new releases shortly after launch (never blocks startup)
  useEffect(() => {
    if (!isTauriRuntime() || !bridge.checkForUpdate) return;
    const timer = setTimeout(() => {
      void bridge
        .checkForUpdate?.()
        .then((res) => {
          setUpdateInfo(res);
          if (
            res.update_available &&
            res.latest_tag !== useAetherStore.getState().updateDismissedTag
          )
            notify(`发现新版本 ${res.latest_tag}`, "info", {
              label: "查看更新",
              run: () => {
                setActiveTab("settings");
                useAetherStore.getState().setSettingsRoleTab("app");
              },
            });
        })
        .catch(() => undefined);
    }, 2500);
    return () => clearTimeout(timer);
  }, [bridge, setUpdateInfo, setActiveTab]);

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
        if (localId?.git_sha && localId.git_sha !== "unknown") setRevision(localId.git_sha);
        if (localId?.endpoint_id) {
          setAgentHubSnapshot({
            ...useAetherStore.getState().agentHub,
            local_endpoint_id: localId.endpoint_id,
            local_device_name: cfg.device_name || localId.device_name,
          });
        }
        if (isTauriRuntime()) {
          if (cfg.auto_start_host) {
            await bridge
              .startHost()
              .then((started) => setHostStatus(started))
              .catch(() => notify("被控服务自动启动失败", "error"));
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
      } catch {
        notify("启动失败，请检查本机配置和服务状态", "error");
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
          afterSave(config.saved_hosts, true);
          if (saveNotice.current !== null) dismiss(saveNotice.current);
        } catch {
          afterSave(config.saved_hosts, false);
          saveNotice.current = notify("配置保存失败，重启后可能丢失更改。", "error", {
            label: "重新保存",
            run: () => setRetrySave((n) => n + 1),
          });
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

  // Full-Window App-Wide Immersive Remote Mode (hides TitleBar, Sidebar, Workbench, Inspector!)
  if (activeViewer) {
    return (
      <>
        <ImmersiveRemoteView
          privacyActive={privacyActive}
          inputBlocked={controlCenterOpen || safetyOrbOpen || approving}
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

  if (dialPending) {
    return <ConnectingView bridge={bridge} />;
  }

  const normalizedRoute =
    activeTab === "topology" || activeTab === "agents" || activeTab === "settings"
      ? activeTab
      : "workbench";

  // Strictly enforce Design System rule: Right single-device Inspector ONLY appears on Workbench & Topology!
  const showRightInspector = shouldShowPcDeviceInspector(normalizedRoute) && pcInspectorOpen;

  return (
    <div className="app-backdrop text-ad-fg flex h-screen flex-col overflow-hidden">
      <TitleBar
        onOpenCommandPalette={() => setCommandOpen(true)}
        onOpenPairModal={() => setPairModalOpen(true)}
      />

      <div className="flex min-h-0 flex-1 overflow-hidden">
        <SidebarNav bridge={bridge} onOpenSafetyOrb={() => setSafetyOrbOpen(true)} />

        <main className="aether-scroll min-w-0 flex-1 overflow-y-auto px-[20px] py-[18px]">
          {normalizedRoute === "workbench" ? (
            <WorkbenchView bridge={bridge} onOpenPairModal={() => setPairModalOpen(true)} />
          ) : null}
          {normalizedRoute === "topology" ? <TopologyView bridge={bridge} /> : null}
          {normalizedRoute === "agents" ? <AgentHubView bridge={bridge} /> : null}
          {normalizedRoute === "settings" ? (
            <SettingsView
              revision={revision}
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
      <PairDeviceModal
        bridge={bridge}
        open={pairModalOpen}
        onClose={() => setPairModalOpen(false)}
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
    </div>
  );
}

export function App() {
  const inbox = usePairingInbox();
  return (
    <QueryClientProvider client={queryClient}>
      <AetherShell approving={inbox.open} />
      <PairingInbox {...inbox} />
      <Notifications />
    </QueryClientProvider>
  );
}
