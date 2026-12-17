import { type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { A2A_TASK_STATE_META, TOOL_APPROVAL_RISK_META } from "@aetherdesk/ui-shared";
import {
  Button,
  Card,
  Chip,
  EmptyState,
  Input,
  ListBox,
  Select,
  ToggleButton,
  ToggleButtonGroup,
} from "@heroui/react";
import {
  ArrowsClockwise,
  Check,
  CheckCircle,
  Copy,
  PaperPlaneTilt,
  Robot,
  ShieldWarning,
  X,
} from "@phosphor-icons/react";
import { useState } from "react";

interface AgentHubViewProps {
  bridge: RuntimeBridge;
}

function mapChipColor(tone: string): "default" | "accent" | "success" | "warning" | "danger" {
  if (tone === "danger") return "danger";
  if (tone === "warn") return "warning";
  if (tone === "success") return "success";
  if (tone === "accent" || tone === "ai") return "accent";
  return "default";
}

/**
 * Full-Width AI-Native A2A Agent Collaboration Hub (Final Edition, 100% HeroUI v3).
 * Strictly NO single-device right Inspector on this page so live streams & HITL approvals breathe naturally.
 */
export function AgentHubView({ bridge }: AgentHubViewProps) {
  const agentHub = useAetherStore((s) => s.agentHub);
  const setAgentHubSnapshot = useAetherStore((s) => s.setAgentHubSnapshot);
  const taskStreamOutputs = useAetherStore((s) => s.taskStreamOutputs);
  const appendTaskStreamDelta = useAetherStore((s) => s.appendTaskStreamDelta);
  const pendingApprovals = useAetherStore((s) => s.pendingApprovals);
  const resolveToolApproval = useAetherStore((s) => s.resolveToolApproval);

  const [selectedAgentId, setSelectedAgentId] = useState(agentHub.local_agents[0]?.id ?? "codex");
  const [targetPeerId, setTargetPeerId] = useState<string>("");
  const [prompt, setPrompt] = useState("");
  const [discovering, setDiscovering] = useState(false);
  const [copiedGw, setCopiedGw] = useState(false);

  const pendingOnly = pendingApprovals.filter((a) => a.status === "pending");

  const handleDiscover = async () => {
    setDiscovering(true);
    try {
      const snap = await bridge.discoverAgents();
      setAgentHubSnapshot(snap);
    } finally {
      setDiscovering(false);
    }
  };

  const handleDispatch = async () => {
    const trimmed = prompt.trim();
    if (!trimmed) return;
    const tempId = `a2a-${Date.now()}`;
    setPrompt("");
    await bridge.dispatchAgentTask(
      {
        agentId: selectedAgentId,
        targetPeerId: targetPeerId || null,
        prompt: trimmed,
      },
      (delta) => appendTaskStreamDelta(tempId, delta),
    );
  };

  const handleCopyGateway = async () => {
    if (!agentHub.gateway_url) return;
    try {
      await navigator.clipboard.writeText(agentHub.gateway_url);
      setCopiedGw(true);
      setTimeout(() => setCopiedGw(false), 1600);
    } catch {
      setCopiedGw(true);
    }
  };

  const streamEntries = Object.entries(taskStreamOutputs).reverse();

  return (
    <section className="mx-auto flex max-w-[1160px] flex-col gap-[16px]">
      <div className="flex flex-wrap items-center justify-between gap-[10px]">
        <div>
          <h1 className="text-ad-fg m-0 text-[20px] leading-[1.25] font-semibold tracking-[-0.02em]">
            AI-Native Agent 协作中心
          </h1>
          <p className="text-ad-muted mt-[2px] mb-0 text-[12px]">
            全宽视图 · 跨设备零信任 A2A 发现、流式任务编排与高危工具人工审批（HITL）
          </p>
        </div>

        <div className="flex items-center gap-[8px]">
          {agentHub.gateway_url ? (
            <Button size="sm" variant="secondary" onPress={() => void handleCopyGateway()}>
              {copiedGw ? (
                <Check size={14} weight="regular" />
              ) : (
                <Copy size={14} weight="regular" />
              )}
              <span className="tabular-telemetry text-[11.5px]">
                {copiedGw ? "已复制网关地址" : agentHub.gateway_url}
              </span>
            </Button>
          ) : null}

          <Button
            size="sm"
            variant="primary"
            isPending={discovering}
            onPress={() => void handleDiscover()}
          >
            <ArrowsClockwise size={14} weight="regular" />
            刷新全网节点
          </Button>
        </div>
      </div>

      {/* Gateway Status Bar — HeroUI Card + Chip */}
      <Card className="border-ad-border rounded-[14px] border p-[14px]">
        <div className="flex flex-wrap items-center justify-between gap-[10px]">
          <div className="flex flex-wrap items-center gap-[8px]">
            <Chip size="sm" variant="soft" color="success">
              运行中 · E2EE P2P
            </Chip>
            <span className="text-ad-fg text-[12.5px] font-medium">A2A Gateway v1</span>
            {agentHub.gateway_url ? (
              <Chip size="sm" variant="soft" color="default" className="tabular-telemetry">
                {agentHub.gateway_url}
              </Chip>
            ) : null}
          </div>
          <span className="tabular-telemetry text-ad-muted text-[11.5px]">
            {agentHub.remote_peers.filter((p) => p.online).length} 在线节点 ·{" "}
            {agentHub.local_agents.length} 本机 Agent
          </span>
        </div>
      </Card>

      {/* Full-Width Balanced 2-Column Agent Workspace */}
      <div className="grid grid-cols-1 items-start gap-[16px] xl:grid-cols-[1.2fr_0.8fr]">
        {/* Left: Task Dispatch + Streaming Collaboration + Discovered Peers */}
        <div className="flex flex-col gap-[14px]">
          <Card className="border-ad-border gap-[12px] rounded-[16px] border p-[18px]">
            <div className="flex items-center justify-between gap-[8px]">
              <span className="text-ad-fg flex items-center gap-[6px] text-[14px] font-semibold">
                <Robot size={17} weight="regular" className="text-ad-ai" />
                跨设备流式任务派发
              </span>
              <Chip size="sm" variant="soft" color="accent">
                {A2A_TASK_STATE_META.working.labelZh}通道就绪
              </Chip>
            </div>

            {/* Pure HeroUI v3 ToggleButtonGroup + Pure HeroUI v3 Select (matching sm/md alignment) */}
            <div className="flex flex-wrap items-center gap-[8px]">
              <ToggleButtonGroup
                size="sm"
                isDetached
                selectionMode="single"
                disallowEmptySelection
                selectedKeys={new Set([selectedAgentId])}
                onSelectionChange={(keys) => {
                  const id = Array.from(keys)[0];
                  if (id != null) setSelectedAgentId(String(id));
                }}
              >
                {agentHub.local_agents.map((ag) => (
                  <ToggleButton key={ag.id} id={ag.id}>
                    {ag.name}
                  </ToggleButton>
                ))}
              </ToggleButtonGroup>

              <Select
                aria-label="选择目标节点"
                variant="secondary"
                value={targetPeerId || "__local__"}
                onChange={(nextKey) =>
                  setTargetPeerId(nextKey === "__local__" || nextKey == null ? "" : String(nextKey))
                }
                className="w-[228px]"
              >
                <Select.Trigger className="h-8 min-h-8 items-center py-0 text-xs font-medium">
                  <Select.Value className="truncate text-xs" />
                  <Select.Indicator />
                </Select.Trigger>
                <Select.Popover>
                  <ListBox className="aether-scroll">
                    <ListBox.Item id="__local__" textValue="本机网关执行">
                      本机网关执行
                      <ListBox.ItemIndicator />
                    </ListBox.Item>
                    {agentHub.remote_peers
                      .filter((p) => p.online)
                      .map((p) => {
                        const label = `路由至 ${p.device_name} (${p.rtt_ms ?? "--"} ms)`;
                        return (
                          <ListBox.Item key={p.endpoint_id} id={p.endpoint_id} textValue={label}>
                            {label}
                            <ListBox.ItemIndicator />
                          </ListBox.Item>
                        );
                      })}
                  </ListBox>
                </Select.Popover>
              </Select>
            </div>

            <div className="flex items-center gap-[8px]">
              <Input
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void handleDispatch();
                }}
                placeholder="输入指令，例如：检查 Lab-4090 GPU 显存与在制编译任务…"
                className="flex-1"
              />
              <Button size="md" variant="primary" onPress={() => void handleDispatch()}>
                <PaperPlaneTilt size={15} weight="regular" />
                派发
              </Button>
            </div>

            {streamEntries.length > 0 ? (
              <div className="flex flex-col gap-[8px]">
                {streamEntries.slice(0, 3).map(([taskId, output]) => (
                  <Card
                    key={taskId}
                    className="surface-always-dark tabular-telemetry rounded-[10px] border border-white/10 p-[10px] text-[11px] whitespace-pre-wrap text-slate-200"
                  >
                    {output}
                  </Card>
                ))}
              </div>
            ) : null}
          </Card>

          {/* Discovered Remote Peer Agents */}
          <Card className="border-ad-border gap-[10px] rounded-[14px] border p-[14px]">
            <div className="flex items-center justify-between">
              <span className="text-ad-fg text-[13.5px] font-semibold">
                已发现跨设备 Agent 节点
              </span>
              <span className="tabular-telemetry text-ad-muted text-[11px]">
                {agentHub.remote_peers.length} 节点
              </span>
            </div>

            {agentHub.remote_peers.length === 0 ? (
              <EmptyState className="text-ad-muted py-[18px] text-center text-[12px]">
                暂未发现远端 Agent 节点，请点击右上角「刷新全网节点」探测。
              </EmptyState>
            ) : (
              <div className="grid grid-cols-1 gap-[10px] md:grid-cols-2">
                {agentHub.remote_peers.map((peer) => (
                  <Card
                    key={peer.endpoint_id}
                    variant="secondary"
                    className="border-ad-border gap-[6px] rounded-[11px] border p-[11px]"
                  >
                    <div className="flex items-center justify-between gap-[6px]">
                      <span className="text-ad-fg truncate text-[12.5px] font-semibold">
                        {peer.device_name}
                      </span>
                      <Chip
                        size="sm"
                        variant="soft"
                        color={peer.online ? "success" : "default"}
                        className="tabular-telemetry"
                      >
                        {peer.online ? `${peer.rtt_ms ?? "--"} ms` : "离线"}
                      </Chip>
                    </div>
                    <div className="text-ad-muted text-[11px]">{peer.os}</div>
                    <div className="flex flex-wrap gap-[5px]">
                      {peer.agents.map((a) => (
                        <Chip key={a.id} size="sm" variant="soft" color="accent">
                          <Robot size={11} weight="regular" />
                          <Chip.Label>{a.name}</Chip.Label>
                        </Chip>
                      ))}
                    </div>
                  </Card>
                ))}
              </div>
            )}
          </Card>
        </div>

        {/* Right: Zero-Trust HITL Approval Queue */}
        <div className="flex flex-col gap-[12px]">
          <div className="flex items-center justify-between">
            <span className="text-ad-fg flex items-center gap-[6px] text-[14px] font-semibold">
              <ShieldWarning size={17} weight="regular" className="text-ad-warn" />
              零信任人工审批队列 (HITL)
            </span>
            <Chip size="sm" variant="soft" color={pendingOnly.length > 0 ? "warning" : "success"}>
              {pendingOnly.length} 待确认
            </Chip>
          </div>

          {pendingOnly.length > 0 ? (
            pendingOnly.map((req) => {
              const riskMeta = TOOL_APPROVAL_RISK_META[req.risk];
              return (
                <Card
                  key={req.request_id}
                  className="border-ad-warn/35 bg-ad-warn-soft/30 gap-[8px] rounded-[14px] border p-[14px]"
                >
                  <div className="flex items-center justify-between gap-[6px]">
                    <Chip size="sm" variant="soft" color={mapChipColor(riskMeta.tone)}>
                      {riskMeta.labelZh}风险 · {req.action_kind}
                    </Chip>
                    <span className="tabular-telemetry text-ad-muted text-[10.5px]">
                      {req.agent_id}
                    </span>
                  </div>
                  <div className="text-ad-fg text-[13px] font-semibold">{req.title}</div>
                  <div className="text-ad-muted text-[11px]">
                    {req.source_device_name} → {req.target_device_name}
                  </div>
                  <div className="surface-always-dark tabular-telemetry rounded-[8px] border border-white/10 px-[9px] py-[6px] text-[10.5px] break-all text-slate-200">
                    {req.summary}
                  </div>
                  <div className="flex justify-end gap-[8px] pt-[2px]">
                    <Button
                      size="sm"
                      variant="danger-soft"
                      onPress={() => resolveToolApproval(req.request_id, "denied")}
                    >
                      <X size={13} weight="regular" />
                      拒绝执行
                    </Button>
                    <Button
                      size="sm"
                      variant="primary"
                      onPress={() => resolveToolApproval(req.request_id, "approved")}
                    >
                      <Check size={13} weight="regular" />
                      批准放行
                    </Button>
                  </div>
                </Card>
              );
            })
          ) : (
            <Card className="border-ad-border rounded-[14px] border p-[14px]">
              <EmptyState className="flex flex-row items-center gap-[8px] py-[6px] text-[12.5px]">
                <CheckCircle size={18} weight="regular" className="text-ad-success shrink-0" />
                <span className="text-ad-muted">当前无待审批的高危跨设备 Agent 操作</span>
              </EmptyState>
            </Card>
          )}
        </div>
      </div>
    </section>
  );
}
