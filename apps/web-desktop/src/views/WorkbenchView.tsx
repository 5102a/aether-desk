import { hasAnyHostOverride, type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { Button, Card, Chip, EmptyState } from "@heroui/react";
import {
  ArrowsClockwise,
  DesktopTower,
  Play,
  Plus,
  Power,
  Sparkle,
  Trash,
  WarningCircle,
} from "@phosphor-icons/react";
import { useState } from "react";
import { createDemoSavedHosts, getHostPreviewMeta, isTauriRuntime } from "../bridge/desktop-bridge";
import { HostScreenPreview } from "../components/HostScreenPreview";
import { AetherModal } from "../components/Modals";

interface WorkbenchViewProps {
  bridge: RuntimeBridge;
  onOpenPairModal: () => void;
}

/**
 * PC Final Edition Workbench (100% HeroUI v3):
 * - Balanced 2-column 16:9.5 live preview Cards grid (no stretched single column, no duplicate bottom list).
 * - Click card -> selects host & updates right 3-Tab DeviceInspector.
 * - Click "全屏远控" (or double-click preview) -> full-window app-wide immersive remote takeover.
 */
export function WorkbenchView({ bridge, onOpenPairModal }: WorkbenchViewProps) {
  const savedHosts = useAetherStore((s) => s.config.saved_hosts);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const setSelectedHostId = useAetherStore((s) => s.setSelectedHostId);
  const upsertSavedHost = useAetherStore((s) => s.upsertSavedHost);
  const removeSavedHost = useAetherStore((s) => s.removeSavedHost);
  const remote = useAetherStore((s) => s.suspendedSessions.find((item) => item.kind === "remote"));
  const [ending, setEnding] = useState(false);
  const setActiveViewer = useAetherStore((s) => s.setActiveViewer);
  const setLiveTelemetry = useAetherStore((s) => s.setLiveTelemetry);
  const agentHub = useAetherStore((s) => s.agentHub);
  const hostProbes = useAetherStore((s) => s.hostProbes);
  const viewerError = useAetherStore((s) => s.viewerError);
  const setViewerError = useAetherStore((s) => s.setViewerError);

  const [connectingHostId, setConnectingHostId] = useState<string | null>(null);
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const deleteHost = savedHosts.find((host) => host.id === deleteId);
  const [probing, setProbing] = useState(false);

  const activeHostId = selectedHostId ?? savedHosts[0]?.id ?? null;

  const handleProbeAll = async () => {
    if (!bridge.probeHosts) return;
    setProbing(true);
    try {
      await bridge.probeHosts();
    } finally {
      setTimeout(() => setProbing(false), 600);
    }
  };

  const handleEndRemote = async () => {
    if (ending || !remote) return;
    setEnding(true);
    setViewerError(null);
    try {
      await bridge.disconnectViewer();
      const state = useAetherStore.getState();
      if (
        state.suspendedSessions.some(
          (item) => item.kind === "remote" && item.hostId === remote.hostId,
        )
      ) {
        state.disconnectViewerSession();
      }
    } catch (err) {
      setViewerError(err instanceof Error ? err.message : String(err));
    } finally {
      setEnding(false);
    }
  };

  const handleEnterRemote = async (hostId: string) => {
    if (ending || connectingHostId) return;
    if (remote) {
      useAetherStore.getState().resumeViewerSession(hostId);
      return;
    }
    const host = savedHosts.find((h) => h.id === hostId);
    if (!host) return;
    const meta = getHostPreviewMeta(host, agentHub, hostProbes);
    if (!meta.online && !isTauriRuntime()) return;
    setSelectedHostId(host.id);
    setViewerError(null);
    setConnectingHostId(host.id);
    try {
      const session = await bridge.connectViewer(host.id, host.direct_addr, host.viewer_overrides);
      setActiveViewer(session);
      if (!isTauriRuntime()) {
        setLiveTelemetry({
          path_mode: meta.pathLabel === "UDP P2P" ? "DirectP2p" : "RelayFallback",
          delivery_mode: meta.pathLabel === "UDP P2P" ? "P2pDatagramFec" : "RelayCancellableStream",
          rtt_ms: meta.rttMs ?? 6.0,
          fps: meta.fps,
          bitrate_kbps: meta.bitrateKbps,
          decode_ms: 1.9,
          packet_loss_pct: 0.0,
          fec_recoveries: 0,
          still_frames: 0,
        });
      }
    } catch (err) {
      setViewerError(err instanceof Error ? err.message : String(err));
    } finally {
      setConnectingHostId(null);
    }
  };

  return (
    <section className="@container flex flex-col gap-[16px]">
      <div className="flex flex-wrap items-center justify-between gap-[10px]">
        <div>
          <h1 className="text-ad-fg m-0 text-[20px] leading-[1.25] font-semibold tracking-[-0.02em]">
            工作台
          </h1>
          <p className="text-ad-muted mt-[2px] mb-0 text-[12px]">
            {remote
              ? "结束后台远控后，可连接其他设备或删除当前设备。"
              : "选中设备查看配置、遥测和 Agent，点击「全屏远控」开始连接。"}
          </p>
        </div>

        <div className="flex items-center gap-[8px]">
          {bridge.probeHosts ? (
            <Button
              size="md"
              variant="secondary"
              isPending={probing}
              onPress={() => void handleProbeAll()}
            >
              <ArrowsClockwise size={15} weight="regular" />
              探测在线
            </Button>
          ) : null}
          <Button size="md" variant="secondary" onPress={onOpenPairModal}>
            <Plus size={16} weight="regular" />
            添加设备
          </Button>
        </div>
      </div>

      {viewerError ? (
        <Card className="border-ad-danger/40 bg-ad-danger-soft/30 flex-row items-center justify-between gap-[10px] rounded-[12px] border px-[14px] py-[10px]">
          <div className="flex min-w-0 items-center gap-[8px]">
            <WarningCircle size={16} weight="regular" className="text-ad-danger shrink-0" />
            <span className="text-ad-fg truncate text-[12px]">{viewerError}</span>
          </div>
          <Button size="sm" variant="ghost" onPress={() => setViewerError(null)}>
            知道了
          </Button>
        </Card>
      ) : null}

      {/* Balanced 2-Column Live Preview Cards Grid (or Clean HeroUI EmptyState) */}
      {savedHosts.length === 0 ? (
        <Card className="border-ad-border rounded-[16px] border px-[20px] py-[42px]">
          <EmptyState className="flex flex-col items-center justify-center gap-[12px] text-center">
            <div className="bg-ad-accent-soft text-ad-accent flex h-[44px] w-[44px] items-center justify-center rounded-[12px]">
              <DesktopTower size={22} weight="regular" />
            </div>
            <div>
              <div className="text-ad-fg text-[15px] font-semibold">尚未添加受控设备</div>
              <p className="text-ad-muted mt-[4px] mb-0 max-w-[420px] text-[12.5px]">
                扫码或输入节点 ID
                添加首台设备；如需立即体验双列画面预览、右侧单机配置与全屏远控，可加载演示节点。
              </p>
            </div>
            <div className="flex flex-wrap items-center justify-center gap-[8px]">
              <Button size="md" variant="primary" onPress={onOpenPairModal}>
                <Plus size={16} weight="regular" />
                扫码 / 添加设备
              </Button>
              <Button
                size="md"
                variant="secondary"
                onPress={() => {
                  const demos = createDemoSavedHosts();
                  for (const h of demos) upsertSavedHost(h);
                  if (demos[0]) setSelectedHostId(demos[0].id);
                }}
              >
                <Sparkle size={15} weight="regular" />
                载入演示节点体验
              </Button>
            </div>
          </EmptyState>
        </Card>
      ) : (
        <div className="grid grid-cols-1 gap-[12px] @min-[660px]:grid-cols-2">
          {savedHosts.map((host) => {
            const meta = getHostPreviewMeta(host, agentHub, hostProbes);
            const isSelected = host.id === activeHostId;
            const hasOv = hasAnyHostOverride(host.viewer_overrides);
            const peer = agentHub.remote_peers.find((p) => p.endpoint_id === host.id);
            const agentCount = peer?.agents.length ?? 0;
            const canResume = remote?.hostId === host.id;
            const canConnect =
              !ending &&
              !connectingHostId &&
              (remote ? canResume : meta.online || isTauriRuntime());
            const isConnecting = connectingHostId === host.id;

            return (
              <Card
                key={host.id}
                className={`gap-[10px] rounded-[16px] border p-[14px] transition-all ${
                  isSelected
                    ? "border-ad-accent shadow-[0_0_0_2px_var(--ad-accent-soft)]"
                    : "border-ad-border hover:border-ad-accent/45"
                } ${meta.online ? "" : "opacity-85"}`}
              >
                {/* HeroUI Ghost Button wrapping Card Selection & Live 16:9.5 Preview */}
                <Button
                  variant="ghost"
                  fullWidth
                  onPress={() => setSelectedHostId(host.id)}
                  onDoubleClick={() => {
                    if (canConnect) void handleEnterRemote(host.id);
                  }}
                  className="h-auto flex-col items-stretch justify-start gap-[10px] rounded-[10px] p-0 text-left font-normal whitespace-normal hover:bg-transparent active:scale-100"
                >
                  <div className="flex w-full items-center justify-between gap-[8px]">
                    <div className="flex min-w-0 items-center gap-[8px]">
                      <span
                        className={
                          meta.online
                            ? "bg-ad-success h-[7px] w-[7px] shrink-0 rounded-full shadow-[0_0_8px_rgba(52,211,153,0.65)]"
                            : "bg-ad-meta h-[7px] w-[7px] shrink-0 rounded-full"
                        }
                      />
                      <div className="min-w-0">
                        <div className="text-ad-fg truncate text-[13.5px] font-semibold">
                          {host.label}
                        </div>
                        <div className="text-ad-muted truncate text-[11px]">
                          {host.last_os || "Desktop"}
                        </div>
                      </div>
                    </div>
                    <Chip
                      size="sm"
                      variant="soft"
                      color={meta.online ? "success" : "default"}
                      className="tabular-telemetry"
                    >
                      {meta.online && meta.rttMs !== null ? `${meta.rttMs.toFixed(1)} ms` : "待机"}
                    </Chip>
                  </div>

                  <div className="w-full">
                    <HostScreenPreview meta={meta} osLabel={host.last_os} />
                  </div>
                </Button>

                {/* Card Action Footer */}
                <Card.Footer className="flex-wrap justify-between gap-[8px] pt-[2px]">
                  <div className="flex min-w-0 items-center gap-[6px]">
                    <Chip size="sm" variant="soft" color={isSelected ? "accent" : "default"}>
                      {isSelected ? "右侧配置中" : hasOv ? "单机覆写" : "默认配置"}
                    </Chip>
                    <span className="tabular-telemetry text-ad-muted text-[10.5px]">
                      {agentCount} Agent
                    </span>
                  </div>

                  <div className="ml-auto flex flex-wrap justify-end gap-[8px]">
                    {canResume ? (
                      <Button
                        size="sm"
                        variant="danger-soft"
                        isPending={ending}
                        onPress={() => void handleEndRemote()}
                      >
                        <Power size={14} weight="regular" />
                        结束远控
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        variant="ghost"
                        className="text-ad-danger"
                        aria-label={`删除设备 ${host.label}（${host.id}）`}
                        isDisabled={!!connectingHostId}
                        onPress={() => setDeleteId(host.id)}
                      >
                        <Trash size={14} weight="regular" />
                        删除
                      </Button>
                    )}
                    <Button
                      size="sm"
                      variant={meta.online ? "primary" : "secondary"}
                      isDisabled={!canConnect}
                      isPending={isConnecting}
                      onPress={() => void handleEnterRemote(host.id)}
                    >
                      <Play size={13} weight="regular" />
                      {canResume
                        ? "继续远控"
                        : isConnecting
                          ? "连接中…"
                          : meta.online
                            ? "全屏远控"
                            : isTauriRuntime()
                              ? "尝试连接"
                              : "离线待机"}
                    </Button>
                  </div>
                </Card.Footer>
              </Card>
            );
          })}
        </div>
      )}
      {deleteHost ? (
        <AetherModal
          open
          title="删除设备？"
          onClose={() => setDeleteId(null)}
          footer={
            <>
              <Button variant="secondary" onPress={() => setDeleteId(null)}>
                取消
              </Button>
              <Button
                variant="danger"
                onPress={() => {
                  removeSavedHost(deleteHost.id);
                  setDeleteId(null);
                }}
              >
                确认删除
              </Button>
            </>
          }
        >
          <div className="min-w-0 break-all">
            <div className="text-ad-fg text-[13px] font-semibold">{deleteHost.label}</div>
            <div className="tabular-telemetry text-ad-muted text-[12px]">{deleteHost.id}</div>
          </div>
          <p className="text-ad-fg m-0 text-[13px] leading-[1.48]">
            将从本机删除这台设备及其专属覆写设置。远端设备和已有授权不受影响。
          </p>
        </AetherModal>
      ) : null}
    </section>
  );
}
