import { useAetherStore } from "@aetherdesk/core";
import { router } from "expo-router";
import { Button, Card, Chip } from "heroui-native";
import {
  MonitorIcon,
  PlayIcon,
  RobotIcon,
  StackIcon,
  TerminalWindowIcon,
  XIcon,
} from "phosphor-react-native";
import { useMemo, useState } from "react";
import { Alert, ScrollView, Text, View } from "react-native";
import { SafeAreaView } from "react-native-safe-area-context";
import { type MobileSheetKind, MobileSheetsHost } from "../src/components/MobileSheets";
import { getMobileRuntimeBridge, mobileSessionStats } from "../src/native/AetherNativeBridge";
import { useMobileTheme } from "../src/theme/useMobileTheme";

/**
 * Manageable Running Session Pods Screen (会话舱):
 * - 100% HeroUI Native Card, Chip, and Button controls.
 * - Resume suspended remote sessions with zero reconnect delay or terminate them cleanly.
 */
export default function MobileSessionsScreen() {
  const { isDark, palette } = useMobileTheme();
  const bridge = useMemo(() => getMobileRuntimeBridge(), []);
  const telemetry = useAetherStore((s) => s.liveTelemetry);
  const suspendedSessions = useAetherStore((s) => s.suspendedSessions);
  const resumeViewerSession = useAetherStore((s) => s.resumeViewerSession);
  const closeSuspendedSession = useAetherStore((s) => s.closeSuspendedSession);
  const [activeSheet, setActiveSheet] = useState<MobileSheetKind>(null);

  return (
    <SafeAreaView edges={["top", "left", "right"]} className="bg-ad-bg flex-1">
      <ScrollView contentContainerClassName="gap-[12px] px-[14px] pt-[12px] pb-[20px]">
        <View className="flex-row items-center justify-between gap-[8px]">
          <View className="flex-1">
            <Text className="text-ad-fg text-[20px] font-semibold">运行中的会话舱</Text>
            <Text className="text-ad-muted mt-[2px] text-[11.5px]">
              后台保活不断连 · 随时切回画面或彻底结束挂起
            </Text>
          </View>
          <Chip size="sm" variant="soft" color="default">
            <Chip.Label className="text-[11px]">{suspendedSessions.length} 个活跃</Chip.Label>
          </Chip>
        </View>

        {suspendedSessions.length > 0 ? (
          suspendedSessions.map((pod) => (
            <Card
              key={pod.id}
              className="border-ad-border bg-ad-surface gap-[10px] rounded-[16px] border p-[14px]"
            >
              <View className="flex-row items-center justify-between gap-[8px]">
                <Chip size="sm" variant="soft" color={pod.kind === "remote" ? "success" : "accent"}>
                  {pod.kind === "remote" ? (
                    <MonitorIcon size={13} weight="regular" color={palette.success} />
                  ) : (
                    <RobotIcon size={13} weight="regular" color={palette.aiAccent} />
                  )}
                  <Chip.Label className="text-[11px]">{pod.badge}</Chip.Label>
                </Chip>
                <Text className="text-ad-muted text-[11px]">
                  {pod.kind === "remote" ? mobileSessionStats(telemetry) : pod.meta}
                </Text>
              </View>

              <View>
                <Text className="text-ad-fg text-[14px] font-semibold">{pod.title}</Text>
                <Text className="text-ad-muted mt-[2px] text-[11.5px]">
                  {pod.kind === "remote" && pod.sessionInfo
                    ? `${pod.sessionInfo.codec} · ${pod.sessionInfo.display_width}×${pod.sessionInfo.display_height}`
                    : pod.subtitle}
                </Text>
              </View>

              <View className="flex-row gap-[8px]">
                <Button
                  size="md"
                  variant="primary"
                  onPress={() => {
                    if (pod.kind === "remote" && pod.sessionInfo) {
                      if (resumeViewerSession(pod.hostId)) router.navigate("/");
                    } else {
                      router.navigate("/agents");
                    }
                  }}
                  className="h-[42px] flex-1 flex-row items-center justify-center gap-[6px] rounded-[9px]"
                >
                  <PlayIcon size={14} weight="regular" color="#FFFFFF" />
                  <Button.Label>
                    {pod.kind === "remote" ? "继续远控画面" : "查看 Agent 进度"}
                  </Button.Label>
                </Button>

                <Button
                  size="md"
                  variant="danger-soft"
                  onPress={async () => {
                    if (pod.kind === "remote") {
                      try {
                        await bridge.disconnectViewer();
                        useAetherStore.getState().disconnectViewerSession();
                      } catch (error) {
                        Alert.alert("断开失败", String(error));
                      }
                      return;
                    }
                    closeSuspendedSession(pod.id);
                  }}
                  className="h-[42px] flex-row items-center justify-center gap-[4px] rounded-[9px] px-[12px]"
                >
                  <XIcon size={14} weight="regular" color={palette.danger} />
                  <Button.Label>结束</Button.Label>
                </Button>
              </View>
            </Card>
          ))
        ) : (
          <Card className="border-ad-border bg-ad-surface items-center gap-[10px] rounded-[16px] border px-[16px] py-[28px]">
            <StackIcon size={28} weight="regular" color={palette.muted} />
            <Text className="text-ad-fg text-[14px] font-semibold">当前没有运行中的会话</Text>
            <Text className="text-ad-muted text-center text-[11.5px]">
              发起远控并点击顶部「挂起返回」后，会话将保活显示在此处
            </Text>
            <Button
              size="md"
              variant="primary"
              onPress={() => router.navigate("/")}
              className="h-[42px] rounded-[9px] px-[18px]"
            >
              <Button.Label>去连接设备</Button.Label>
            </Button>
          </Card>
        )}

        <Button
          size="md"
          variant="secondary"
          onPress={() => setActiveSheet("tools")}
          className="h-[46px] w-full flex-row items-center justify-center gap-[6px] rounded-[11px]"
        >
          <TerminalWindowIcon
            size={16}
            weight="regular"
            color={isDark ? palette.accentCyan : palette.accent}
          />
          <Button.Label>打开高级工具（终端 / 端口 / 文件）</Button.Label>
        </Button>
      </ScrollView>

      <MobileSheetsHost
        bridge={bridge}
        activeSheet={activeSheet}
        onClose={() => setActiveSheet(null)}
      />
    </SafeAreaView>
  );
}
