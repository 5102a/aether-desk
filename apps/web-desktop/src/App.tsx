import { useAetherStore } from "@aetherdesk/core";
import { shouldShowPcDeviceInspector } from "@aetherdesk/ui-shared";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useEffect, useMemo, useState } from "react";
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

  const [hydrated, setHydrated] = useState(false);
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
      onViewerDisplays: (displays) => updateActiveViewerDisplays(displays),
      onViewerTelemetry: (telemetry) => setLiveTelemetry(telemetry),
      onViewerDisconnected: (reason) => {
        disconnectViewerSession();
        if (reason) setViewerError(reason);
      },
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
  ]);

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
    const timer = setTimeout(() => {
      void bridge.saveConfig(config).catch((err) => {
        console.warn("[AetherDesk] saveConfig failed:", err);
      });
    }, 350);
    return () => clearTimeout(timer);
  }, [bridge, config, hydrated]);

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
    await bridge.disconnectViewer();
    disconnectViewerSession();
  };

  // Full-Window App-Wide Immersive Remote Mode (hides TitleBar, Sidebar, Workbench, Inspector!)
  if (activeViewer) {
    return (
      <>
        <ImmersiveRemoteView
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
