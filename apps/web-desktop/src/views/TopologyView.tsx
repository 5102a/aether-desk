import { type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { Button, Card, Chip, Tabs } from "@heroui/react";
import { Desktop, DeviceMobile, Laptop, Monitor, Robot } from "@phosphor-icons/react";
import { useState } from "react";
import { getHostPreviewMeta } from "../bridge/desktop-bridge";
import { BrandLogo } from "../components/BrandLogo";

interface TopologyViewProps {
  bridge: RuntimeBridge;
}

type TopoFilter = "all" | "online" | "agent";

const NODE_LAYOUT = [
  { nx: 20, ny: 24, cx: 34, cy: 26, lx: 34, ly: 34 },
  { nx: 80, ny: 24, cx: 66, cy: 26, lx: 66, ly: 34 },
  { nx: 20, ny: 76, cx: 34, cy: 74, lx: 34, ly: 66 },
  { nx: 80, ny: 76, cx: 66, cy: 74, lx: 66, ly: 66 },
] as const;

/**
 * Upgraded Zero-Trust Multi-Device Routing Topology View (Final Edition, 100% HeroUI v3):
 * - Center glowing local gateway + smooth SVG Quadratic Bezier curves + protocol/RTT edge labels.
 * - Clicking any HeroUI node card highlights its path and updates the right 3-Tab DeviceInspector.
 */
export function TopologyView({ bridge }: TopologyViewProps) {
  const savedHosts = useAetherStore((s) => s.config.saved_hosts);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const setSelectedHostId = useAetherStore((s) => s.setSelectedHostId);
  const setActiveViewer = useAetherStore((s) => s.setActiveViewer);
  const remote = useAetherStore((s) => s.suspendedSessions.find((item) => item.kind === "remote"));
  const [connecting, setConnecting] = useState(false);
  const [error, setError] = useState("");
  const agentHub = useAetherStore((s) => s.agentHub);
  const hostProbes = useAetherStore((s) => s.hostProbes);
  const pendingApprovals = useAetherStore((s) => s.pendingApprovals);

  const [filter, setFilter] = useState<TopoFilter>("all");

  const activeHost = savedHosts.find((h) => h.id === selectedHostId) ?? savedHosts[0] ?? null;

  const visibleHosts = savedHosts.filter((host) => {
    const meta = getHostPreviewMeta(host, agentHub, hostProbes);
    const peer = agentHub.remote_peers.find((p) => p.endpoint_id === host.id);
    if (filter === "online") return meta.online;
    if (filter === "agent") return (peer?.agents.length ?? 0) > 0;
    return true;
  });

  const onlineCount = savedHosts.filter(
    (h) => getHostPreviewMeta(h, agentHub, hostProbes).online,
  ).length;

  const handleConnectSelected = async () => {
    if (!activeHost || connecting) return;
    if (remote) {
      useAetherStore.getState().resumeViewerSession(activeHost.id);
      return;
    }
    setConnecting(true);
    setError("");
    try {
      const session = await bridge.connectViewer(
        activeHost.id,
        activeHost.direct_addr,
        activeHost.viewer_overrides,
      );
      setActiveViewer(session);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setConnecting(false);
    }
  };

  const activeMeta = activeHost ? getHostPreviewMeta(activeHost, agentHub, hostProbes) : null;

  return (
    <section className="flex h-full flex-col gap-[14px]">
      <div className="flex flex-wrap items-center justify-between gap-[10px]">
        <div>
          <h1 className="text-ad-fg m-0 text-[20px] leading-[1.25] font-semibold tracking-[-0.02em]">
            节点路由拓扑
          </h1>
          <p className="text-ad-muted mt-[2px] mb-0 text-[12px]">
            实时展示跨局域网 / 公网加密链路与 Agent 归属 · 点选节点联动右侧配置
          </p>
        </div>

        {/* Official HeroUI v3 Tabs for Topology Filter */}
        <Tabs selectedKey={filter} onSelectionChange={(k) => setFilter(String(k) as TopoFilter)}>
          <Tabs.ListContainer>
            <Tabs.List aria-label="拓扑筛选">
              <Tabs.Tab id="all" className="h-[28px] px-[10px] text-[12px]">
                全部 ({savedHosts.length})
                <Tabs.Indicator />
              </Tabs.Tab>
              <Tabs.Tab id="online" className="h-[28px] px-[10px] text-[12px]">
                在线 ({onlineCount})
                <Tabs.Indicator />
              </Tabs.Tab>
              <Tabs.Tab id="agent" className="h-[28px] px-[10px] text-[12px]">
                含 Agent
                <Tabs.Indicator />
              </Tabs.Tab>
            </Tabs.List>
          </Tabs.ListContainer>
        </Tabs>
      </div>

      {/* Organic Bezier Topology Canvas — HeroUI Card */}
      <Card className="border-ad-border relative min-h-[380px] flex-1 overflow-hidden rounded-[16px] border p-0">
        {/* Protocol Legend */}
        <div className="border-ad-border-soft bg-ad-chrome text-ad-muted absolute top-[12px] left-[12px] z-10 flex items-center gap-[12px] rounded-full border px-[10px] py-[4px] text-[10.5px]">
          <span className="flex items-center gap-[5px]">
            <span className="inline-block h-[2px] w-[12px] bg-emerald-400" />
            UDP P2P 直连
          </span>
          <span className="flex items-center gap-[5px]">
            <span className="inline-block w-[12px] border-t-2 border-dashed border-sky-400" />
            QUIC 中继
          </span>
          <span className="flex items-center gap-[5px]">
            <span className="inline-block w-[12px] border-t border-dotted border-slate-500" />
            待机
          </span>
        </div>

        {/* SVG Bezier Curves */}
        <svg
          viewBox="0 0 100 100"
          preserveAspectRatio="none"
          className="pointer-events-none absolute inset-0 h-full w-full"
          aria-hidden="true"
        >
          <defs>
            <radialGradient id="adTopoHubGlow" cx="50%" cy="50%" r="50%">
              <stop offset="0%" stopColor="#38BDF8" stopOpacity="0.22" />
              <stop offset="100%" stopColor="#38BDF8" stopOpacity="0" />
            </radialGradient>
          </defs>
          <circle cx="50" cy="50" r="18" fill="url(#adTopoHubGlow)" />
          <circle
            cx="50"
            cy="50"
            r="24"
            fill="none"
            stroke="rgba(148,163,184,0.14)"
            strokeWidth="0.35"
            strokeDasharray="1.2 1.2"
          />
          {visibleHosts.slice(0, 4).map((host, idx) => {
            const pos = NODE_LAYOUT[idx];
            if (!pos) return null;
            const meta = getHostPreviewMeta(host, agentHub, hostProbes);
            const isSel = host.id === activeHost?.id;
            const stroke = !meta.online
              ? "rgba(100,116,139,0.42)"
              : meta.pathLabel === "UDP P2P"
                ? isSel
                  ? "#34D399"
                  : "rgba(52,211,153,0.62)"
                : isSel
                  ? "#38BDF8"
                  : "rgba(56,189,248,0.58)";
            const dash = !meta.online
              ? "1 1.4"
              : meta.pathLabel === "UDP P2P"
                ? undefined
                : "2.2 1.2";
            return (
              <path
                key={host.id}
                d={`M 50 50 Q ${pos.cx} ${pos.cy} ${pos.nx} ${pos.ny}`}
                fill="none"
                stroke={stroke}
                strokeWidth={isSel ? 0.95 : 0.6}
                strokeDasharray={dash}
              />
            );
          })}
        </svg>

        {/* Edge Protocol + RTT Chips */}
        {visibleHosts.slice(0, 4).map((host, idx) => {
          const pos = NODE_LAYOUT[idx];
          if (!pos) return null;
          const meta = getHostPreviewMeta(host, agentHub, hostProbes);
          return (
            <div
              key={`${host.id}-edge`}
              style={{
                // Leave space for the fixed-size gateway and node cards on small canvases.
                left: pos.nx < 50 ? `min(${pos.lx}%, 50% - 132px)` : `max(${pos.lx}%, 50% + 132px)`,
                top:
                  pos.ny < 50
                    ? `max(${pos.ly}%, ${pos.ny}% + 62px)`
                    : `min(${pos.ly}%, ${pos.ny}% - 62px)`,
              }}
              className="absolute z-10 -translate-x-1/2 -translate-y-1/2"
            >
              <Chip
                size="sm"
                variant="soft"
                color={
                  !meta.online ? "default" : meta.pathLabel === "UDP P2P" ? "success" : "accent"
                }
                className="tabular-telemetry bg-ad-surface-elevated whitespace-nowrap"
              >
                {meta.online && meta.rttMs !== null
                  ? `${meta.pathLabel === "UDP P2P" ? "P2P" : "Relay"} · ${meta.rttMs.toFixed(1)}ms`
                  : "待机"}
              </Chip>
            </div>
          );
        })}

        {/* Center Local Gateway Hub — HeroUI Card */}
        <Card className="border-ad-accent-border bg-ad-surface-elevated absolute top-1/2 left-1/2 z-10 min-w-[134px] -translate-x-1/2 -translate-y-1/2 items-center gap-[4px] rounded-[16px] border px-[14px] py-[10px]">
          <BrandLogo size={26} />
          <div className="text-ad-fg text-[12px] font-semibold">本机零信任网关</div>
          <div className="tabular-telemetry text-ad-muted text-[10px]">Noise_IK · E2EE</div>
        </Card>

        {/* Peer Node Interactive HeroUI Buttons */}
        {visibleHosts.slice(0, 4).map((host, idx) => {
          const pos = NODE_LAYOUT[idx];
          if (!pos) return null;
          const meta = getHostPreviewMeta(host, agentHub, hostProbes);
          const isSel = host.id === activeHost?.id;
          const peer = agentHub.remote_peers.find((p) => p.endpoint_id === host.id);
          const hasPending = pendingApprovals.some(
            (a) =>
              a.status === "pending" &&
              (a.source_device_name === host.label || a.target_device_name === host.label),
          );
          const NodeIcon = host.last_os.toLowerCase().includes("android")
            ? DeviceMobile
            : host.last_os.toLowerCase().includes("mac") ||
                host.last_os.toLowerCase().includes("win")
              ? Laptop
              : Desktop;

          return (
            <Button
              key={host.id}
              variant="outline"
              onPress={() => setSelectedHostId(host.id)}
              style={{ left: `${pos.nx}%`, top: `${pos.ny}%` }}
              className={`absolute z-20 h-auto w-[178px] -translate-x-1/2 -translate-y-1/2 flex-col items-stretch gap-[4px] rounded-[13px] border p-[10px] text-left font-normal whitespace-normal ${
                isSel
                  ? "border-ad-accent bg-ad-surface-elevated shadow-[0_0_0_3px_var(--ad-accent-soft),var(--elev-raised)]"
                  : "border-ad-border bg-ad-surface-elevated hover:border-ad-accent/50 shadow-[var(--elev-raised)]"
              }`}
            >
              <div className="flex items-center justify-between gap-[6px]">
                <span className="flex min-w-0 items-center gap-[5px]">
                  <span
                    className={
                      meta.online
                        ? "bg-ad-success h-[6px] w-[6px] shrink-0 rounded-full"
                        : "bg-ad-meta h-[6px] w-[6px] shrink-0 rounded-full"
                    }
                  />
                  <span className="text-ad-fg truncate text-[12px] font-semibold">
                    {host.label}
                  </span>
                </span>
                {hasPending ? (
                  <Chip size="sm" variant="soft" color="warning">
                    待审
                  </Chip>
                ) : (
                  <NodeIcon size={13} weight="regular" className="text-ad-muted shrink-0" />
                )}
              </div>
              <div className="text-ad-muted truncate text-[10.5px]">{host.last_os}</div>
              <div className="mt-[2px] flex items-center justify-between text-[10px]">
                <span className="text-ad-ai tabular-telemetry inline-flex items-center gap-[4px]">
                  <Robot size={11} weight="regular" />
                  {peer?.agents.length ?? 0} Agent
                </span>
                <span
                  className={
                    meta.online
                      ? "text-ad-success tabular-telemetry"
                      : "text-ad-meta tabular-telemetry"
                  }
                >
                  {meta.online ? meta.codecLabel.split(" ")[0] : "离线"}
                </span>
              </div>
            </Button>
          );
        })}
      </Card>

      {error ? (
        <div role="alert" className="text-ad-danger text-[12px] [overflow-wrap:anywhere]">
          {error}
        </div>
      ) : null}
      {/* Selected Topology Node Quick Action Strip — HeroUI Card + Button */}
      {activeHost && activeMeta ? (
        <Card className="border-ad-border flex-row flex-wrap items-center justify-between gap-[10px] rounded-[14px] border px-[14px] py-[10px]">
          <div className="flex min-w-0 flex-1 items-center gap-[10px]">
            <span
              className={
                activeMeta.online
                  ? "bg-ad-success h-[8px] w-[8px] rounded-full"
                  : "bg-ad-meta h-[8px] w-[8px] rounded-full"
              }
            />
            <div className="min-w-0">
              <div
                className="text-ad-fg truncate text-[13px] font-semibold"
                title={activeHost.label}
              >
                {activeHost.label}
              </div>
              <div className="tabular-telemetry text-ad-muted truncate text-[11px]">
                {activeMeta.displays.length} 屏幕 · {activeMeta.pathLabel} · {activeMeta.codecLabel}
              </div>
            </div>
          </div>

          <Button
            size="md"
            variant="primary"
            isPending={connecting}
            isDisabled={
              connecting || (remote ? remote.hostId !== activeHost.id : !activeMeta.online)
            }
            onPress={() => void handleConnectSelected()}
          >
            <Monitor size={15} weight="regular" />
            {remote
              ? remote.hostId === activeHost.id
                ? "继续远控"
                : "请先结束已有会话"
              : activeMeta.online
                ? "全屏远控此节点"
                : "设备离线"}
          </Button>
        </Card>
      ) : null}
    </section>
  );
}
