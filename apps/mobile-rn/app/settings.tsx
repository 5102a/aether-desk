import {
  compactEndpointId,
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import { MOBILE_SETTINGS_GROUPS } from "@aetherdesk/ui-shared";
import { Alert, Button, Card, Chip, ListGroup, Separator, Switch } from "heroui-native";
import {
  ArrowsClockwiseIcon,
  BroadcastIcon,
  CaretRightIcon,
  DownloadSimpleIcon,
  GraphIcon,
  HandPointingIcon,
  KeyIcon,
  MoonIcon,
  PulseIcon,
  QrCodeIcon,
  RobotIcon,
  ShieldCheckIcon,
  SlidersHorizontalIcon,
  SunIcon,
  TerminalWindowIcon,
} from "phosphor-react-native";
import { useMemo, useState } from "react";
import { Linking, Platform, ScrollView, Text, View } from "react-native";
import { SafeAreaView } from "react-native-safe-area-context";
import mobileAppJson from "../app.json";
import { BrandLogo } from "../src/components/BrandLogo";
import { type MobileSheetKind, MobileSheetsHost } from "../src/components/MobileSheets";
import { getMobileRuntimeBridge } from "../src/native/AetherNativeBridge";
import { useMobileTheme } from "../src/theme/useMobileTheme";

/**
 * Redesigned Native Grouped Mobile Settings Screen (iOS / Android Native Ergonomics):
 * - 100% HeroUI Native components (Card, ListGroup, Separator, Switch, Chip, Button).
 * - Full Safe Area adaptation (top/left/right) and dynamic Light/Dark palette sync.
 */
export default function MobileSettingsScreen() {
  const { isDark, palette } = useMobileTheme();
  const bridge = useMemo(() => getMobileRuntimeBridge(), []);
  const config = useAetherStore((s) => s.config);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  const setHostStatus = useAetherStore((s) => s.setHostStatus);
  const agentHub = useAetherStore((s) => s.agentHub);
  const mobileTouchMode = useAetherStore((s) => s.mobileTouchMode);
  const toggleMobileTouchMode = useAetherStore((s) => s.toggleMobileTouchMode);
  const hitlStrictApproval = useAetherStore((s) => s.hitlStrictApproval);
  const setHitlStrictApproval = useAetherStore((s) => s.setHitlStrictApproval);
  const setShowLiveStatsOverlay = useAetherStore((s) => s.setShowLiveStatsOverlay);
  const setShowHostFloatingOrb = useAetherStore((s) => s.setShowHostFloatingOrb);
  const setThemeMode = useAetherStore((s) => s.setThemeMode);
  const updateInfo = useAetherStore((s) => s.updateInfo);
  const updateProgress = useAetherStore((s) => s.updateProgress);
  const updateBusy = useAetherStore((s) => s.updateBusy);
  const setUpdateInfo = useAetherStore((s) => s.setUpdateInfo);
  const setUpdateProgress = useAetherStore((s) => s.setUpdateProgress);
  const setUpdateBusy = useAetherStore((s) => s.setUpdateBusy);
  const dismissUpdateTag = useAetherStore((s) => s.dismissUpdateTag);

  const [activeSheet, setActiveSheet] = useState<MobileSheetKind>(null);
  const currentVersion = updateInfo?.current_version ?? mobileAppJson.expo.version ?? "0.8.0";

  const handleCheckForUpdate = async () => {
    if (!bridge.checkForUpdate || updateBusy) return;
    setUpdateBusy(true);
    setUpdateProgress({
      stage: "checking",
      downloaded_bytes: 0,
      total_bytes: null,
      percent: null,
      message: "正在检查 GitHub Releases 最新版本…",
    });
    try {
      const res = await bridge.checkForUpdate();
      setUpdateInfo(res);
      dismissUpdateTag(null);
      setUpdateProgress({
        stage: res.update_available ? "checking" : "up_to_date",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: res.update_available ? null : 100,
        message: res.update_available
          ? `发现新版本 ${res.latest_tag}，可直接应用内下载校验并升级`
          : `当前 v${res.current_version} 已是最新版本（远端 ${res.latest_tag}）`,
      });
    } catch (err) {
      setUpdateProgress({
        stage: "error",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: null,
        message: `检查更新失败：${err instanceof Error ? err.message : String(err)}`,
      });
    } finally {
      setUpdateBusy(false);
    }
  };

  const handleInstallUpdate = async () => {
    if (!updateInfo?.update_available || !bridge.installUpdate || updateBusy) return;
    setUpdateBusy(true);
    try {
      const outcome = await bridge.installUpdate(updateInfo, (p) => setUpdateProgress(p));
      setUpdateProgress({
        stage:
          outcome.status === "permission_required"
            ? "permission_required"
            : outcome.status === "installer_launched"
              ? "installing"
              : "up_to_date",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: outcome.status === "installer_launched" ? 100 : null,
        message: outcome.message,
      });
    } catch (err) {
      setUpdateProgress({
        stage: "error",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: null,
        message: `应用内升级失败：${err instanceof Error ? err.message : String(err)}`,
      });
    } finally {
      setUpdateBusy(false);
    }
  };

  const handleToggleHost = async (next: boolean) => {
    try {
      await bridge.saveConfig(config);
      const status = next ? await bridge.startHost() : await bridge.stopHost();
      setHostStatus(status);
    } catch {
      setHostStatus({ state: "stopped" });
    }
  };

  const activeHost =
    config.saved_hosts.find((h) => h.id === selectedHostId) ?? config.saved_hosts[0];
  const eff = activeHost
    ? resolveEffectiveViewerSettings(
        extractDefaultViewerSettings(config),
        activeHost.viewer_overrides,
      )
    : null;
  const hasOv = hasAnyHostOverride(activeHost?.viewer_overrides);
  const hostOnline = hostStatus.state === "listening" || hostStatus.state === "connected";

  const qualityLabel =
    eff?.quality_preset === "CodingSharp"
      ? "锐利"
      : eff?.quality_preset === "Smooth"
        ? "流畅"
        : "省流";

  const themeLabel =
    config.theme_mode === "system"
      ? isDark
        ? "跟随系统 · 暗色"
        : "跟随系统 · 浅色"
      : isDark
        ? "深空暗色"
        : "瓷白浅色";

  const accentIconColor = isDark ? palette.accentCyan : palette.accent;

  return (
    <SafeAreaView edges={["top", "left", "right"]} className="bg-ad-bg flex-1">
      <ScrollView contentContainerClassName="gap-[14px] px-[14px] pt-[12px] pb-[20px]">
        <Text className="text-ad-fg text-[20px] font-semibold">设置</Text>

        {/* Local Identity Profile Card */}
        <Card className="border-ad-border bg-ad-surface flex-row items-center justify-between gap-[10px] rounded-[14px] border p-[13px]">
          <View className="flex-1 flex-row items-center gap-[10px]">
            <BrandLogo size={34} />
            <View className="flex-1">
              <Text className="text-ad-fg text-[14px] font-semibold" numberOfLines={1}>
                {config.device_name}
              </Text>
              <Text className="text-ad-muted text-[11px]">
                ID:{" "}
                {compactEndpointId(
                  agentHub.local_endpoint_id ||
                    "51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f51e9a4c8b220190f",
                )}{" "}
                · E2EE
              </Text>
            </View>
          </View>
          <Button
            size="sm"
            variant="secondary"
            onPress={() => setActiveSheet("my-card")}
            className="h-[32px] flex-row items-center gap-[5px] rounded-[8px] px-[10px]"
          >
            <QrCodeIcon size={14} weight="regular" color={accentIconColor} />
            <Button.Label className="text-[12px] font-medium">名片</Button.Label>
          </Button>
        </Card>

        {/* Group 1: Viewer */}
        <View className="gap-[6px]">
          <Text className="text-ad-muted px-[6px] text-[11px] font-medium">
            {MOBILE_SETTINGS_GROUPS[0].titleZh}
          </Text>
          <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
            <ListGroup.Item
              onPress={toggleMobileTouchMode}
              className="min-h-[52px] px-[13px] py-[10px]"
            >
              <ListGroup.ItemPrefix>
                <HandPointingIcon size={18} weight="regular" color={accentIconColor} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  操控手势模式
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  远控画面交互方式
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix className="flex-row items-center gap-[6px]">
                <Chip size="sm" variant="soft" color="default">
                  <Chip.Label className="text-[11px]">
                    {mobileTouchMode === "trackpad" ? "触控板指针" : "屏幕直点"}
                  </Chip.Label>
                </Chip>
                <CaretRightIcon size={14} weight="regular" color={palette.muted} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item
              onPress={() => setActiveSheet("control-center")}
              className="min-h-[52px] px-[13px] py-[10px]"
            >
              <ListGroup.ItemPrefix>
                <SlidersHorizontalIcon size={18} weight="regular" color={accentIconColor} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  单机覆写与画质
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]" numberOfLines={1}>
                  {activeHost?.label ?? "未选设备"} · {hasOv ? "已启用覆写" : "沿用被控默认"}
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix className="flex-row items-center gap-[6px]">
                <Chip size="sm" variant="soft" color={hasOv ? "accent" : "default"}>
                  <Chip.Label className="text-[11px]">{qualityLabel}</Chip.Label>
                </Chip>
                <CaretRightIcon size={14} weight="regular" color={palette.muted} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
              <ListGroup.ItemPrefix>
                <PulseIcon size={18} weight="regular" color={accentIconColor} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  远控右下角遥测卡
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  半透明等宽读数，强制不挡触控
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix>
                <Switch
                  isSelected={config.show_live_stats_overlay}
                  onSelectedChange={setShowLiveStatsOverlay}
                />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>
          </ListGroup>
        </View>

        {/* Group 2: Host */}
        <View className="gap-[6px]">
          <Text className="text-ad-muted px-[6px] text-[11px] font-medium">
            {MOBILE_SETTINGS_GROUPS[1].titleZh}
          </Text>
          <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
            <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
              <ListGroup.ItemPrefix>
                <BroadcastIcon size={18} weight="regular" color={palette.success} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  允许本机被远程连接
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  {Platform.OS === "ios"
                    ? "ReplayKit 屏幕共享模式"
                    : "MediaProjection + 无障碍隔离"}
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix>
                <Switch
                  isSelected={hostOnline}
                  onSelectedChange={(v) => void handleToggleHost(v)}
                />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
              <ListGroup.ItemPrefix>
                <ShieldCheckIcon size={18} weight="regular" color={palette.success} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  被控安全小浮窗
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  仅本机物理触控可点，随时强断
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix>
                <Switch
                  isSelected={config.show_host_floating_orb}
                  onSelectedChange={setShowHostFloatingOrb}
                />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item
              onPress={() => setActiveSheet("whitelist")}
              className="min-h-[52px] px-[13px] py-[10px]"
            >
              <ListGroup.ItemPrefix>
                <KeyIcon size={18} weight="regular" color={accentIconColor} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  授权白名单设备
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  仅已授权公钥设备可直连本机
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix className="flex-row items-center gap-[6px]">
                <Chip size="sm" variant="soft" color="default">
                  <Chip.Label className="text-[11px]">{config.allowed_peers.length} 台</Chip.Label>
                </Chip>
                <CaretRightIcon size={14} weight="regular" color={palette.muted} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>
          </ListGroup>
        </View>

        {/* Group 3: Agent Governance */}
        <View className="gap-[6px]">
          <Text className="text-ad-muted px-[6px] text-[11px] font-medium">
            {MOBILE_SETTINGS_GROUPS[2].titleZh}
          </Text>
          <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
            <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
              <ListGroup.ItemPrefix>
                <RobotIcon size={18} weight="regular" color={palette.aiAccent} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  高危命令需手机确认
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  远程 Shell 或策略变动前弹审批卡
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix>
                <Switch isSelected={hitlStrictApproval} onSelectedChange={setHitlStrictApproval} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
              <ListGroup.ItemPrefix>
                <GraphIcon size={18} weight="regular" color={palette.aiAccent} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  跨设备 Agent 自动发现
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  已发现 {agentHub.remote_peers.filter((p) => p.online).length} 个在线节点
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix>
                <Chip size="sm" variant="soft" color="success">
                  <Chip.Label className="text-[11px]">已开启</Chip.Label>
                </Chip>
              </ListGroup.ItemSuffix>
            </ListGroup.Item>
          </ListGroup>
        </View>

        {/* Group 4: Appearance & Converged Low-Freq Tools */}
        <View className="gap-[6px]">
          <Text className="text-ad-muted px-[6px] text-[11px] font-medium">
            {MOBILE_SETTINGS_GROUPS[3].titleZh}
          </Text>
          <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
            <ListGroup.Item
              onPress={() => setThemeMode(isDark ? "light" : "dark")}
              className="min-h-[52px] px-[13px] py-[10px]"
            >
              <ListGroup.ItemPrefix>
                {!isDark ? (
                  <SunIcon size={18} weight="regular" color={palette.warn} />
                ) : (
                  <MoonIcon size={18} weight="regular" color={accentIconColor} />
                )}
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  外观主题
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  瓷白浅色 / 深空暗色双模式切换
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix className="flex-row items-center gap-[6px]">
                <Chip size="sm" variant="soft" color="default">
                  <Chip.Label className="text-[11px]">{themeLabel}</Chip.Label>
                </Chip>
                <CaretRightIcon size={14} weight="regular" color={palette.muted} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item
              onPress={() => setActiveSheet("tools")}
              className="min-h-[52px] px-[13px] py-[10px]"
            >
              <ListGroup.ItemPrefix>
                <TerminalWindowIcon size={18} weight="regular" color={palette.fg2} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  高级工具（低频收纳）
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  PTY 终端 · 端口转发 · 远程文件 · 诊断包
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix>
                <CaretRightIcon size={14} weight="regular" color={palette.muted} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>

            <Separator />

            <ListGroup.Item
              onPress={() => void handleCheckForUpdate()}
              className="min-h-[54px] px-[13px] py-[10px]"
            >
              <ListGroup.ItemPrefix>
                <DownloadSimpleIcon size={18} weight="regular" color={accentIconColor} />
              </ListGroup.ItemPrefix>
              <ListGroup.ItemContent>
                <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                  检查更新与应用内升级
                </ListGroup.ItemTitle>
                <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                  当前版本 v{currentVersion} ·{" "}
                  {updateInfo?.update_available
                    ? `可升级至 ${updateInfo.latest_tag}`
                    : "自动检测与 SHA-256 校验直装"}
                </ListGroup.ItemDescription>
              </ListGroup.ItemContent>
              <ListGroup.ItemSuffix className="flex-row items-center gap-[6px]">
                <Chip
                  size="sm"
                  variant="soft"
                  color={
                    updateProgress?.stage === "error"
                      ? "danger"
                      : updateInfo?.update_available
                        ? "accent"
                        : "success"
                  }
                >
                  <Chip.Label className="text-[11px]">
                    {updateBusy && updateProgress?.stage === "downloading"
                      ? `${updateProgress.percent ?? 0}%`
                      : updateBusy && updateProgress?.stage === "checking"
                        ? "检查中"
                        : updateInfo?.update_available
                          ? updateInfo.latest_tag
                          : "已是最新"}
                  </Chip.Label>
                </Chip>
                <ArrowsClockwiseIcon size={14} weight="regular" color={palette.muted} />
              </ListGroup.ItemSuffix>
            </ListGroup.Item>
          </ListGroup>

          {updateProgress || updateInfo?.update_available ? (
            <Card className="border-ad-border bg-ad-surface gap-[10px] rounded-[14px] border p-[13px]">
              {updateProgress?.stage === "error" ? (
                <Alert status="danger" className="rounded-[10px] px-[10px] py-[8px]">
                  <Alert.Content>
                    <Alert.Description className="text-[11.5px]">
                      {updateProgress.message}
                    </Alert.Description>
                  </Alert.Content>
                </Alert>
              ) : (
                <Text className="text-ad-muted text-[11.5px]">
                  {updateProgress?.message ??
                    `发现新版本 ${updateInfo?.latest_tag}，点击下方按钮即可应用内下载并完成原地升级`}
                </Text>
              )}

              {updateProgress &&
              (updateProgress.stage === "downloading" ||
                updateProgress.stage === "verifying" ||
                updateProgress.stage === "installing") ? (
                <View className="bg-ad-border-soft h-[6px] w-full overflow-hidden rounded-full">
                  <View
                    className="bg-ad-accent h-full rounded-full"
                    style={{
                      width: `${Math.max(8, Math.min(100, updateProgress.percent ?? 35))}%`,
                    }}
                  />
                </View>
              ) : null}

              {updateInfo?.update_available ? (
                <View className="flex-row gap-[8px]">
                  <Button
                    size="md"
                    variant="primary"
                    isDisabled={updateBusy}
                    onPress={() => void handleInstallUpdate()}
                    className="h-[42px] flex-1 flex-row items-center justify-center gap-[6px] rounded-[10px]"
                  >
                    <DownloadSimpleIcon size={15} weight="regular" color="#FFFFFF" />
                    <Button.Label className="text-[12.5px]">
                      {updateBusy
                        ? "正在下载校验…"
                        : updateProgress?.stage === "permission_required"
                          ? "继续安装（已校验）"
                          : `升级至 ${updateInfo.latest_tag}`}
                    </Button.Label>
                  </Button>
                  {updateInfo.notes_url ? (
                    <Button
                      size="md"
                      variant="secondary"
                      onPress={() =>
                        void Linking.openURL(updateInfo.notes_url).catch(() => undefined)
                      }
                      className="h-[42px] rounded-[10px] px-[12px]"
                    >
                      <Button.Label className="text-[12px]">日志</Button.Label>
                    </Button>
                  ) : null}
                </View>
              ) : null}
            </Card>
          ) : null}
        </View>
      </ScrollView>

      <MobileSheetsHost
        bridge={bridge}
        activeSheet={activeSheet}
        onOpenSheet={setActiveSheet}
        onClose={() => setActiveSheet(null)}
      />
    </SafeAreaView>
  );
}
