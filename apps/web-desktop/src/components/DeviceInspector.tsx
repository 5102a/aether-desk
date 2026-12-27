import type { QualityPreset } from "@aetherdesk/contracts";
import {
  compactEndpointId,
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  type InspectorTab,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import { formatBitrateKbps, TOOL_APPROVAL_RISK_META } from "@aetherdesk/ui-shared";
import {
  Button,
  Card,
  Chip,
  EmptyState,
  Separator,
  Switch,
  Tabs,
  ToggleButton,
  ToggleButtonGroup,
} from "@heroui/react";
import {
  ArrowsClockwise,
  CheckCircle,
  Faders,
  Monitor,
  Robot,
  ShieldCheck,
  Sparkle,
} from "@phosphor-icons/react";
import { isTauriRuntime, useHostPreview } from "../bridge/desktop-bridge";

import { requestPairing, usePairing, waiting } from "../bridge/pairing";

interface DeviceInspectorProps {
  onOpenSafetyOrb: () => void;
  onQuickDispatchHostAgent: (agentId: string, hostId: string) => void;
}

const QUALITY_OPTIONS: ReadonlyArray<{ id: QualityPreset; label: string }> = [
  { id: "Smooth", label: "流畅" },
  { id: "CodingSharp", label: "锐利" },
  { id: "BandwidthSaver", label: "省流" },
];

function mapRiskChipColor(tone: string): "default" | "accent" | "success" | "warning" | "danger" {
  if (tone === "danger") return "danger";
  if (tone === "warn") return "warning";
  if (tone === "success") return "success";
  if (tone === "accent" || tone === "ai") return "accent";
  return "default";
}

/**
 * Right 252px Context-Scoped 3-Tab Device Inspector (`覆写` · `遥测` · `Agent`) — 100% HeroUI v3.
 * Strictly rendered ONLY on `workbench` & `topology` where a remote device is selected.
 */
export function DeviceInspector({
  onOpenSafetyOrb,
  onQuickDispatchHostAgent,
}: DeviceInspectorProps) {
  const config = useAetherStore((s) => s.config);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const inspectorTab = useAetherStore((s) => s.pcInspectorTab);
  const setInspectorTab = useAetherStore((s) => s.setPcInspectorTab);
  const activeDisplayIndex = useAetherStore((s) => s.activeDisplayIndex);
  const immersiveMinimalDot = useAetherStore((s) => s.immersiveMinimalDot);
  const setImmersiveMinimalDot = useAetherStore((s) => s.setImmersiveMinimalDot);
  const setShowLiveStatsOverlay = useAetherStore((s) => s.setShowLiveStatsOverlay);
  const updateHostViewerOverrides = useAetherStore((s) => s.updateHostViewerOverrides);
  const clearHostViewerOverrides = useAetherStore((s) => s.clearHostViewerOverrides);
  const agentHub = useAetherStore((s) => s.agentHub);
  const previewFor = useHostPreview();
  const pendingApprovals = useAetherStore((s) => s.pendingApprovals);
  const resolveToolApproval = useAetherStore((s) => s.resolveToolApproval);

  const host =
    config.saved_hosts.find((h) => h.id === selectedHostId) ?? config.saved_hosts[0] ?? null;

  const phase = usePairing((s) => (host ? s[host.id] : undefined));
  const viewing = useAetherStore((s) => !!s.activeViewer);
  if (!host) {
    return (
      <aside className="border-ad-border bg-ad-chrome flex w-[252px] shrink-0 flex-col items-center justify-center border-l p-[14px]">
        <EmptyState className="text-ad-muted text-center text-[12px]">
          请选择一台设备以查看单机配置与状态
        </EmptyState>
      </aside>
    );
  }

  const meta = previewFor(host);
  const effective = resolveEffectiveViewerSettings(
    extractDefaultViewerSettings(config),
    host.viewer_overrides,
  );
  const hasOverride = hasAnyHostOverride(host.viewer_overrides);
  const peer = agentHub.remote_peers.find((p) => p.endpoint_id === host.id);
  const peerAgents = peer?.agents ?? [];
  const hostPendingApprovals = pendingApprovals.filter(
    (a) =>
      a.status === "pending" &&
      (a.source_device_name === host.label || a.target_device_name === host.label),
  );
  const firstPendingApproval = hostPendingApprovals[0];
  const allPendingCount = pendingApprovals.filter((a) => a.status === "pending").length;

  return (
    <aside
      aria-label="当前设备配置检查器"
      className="border-ad-border bg-ad-chrome flex w-[252px] shrink-0 flex-col gap-[10px] border-l p-[12px]"
    >
      {/* Selected Host Identity */}
      <div className="flex items-center justify-between gap-[8px]">
        <div className="min-w-0">
          <div className="text-ad-fg truncate text-[13px] font-semibold">{host.label}</div>
          <div className="tabular-telemetry text-ad-muted text-[10.5px]">
            {compactEndpointId(host.id)}
          </div>
        </div>
        <span
          className={
            meta.online
              ? "bg-ad-success h-[7px] w-[7px] shrink-0 rounded-full shadow-[0_0_8px_rgba(52,211,153,0.7)]"
              : "bg-ad-meta h-[7px] w-[7px] shrink-0 rounded-full"
          }
        />
      </div>

      {isTauriRuntime() && !viewing && (meta.online || phase === "accepted") && (
        <details className="text-ad-muted text-[12px]">
          <summary className="cursor-pointer">设备 ID 与配对</summary>
          <code className="tabular-telemetry my-[8px] block break-all select-text">{host.id}</code>
          <p>旧配对缺少文件或终端权限时，请对方在本机确认更新。</p>
          <Button
            size="sm"
            variant="secondary"
            isDisabled={waiting(phase)}
            onPress={() => void requestPairing(host.id)}
          >
            {waiting(phase) ? "等待对方确认" : "重新申请配对"}
          </Button>
        </details>
      )}

      {/* 3-Tab Segmented Switcher — Official HeroUI v3 Tabs */}
      <Tabs
        selectedKey={inspectorTab}
        onSelectionChange={(k) => setInspectorTab(String(k) as InspectorTab)}
        className="flex min-h-0 flex-1 flex-col"
      >
        <Tabs.ListContainer>
          <Tabs.List aria-label="设备检查器切换">
            <Tabs.Tab id="overrides" className="h-[28px] px-[6px] text-[11.5px]">
              覆写
              <Tabs.Indicator />
            </Tabs.Tab>
            <Tabs.Tab id="telemetry" className="h-[28px] px-[6px] text-[11.5px]">
              遥测
              <Tabs.Indicator />
            </Tabs.Tab>
            <Tabs.Tab id="agent" className="h-[28px] px-[6px] text-[11.5px]">
              {allPendingCount > 0 ? `Agent(${allPendingCount})` : "Agent"}
              <Tabs.Indicator />
            </Tabs.Tab>
          </Tabs.List>
        </Tabs.ListContainer>

        {/* Tab Body */}
        <Tabs.Panel
          id="overrides"
          className="aether-scroll mt-[10px] min-h-0 flex-1 overflow-y-auto p-0 pr-[2px]"
        >
          <div className="flex flex-col gap-[10px] text-[12px]">
            <div className="flex items-center justify-between gap-[6px]">
              <Chip size="sm" variant="soft" color={hasOverride ? "accent" : "default"}>
                <Faders size={11} weight="regular" />
                <Chip.Label>{hasOverride ? "单机覆写生效中" : "沿用被控默认"}</Chip.Label>
              </Chip>
              {hasOverride ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onPress={() => clearHostViewerOverrides(host.id)}
                  className="text-ad-muted h-[24px] gap-[3px] px-[6px] text-[11px]"
                >
                  <ArrowsClockwise size={11} weight="regular" />
                  重置
                </Button>
              ) : null}
            </div>

            <p className="text-ad-muted m-0 text-[11px] leading-[1.45]">
              调整仅保存在控制端此设备的专属覆盖记录，绝不篡改被控端原始配置。
            </p>

            <Separator />

            <div className="flex items-center justify-between">
              <span className="text-ad-fg-2">防窥黑屏</span>
              <Switch
                isSelected={effective.privacy_screen}
                onChange={(v) => updateHostViewerOverrides(host.id, { privacy_screen: v })}
                aria-label="防窥黑屏"
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>

            <div className="flex items-center justify-between">
              <span className="text-ad-fg-2">只读观察模式</span>
              <Switch
                isSelected={effective.view_only}
                onChange={(v) => updateHostViewerOverrides(host.id, { view_only: v })}
                aria-label="只读观察模式"
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>

            <div className="flex items-center justify-between">
              <span className="text-ad-fg-2">远端音频回传</span>
              <Switch
                isSelected={effective.enable_audio}
                onChange={(v) => updateHostViewerOverrides(host.id, { enable_audio: v })}
                aria-label="远端音频回传"
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>

            <div className="flex items-center justify-between">
              <span className="text-ad-fg-2">双向剪贴板</span>
              <Switch
                isSelected={effective.enable_clipboard_sync}
                onChange={(v) => updateHostViewerOverrides(host.id, { enable_clipboard_sync: v })}
                aria-label="双向剪贴板"
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>

            <Separator />

            <div className="flex flex-col gap-[6px]">
              <span className="text-ad-muted text-[11px]">画质编码策略</span>
              <ToggleButtonGroup
                fullWidth
                size="sm"
                selectionMode="single"
                disallowEmptySelection
                selectedKeys={new Set([effective.quality_preset])}
                onSelectionChange={(keys) => {
                  const q = Array.from(keys)[0] as QualityPreset | undefined;
                  if (q) updateHostViewerOverrides(host.id, { quality_preset: q });
                }}
              >
                {QUALITY_OPTIONS.map((q) => (
                  <ToggleButton key={q.id} id={q.id} className="h-[28px] px-[6px] text-[11.5px]">
                    {q.label}
                  </ToggleButton>
                ))}
              </ToggleButtonGroup>
            </div>

            <div className="flex flex-col gap-[6px]">
              <span className="text-ad-muted text-[11px]">全屏远控顶栏形态</span>
              <ToggleButtonGroup
                fullWidth
                size="sm"
                selectionMode="single"
                disallowEmptySelection
                selectedKeys={new Set([immersiveMinimalDot ? "dot" : "bar"])}
                onSelectionChange={(keys) => {
                  const k = Array.from(keys)[0];
                  if (k === "dot" || k === "bar") setImmersiveMinimalDot(k === "dot");
                }}
              >
                <ToggleButton id="bar" className="h-[28px] px-[6px] text-[11.5px]">
                  顶栏切屏
                </ToggleButton>
                <ToggleButton id="dot" className="h-[28px] px-[6px] text-[11.5px]">
                  极简微点
                </ToggleButton>
              </ToggleButtonGroup>
            </div>
          </div>
        </Tabs.Panel>

        <Tabs.Panel
          id="telemetry"
          className="aether-scroll mt-[10px] min-h-0 flex-1 overflow-y-auto p-0 pr-[2px]"
        >
          <div className="flex flex-col gap-[10px] text-[11.5px]">
            <Card className="surface-always-dark tabular-telemetry gap-[5px] rounded-[12px] border border-white/12 p-[11px] text-[11px]">
              <div className="flex justify-between">
                <span className="text-slate-400">状态</span>
                <span>{meta.status}</span>
              </div>
              {!meta.connected && <span className="truncate">{meta.previewLine2}</span>}
              {meta.pathLabel && (
                <div className="flex justify-between">
                  <span className="text-slate-400">{meta.connected ? "会话路径" : "探测路径"}</span>
                  <span>{meta.pathLabel}</span>
                </div>
              )}
              {meta.rttMs != null && (
                <div className="flex justify-between">
                  <span className="text-slate-400">RTT</span>
                  <span>{meta.rttMs.toFixed(1)} ms</span>
                </div>
              )}
              {meta.connected && (
                <>
                  <div className="flex justify-between">
                    <span className="text-slate-400">视频编码</span>
                    <span>{meta.codecLabel}</span>
                  </div>
                  {meta.fps == null ? (
                    <span>等待会话遥测</span>
                  ) : (
                    <div className="flex justify-between">
                      <span className="text-slate-400">帧率</span>
                      <span>{Math.round(meta.fps)} fps</span>
                    </div>
                  )}
                  {meta.bitrateKbps != null && (
                    <div className="flex justify-between">
                      <span className="text-slate-400">码率</span>
                      <span>{formatBitrateKbps(meta.bitrateKbps)}</span>
                    </div>
                  )}
                </>
              )}
            </Card>

            <div className="flex items-center justify-between">
              <span className="text-ad-fg-2">远控右下角 8 行遥测卡</span>
              <Switch
                isSelected={config.show_live_stats_overlay}
                onChange={setShowLiveStatsOverlay}
                aria-label="显示右下角遥测卡"
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>

            <Separator />

            {meta.displays.length > 0 && (
              <div className="flex flex-col gap-[6px]">
                <span className="text-ad-muted text-[11px]">会话屏幕 ({meta.displays.length})</span>
                {meta.displays.map((label, idx) => (
                  <span key={label} className="flex items-center gap-[6px]">
                    <Monitor size={13} weight="regular" />
                    <span className="truncate">
                      {label}
                      {activeDisplayIndex === idx ? " · 当前" : ""}
                    </span>
                  </span>
                ))}
              </div>
            )}

            <Button size="sm" variant="secondary" fullWidth onPress={onOpenSafetyOrb}>
              <ShieldCheck size={14} weight="regular" />
              演示 46pt 被控安全浮窗
            </Button>
          </div>
        </Tabs.Panel>

        <Tabs.Panel
          id="agent"
          className="aether-scroll mt-[10px] min-h-0 flex-1 overflow-y-auto p-0 pr-[2px]"
        >
          <div className="flex flex-col gap-[10px] text-[11.5px]">
            <div className="flex items-center justify-between">
              <span className="text-ad-muted text-[11px]">此节点运行中的 Agent</span>
              <Chip size="sm" variant="soft" color="accent">
                {peerAgents.length} 个
              </Chip>
            </div>

            {peerAgents.length > 0 ? (
              peerAgents.map((agent) => (
                <Card
                  key={agent.id}
                  className="border-ad-border flex-row items-center justify-between rounded-[10px] border p-[9px]"
                >
                  <div className="flex min-w-0 items-center gap-[7px]">
                    <Robot size={15} weight="regular" className="text-ad-ai shrink-0" />
                    <div className="min-w-0">
                      <div className="text-ad-fg truncate text-[12px] font-semibold">
                        {agent.name}
                      </div>
                      <div className="text-ad-muted truncate text-[10.5px]">
                        {agent.skills.slice(0, 3).join(" · ")}
                      </div>
                    </div>
                  </div>
                  <span className="bg-ad-success h-[6px] w-[6px] shrink-0 rounded-full" />
                </Card>
              ))
            ) : (
              <Card variant="secondary" className="rounded-[10px] p-[10px]">
                <EmptyState className="text-ad-muted p-0 text-[11px]">
                  此节点暂未发现对外暴露的 A2A Agent
                </EmptyState>
              </Card>
            )}

            {firstPendingApproval ? (
              <Card className="border-ad-warn/40 bg-ad-warn-soft/50 gap-[8px] rounded-[12px] border p-[10px]">
                <div className="flex items-center justify-between gap-[4px]">
                  <Chip
                    size="sm"
                    variant="soft"
                    color={mapRiskChipColor(
                      TOOL_APPROVAL_RISK_META[firstPendingApproval.risk].tone,
                    )}
                  >
                    待审 · {TOOL_APPROVAL_RISK_META[firstPendingApproval.risk].labelZh}
                  </Chip>
                </div>
                <div className="text-ad-fg text-[11.5px] font-medium">
                  {firstPendingApproval.title}
                </div>
                <div className="flex gap-[6px]">
                  <Button
                    size="sm"
                    variant="danger-soft"
                    fullWidth
                    onPress={() => resolveToolApproval(firstPendingApproval.request_id, "denied")}
                  >
                    拒绝
                  </Button>
                  <Button
                    size="sm"
                    variant="primary"
                    fullWidth
                    onPress={() => resolveToolApproval(firstPendingApproval.request_id, "approved")}
                  >
                    放行
                  </Button>
                </div>
              </Card>
            ) : (
              <Card className="border-ad-border flex-row items-center gap-[6px] rounded-[10px] border p-[9px]">
                <CheckCircle size={14} weight="regular" className="text-ad-success shrink-0" />
                <span className="text-ad-muted text-[11px]">此节点无待审批高危操作</span>
              </Card>
            )}

            <Button
              size="sm"
              variant="primary"
              fullWidth
              isDisabled={!meta.online}
              onPress={() => onQuickDispatchHostAgent(peerAgents[0]?.id ?? "codex", host.id)}
            >
              <Sparkle size={14} weight="regular" className="shrink-0" />向{" "}
              <span className="min-w-0 truncate" title={host.label}>
                {host.label}
              </span>{" "}
              派发任务
            </Button>
          </div>
        </Tabs.Panel>
      </Tabs>
    </aside>
  );
}
