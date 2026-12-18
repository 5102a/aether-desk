import { type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { Button, Input, Surface } from "heroui-native";
import {
  ArrowLeftIcon,
  HandPointingIcon,
  KeyboardIcon,
  PaperPlaneTiltIcon,
  PowerIcon,
  SlidersHorizontalIcon,
} from "phosphor-react-native";
import { useState } from "react";
import { Alert, Platform, Text, View } from "react-native";
import { MONO_TEXT_STYLE, useMobileTheme } from "../theme/useMobileTheme";
import { NativeVideoCanvas } from "./NativeVideoCanvas";

interface MobileImmersiveRemoteProps {
  bridge: RuntimeBridge;
  onOpenControlCenter: () => void;
  onDisconnect: () => void;
}

/**
 * Mobile Final Edition Immersive Remote Control Shell:
 * - 100% HeroUI Native Surface + Button controls (zero raw Pressables).
 * - Clearly separates "← 挂起返回" (keeps background session pod alive) from "断开" (terminates).
 * - Mounts zero-copy NativeVideoCanvas (SurfaceView / VideoToolbox Metal) + non-interactive telemetry.
 */
export function MobileImmersiveRemote({
  bridge,
  onOpenControlCenter,
  onDisconnect,
}: MobileImmersiveRemoteProps) {
  const { palette } = useMobileTheme();
  const viewer = useAetherStore((s) => s.activeViewer);
  const liveTelemetry = useAetherStore((s) => s.liveTelemetry);
  const activeDisplayIndex = useAetherStore((s) => s.activeDisplayIndex);
  const setActiveDisplayIndex = useAetherStore((s) => s.setActiveDisplayIndex);
  const mobileTouchMode = useAetherStore((s) => s.mobileTouchMode);
  const toggleMobileTouchMode = useAetherStore((s) => s.toggleMobileTouchMode);
  const showTelemetry = useAetherStore((s) => s.config.show_live_stats_overlay);
  const suspendActiveViewer = useAetherStore((s) => s.suspendActiveViewer);

  const [keyboardOpen, setKeyboardOpen] = useState(false);
  const [textDraft, setTextDraft] = useState("");

  const [switching, setSwitching] = useState(false);
  const viewOnly = useAetherStore(
    (s) =>
      s.config.saved_hosts.find((h) => h.id === viewer?.host_id)?.viewer_overrides?.view_only ??
      false,
  );
  if (!viewer) return null;
  const reportFailure = (error: unknown) => Alert.alert("远控操作失败", String(error));

  const handleSendText = async () => {
    const payload = textDraft;
    if (!payload) return;
    if (viewOnly || !bridge.sendText) return;
    try {
      await bridge.sendText(payload);
      setTextDraft((current) => (current === payload ? "" : current));
    } catch (error) {
      reportFailure(error);
    }
  };

  return (
    <View className="flex-1 gap-[10px]">
      {/* Always-Dark Native Video Surface + Floating Pill Top Controls */}
      <View className="relative min-h-[380px] flex-1 overflow-hidden rounded-[16px] border border-white/15 bg-[#08101e]">
        <View className="flex-1" pointerEvents={viewOnly ? "none" : "auto"}>
          <NativeVideoCanvas sessionHostName={viewer.host_name} touchMode={mobileTouchMode} />
        </View>

        {/* Top Floating Capsule Pill */}
        <Surface
          variant="secondary"
          className="absolute top-[10px] right-[10px] left-[10px] flex-row items-center justify-between rounded-full border border-white/18 bg-slate-950/85 px-[8px] py-[4px]"
        >
          <Button
            size="sm"
            variant="ghost"
            onPress={suspendActiveViewer}
            className="h-[28px] flex-row items-center gap-[4px] rounded-full px-[8px]"
          >
            <ArrowLeftIcon size={13} weight="regular" color="#CBD5E1" />
            <Button.Label className="text-[11px] font-medium text-slate-200">挂起返回</Button.Label>
          </Button>

          <View className="flex-row items-center gap-[4px]">
            {viewer.displays.map((disp, idx) => {
              const active = idx === activeDisplayIndex;
              return (
                <Button
                  key={disp.id}
                  size="sm"
                  variant={active ? "secondary" : "ghost"}
                  isDisabled={switching}
                  onPress={async () => {
                    if (!bridge.selectDisplay || switching) return;
                    setSwitching(true);
                    try {
                      await bridge.selectDisplay(disp.id);
                      if (useAetherStore.getState().activeViewer === viewer)
                        setActiveDisplayIndex(idx);
                    } catch (error) {
                      reportFailure(error);
                    } finally {
                      setSwitching(false);
                    }
                  }}
                  className={
                    active
                      ? "h-[26px] rounded-full bg-sky-400/25 px-[8px]"
                      : "h-[26px] rounded-full px-[7px]"
                  }
                >
                  <Button.Label
                    className={
                      active
                        ? "text-[11px] font-medium text-sky-300"
                        : "text-[11px] font-medium text-slate-300"
                    }
                  >
                    屏{idx + 1}
                  </Button.Label>
                </Button>
              );
            })}
          </View>

          <Button
            size="sm"
            variant="ghost"
            onPress={onOpenControlCenter}
            className="h-[28px] flex-row items-center gap-[4px] rounded-full px-[8px]"
          >
            <SlidersHorizontalIcon size={13} weight="regular" color="#38BDF8" />
            <Button.Label className="text-[11px] font-medium text-sky-300">控制</Button.Label>
          </Button>
        </Surface>

        {/* Bottom-Right Non-Interactive Telemetry HUD */}
        {showTelemetry ? (
          <Surface
            pointerEvents="none"
            variant="secondary"
            className="absolute right-[10px] bottom-[10px] rounded-[10px] border border-white/15 bg-[#0a0e16]/75 px-[9px] py-[6px]"
          >
            <Text style={MONO_TEXT_STYLE} className="text-[10px] font-medium text-emerald-400">
              {liveTelemetry
                ? `${liveTelemetry.path_mode === "RelayFallback" ? "QUIC Relay" : "UDP P2P"} · ${liveTelemetry.rtt_ms.toFixed(1)} ms`
                : "QUIC E2EE · 连接就绪"}
            </Text>
            <Text style={MONO_TEXT_STYLE} className="text-[10px] font-medium text-slate-200">
              {liveTelemetry
                ? `${Math.round(liveTelemetry.fps)} fps · ${(liveTelemetry.bitrate_kbps / 1000).toFixed(2)} Mbps`
                : `${viewer.display_width}×${viewer.display_height} · 等待遥测`}
            </Text>
            <Text style={MONO_TEXT_STYLE} className="text-[9.5px] font-normal text-slate-400">
              {liveTelemetry
                ? `${viewer.codec} HW · ${liveTelemetry.packet_loss_pct.toFixed(1)}% 丢包`
                : `${viewer.codec} HW · 零拷贝硬解`}
            </Text>
          </Surface>
        ) : null}
      </View>

      {/* Optional Remote Text Input Bar */}
      {keyboardOpen && !viewOnly ? (
        <View className="flex-row items-center gap-[6px]">
          <Input
            value={textDraft}
            onChangeText={setTextDraft}
            onSubmitEditing={handleSendText}
            placeholder="输入要发送到远端的文本…"
            className="h-[40px] flex-1 rounded-[9px]"
          />
          <Button
            size="sm"
            variant="primary"
            onPress={handleSendText}
            className="h-[40px] flex-row items-center gap-[4px] rounded-[9px] px-[12px]"
          >
            <PaperPlaneTiltIcon size={14} weight="regular" color="#FFFFFF" />
            <Button.Label className="text-[12px] font-medium">发送</Button.Label>
          </Button>
        </View>
      ) : null}

      {/* Bottom 5-Key Labeled Shortcut Bar */}
      <View className="flex-row gap-[6px]">
        <Button
          size="sm"
          variant="secondary"
          isDisabled={viewOnly}
          onPress={() => void bridge.sendVirtualShortcut?.("esc").catch(reportFailure)}
          className="h-[44px] flex-1 flex-col items-center justify-center rounded-[10px] px-[4px]"
        >
          <Button.Label className="text-[11px] font-medium">Esc</Button.Label>
        </Button>
        <Button
          size="sm"
          variant="secondary"
          isDisabled={viewOnly}
          onPress={() => void bridge.sendVirtualShortcut?.("alt_tab").catch(reportFailure)}
          className="h-[44px] flex-1 flex-col items-center justify-center rounded-[10px] px-[4px]"
        >
          <Button.Label className="text-[11px] font-medium">
            {Platform.OS === "ios" ? "Cmd" : "Alt+Tab"}
          </Button.Label>
        </Button>
        <Button
          size="sm"
          variant="primary"
          isDisabled={viewOnly}
          onPress={toggleMobileTouchMode}
          className="h-[44px] flex-1 flex-col items-center justify-center gap-[2px] rounded-[10px] px-[4px]"
        >
          <HandPointingIcon size={14} weight="regular" color="#FFFFFF" />
          <Button.Label className="text-[10px] font-medium text-white">
            {viewOnly ? "仅观看" : mobileTouchMode === "trackpad" ? "触控板" : "直点"}
          </Button.Label>
        </Button>
        <Button
          size="sm"
          variant={keyboardOpen ? "primary" : "secondary"}
          isDisabled={viewOnly}
          onPress={() => setKeyboardOpen((v) => !v)}
          className="h-[44px] flex-1 flex-col items-center justify-center gap-[2px] rounded-[10px] px-[4px]"
        >
          <KeyboardIcon size={14} weight="regular" color={keyboardOpen ? "#FFFFFF" : palette.fg2} />
          <Button.Label
            className={
              keyboardOpen ? "text-[10px] font-medium text-white" : "text-[10px] font-medium"
            }
          >
            键盘
          </Button.Label>
        </Button>
        <Button
          size="sm"
          variant="danger-soft"
          onPress={onDisconnect}
          className="h-[44px] flex-1 flex-col items-center justify-center gap-[2px] rounded-[10px] px-[4px]"
        >
          <PowerIcon size={14} weight="regular" color={palette.danger} />
          <Button.Label className="text-[10px] font-medium">断开</Button.Label>
        </Button>
      </View>
    </View>
  );
}
