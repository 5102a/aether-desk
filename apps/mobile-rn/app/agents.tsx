import { useAetherStore } from "@aetherdesk/core";
import { hitlApprovalCard, TOOL_APPROVAL_RISK_META } from "@aetherdesk/ui-shared";
import { Alert, Button, Card, Chip, Input, Surface } from "heroui-native";
import {
  ArrowsClockwiseIcon,
  CheckCircleIcon,
  PaperPlaneTiltIcon,
  RobotIcon,
  ShieldWarningIcon,
} from "phosphor-react-native";
import { useMemo, useState } from "react";
import { ScrollView, Text, View } from "react-native";
import { SafeAreaView } from "react-native-safe-area-context";
import { getMobileRuntimeBridge } from "../src/native/AetherNativeBridge";
import { MONO_TEXT_STYLE, useMobileTheme } from "../src/theme/useMobileTheme";

/**
 * Dedicated Mobile Agent Collaboration Tab (independent from Connect Home).
 * Uses 100% HeroUI Native primitives (Card, Chip, Alert, Surface, Input, Button).
 */
export default function MobileAgentHubScreen() {
  const { palette } = useMobileTheme();
  const bridge = useMemo(() => getMobileRuntimeBridge(), []);
  const agentHub = useAetherStore((s) => s.agentHub);
  const setAgentHubSnapshot = useAetherStore((s) => s.setAgentHubSnapshot);
  const pendingApprovals = useAetherStore((s) => s.pendingApprovals);
  const resolveToolApproval = useAetherStore((s) => s.resolveToolApproval);
  const taskStreamOutputs = useAetherStore((s) => s.taskStreamOutputs);
  const appendTaskStreamDelta = useAetherStore((s) => s.appendTaskStreamDelta);

  const [prompt, setPrompt] = useState("");
  const [selectedPeerId, setSelectedPeerId] = useState<string | null>(null);
  const [selectedAgentId, setSelectedAgentId] = useState<string>("codex");
  const [lastTaskId, setLastTaskId] = useState<string | null>(null);
  const [dispatching, setDispatching] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [dispatchError, setDispatchError] = useState<string | null>(null);

  const pendingOnly = pendingApprovals.filter((a) => a.status === "pending");
  const activePeer =
    agentHub.remote_peers.find((p) => p.endpoint_id === selectedPeerId) ??
    agentHub.remote_peers.find((p) => p.online) ??
    agentHub.remote_peers[0] ??
    null;
  const availableAgents = activePeer?.agents ?? [];
  const effectiveAgentId =
    availableAgents.find((a) => a.id === selectedAgentId)?.id ??
    availableAgents[0]?.id ??
    selectedAgentId;

  const handleRefreshPeers = async () => {
    setRefreshing(true);
    setDispatchError(null);
    try {
      const snap = await bridge.discoverAgents();
      setAgentHubSnapshot(snap);
    } catch (err) {
      setDispatchError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  };

  const handleDispatch = async () => {
    const clean = prompt.trim();
    if (!clean) return;
    const taskId = `mob-${Date.now()}`;
    setLastTaskId(taskId);
    setDispatchError(null);
    setDispatching(true);
    setPrompt("");
    try {
      await bridge.dispatchAgentTask(
        {
          taskId,
          agentId: effectiveAgentId,
          targetPeerId: activePeer?.endpoint_id ?? null,
          prompt: clean,
        },
        (delta) => appendTaskStreamDelta(taskId, delta),
      );
    } catch (err) {
      setDispatchError(err instanceof Error ? err.message : String(err));
    } finally {
      setDispatching(false);
    }
  };

  return (
    <SafeAreaView edges={["top", "left", "right"]} className="bg-ad-bg flex-1">
      <ScrollView contentContainerClassName="gap-[14px] px-[14px] pt-[12px] pb-[20px]">
        <View className="flex-row items-start justify-between gap-[8px]">
          <View className="flex-1">
            <Text className="text-ad-fg text-[20px] font-semibold">Agent 协作中心</Text>
            <Text className="text-ad-muted mt-[2px] text-[11.5px] font-normal">
              发现跨设备 Agent，审批高风险操作
            </Text>
          </View>
          <Button
            size="sm"
            variant="secondary"
            isDisabled={refreshing}
            onPress={() => void handleRefreshPeers()}
            className="h-[32px] flex-row items-center gap-[5px] rounded-[8px] px-[10px]"
          >
            <ArrowsClockwiseIcon size={13} weight="regular" color={palette.fg2} />
            <Button.Label className="text-[11.5px] font-medium">
              {refreshing ? "发现中…" : "刷新节点"}
            </Button.Label>
          </Button>
        </View>

        {/* Zero-Trust HITL Approvals */}
        {pendingOnly.length > 0 ? (
          pendingOnly.map((item) => {
            const risk = TOOL_APPROVAL_RISK_META[item.risk];
            return (
              <Card key={item.request_id} className={hitlApprovalCard({ risk: item.risk })}>
                <View className="flex-row items-center justify-between gap-[8px]">
                  <Chip
                    size="sm"
                    variant="soft"
                    color={item.risk === "critical" || item.risk === "high" ? "danger" : "warning"}
                  >
                    <ShieldWarningIcon
                      size={13}
                      weight="regular"
                      color={
                        item.risk === "critical" || item.risk === "high"
                          ? palette.danger
                          : palette.warn
                      }
                    />
                    <Chip.Label className="text-[11px]">高危确认 · {risk.labelZh}</Chip.Label>
                  </Chip>
                  <Chip size="sm" variant="soft" color="default">
                    <Chip.Label className="text-[11px]">{item.agent_id}</Chip.Label>
                  </Chip>
                </View>
                <Text className="text-ad-fg text-[13px] font-semibold">{item.title}</Text>
                <Surface variant="secondary" className="rounded-[8px] px-[8px] py-[6px]">
                  <Text style={MONO_TEXT_STYLE} className="text-ad-fg-2 text-[11px]">
                    {item.summary}
                  </Text>
                </Surface>
                <View className="flex-row gap-[8px] pt-[2px]">
                  <Button
                    variant="danger-soft"
                    size="md"
                    onPress={() => resolveToolApproval(item.request_id, "denied")}
                    className="h-[42px] flex-1 rounded-[9px]"
                  >
                    <Button.Label>拒绝</Button.Label>
                  </Button>
                  <Button
                    variant="primary"
                    size="md"
                    onPress={() => resolveToolApproval(item.request_id, "approved")}
                    className="h-[42px] flex-1 rounded-[9px]"
                  >
                    <Button.Label>放行一次</Button.Label>
                  </Button>
                </View>
              </Card>
            );
          })
        ) : (
          <Alert status="success" className="rounded-[14px] p-[12px]">
            <Alert.Indicator>
              <CheckCircleIcon size={16} weight="regular" color={palette.success} />
            </Alert.Indicator>
            <Alert.Content>
              <Alert.Description className="text-[12px]">暂无待审批的高风险操作</Alert.Description>
            </Alert.Content>
          </Alert>
        )}

        {/* Encrypted Task Dispatch */}
        <Card className="border-ad-border bg-ad-surface rounded-[18px] border p-[16px]">
          <Card.Header className="flex-row items-center gap-[8px]">
            <RobotIcon size={18} weight="regular" color={palette.aiAccent} />
            <Card.Title className="text-ad-fg text-[14px] font-semibold">
              跨设备加密任务派发
            </Card.Title>
          </Card.Header>
          <Card.Body className="mt-[10px] gap-[10px]">
            {activePeer ? (
              <View className="flex-row flex-wrap items-center gap-[6px]">
                <Chip size="sm" variant="soft" color="accent" className="max-w-full">
                  <Chip.Label className="min-w-0 shrink text-[11px]" numberOfLines={1}>
                    目标：{activePeer.device_name}
                  </Chip.Label>
                </Chip>
                {availableAgents.map((ag) => (
                  <Button
                    key={ag.id}
                    size="sm"
                    variant={effectiveAgentId === ag.id ? "primary" : "secondary"}
                    onPress={() => setSelectedAgentId(ag.id)}
                    className="h-[26px] max-w-full rounded-[7px] px-[8px]"
                  >
                    <Button.Label className="min-w-0 shrink text-[11px]" numberOfLines={1}>
                      {ag.name}
                    </Button.Label>
                  </Button>
                ))}
              </View>
            ) : null}
            <Input
              value={prompt}
              onChangeText={setPrompt}
              placeholder={
                activePeer
                  ? `向 ${activePeer.device_name} 的 ${effectiveAgentId} 下发任务…`
                  : "请先配对设备并刷新节点"
              }
              className="h-[44px] rounded-[9px]"
            />
            {dispatchError ? (
              <Alert status="danger" className="rounded-[10px] p-[10px]">
                <Alert.Content>
                  <Alert.Description className="text-[11.5px]">{dispatchError}</Alert.Description>
                </Alert.Content>
              </Alert>
            ) : null}
            <Button
              variant="primary"
              size="lg"
              isDisabled={dispatching || !prompt.trim()}
              onPress={() => void handleDispatch()}
              className="h-[48px] w-full flex-row items-center justify-center gap-[6px] rounded-[11px]"
            >
              <PaperPlaneTiltIcon size={17} weight="regular" color="#FFFFFF" />
              <Button.Label>{dispatching ? "流式执行中…" : "发送加密任务"}</Button.Label>
            </Button>
            {lastTaskId && taskStreamOutputs[lastTaskId] ? (
              <Surface
                variant="secondary"
                className="border-ad-border rounded-[10px] border p-[10px]"
              >
                <Text style={MONO_TEXT_STYLE} className="text-ad-fg-2 text-[12px] font-normal">
                  {taskStreamOutputs[lastTaskId]}
                </Text>
              </Surface>
            ) : null}
          </Card.Body>
        </Card>

        {/* Discovered Peers */}
        <View className="gap-[8px]">
          <Text className="text-ad-muted px-[4px] text-[11px] font-medium">
            已发现远端节点（点击切换派发目标）
          </Text>
          {agentHub.remote_peers.length === 0 ? (
            <Alert status="default" className="rounded-[14px] p-[12px]">
              <Alert.Content>
                <Alert.Description className="text-[12px]">
                  配对桌面设备后，点击「刷新节点」。
                </Alert.Description>
              </Alert.Content>
            </Alert>
          ) : (
            agentHub.remote_peers.map((peer) => {
              const selected = activePeer?.endpoint_id === peer.endpoint_id;
              return (
                <Card
                  key={peer.endpoint_id}
                  className={
                    selected
                      ? "border-ad-accent bg-ad-surface rounded-[14px] border p-[13px]"
                      : "border-ad-border bg-ad-surface rounded-[14px] border p-[13px]"
                  }
                >
                  <View className="flex-row items-center justify-between gap-[8px]">
                    <Text
                      className="text-ad-fg min-w-0 flex-1 text-[13px] font-semibold"
                      numberOfLines={2}
                    >
                      {peer.device_name}
                    </Text>
                    <View className="flex-row items-center gap-[6px]">
                      <Chip size="sm" variant="soft" color={peer.online ? "success" : "default"}>
                        <Chip.Label className="text-[11px]">
                          {peer.online
                            ? peer.rtt_ms !== null
                              ? `${peer.rtt_ms} ms`
                              : "在线"
                            : "待机"}
                        </Chip.Label>
                      </Chip>
                      <Button
                        size="sm"
                        variant={selected ? "primary" : "secondary"}
                        onPress={() => {
                          setSelectedPeerId(peer.endpoint_id);
                          if (peer.agents[0]) setSelectedAgentId(peer.agents[0].id);
                        }}
                        className="h-[26px] rounded-[7px] px-[8px]"
                      >
                        <Button.Label className="text-[11px]">
                          {selected ? "已选中" : "选用"}
                        </Button.Label>
                      </Button>
                    </View>
                  </View>
                  <Text className="text-ad-muted mt-[3px] text-[11.5px]">
                    {peer.agents.map((a) => a.name).join(" · ") || "无暴露 Agent"}
                  </Text>
                </Card>
              );
            })
          )}
        </View>
      </ScrollView>
    </SafeAreaView>
  );
}
