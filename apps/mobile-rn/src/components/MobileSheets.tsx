import { PeerPermissionsSchema, pairingState, type QualityPreset } from "@aetherdesk/contracts";
import {
  buildPairUri,
  compactEndpointId,
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  parsePairUri,
  type RuntimeBridge,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import * as Clipboard from "expo-clipboard";
import {
  Alert,
  BottomSheet,
  type BottomSheetRef,
  Button,
  Chip,
  Input,
  ListGroup,
  Separator,
  Switch,
} from "heroui-native";
import {
  CameraIcon,
  CaretDownIcon,
  CaretRightIcon,
  CaretUpIcon,
  CheckIcon,
  CopyIcon,
  DesktopIcon,
  DownloadSimpleIcon,
  FolderSimpleIcon,
  KeyIcon,
  PlugsConnectedIcon,
  PlusIcon,
  QrCodeIcon,
  ShareNetworkIcon,
  TerminalWindowIcon,
  TrashIcon,
} from "phosphor-react-native";
import { type ComponentRef, Fragment, type ReactNode, useEffect, useRef, useState } from "react";
import { Alert as NativeAlert, Pressable, ScrollView, Share, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { accessLabels, desktopAccess } from "../native/AetherNativeBridge";
import { MONO_TEXT_STYLE, useMobileTheme } from "../theme/useMobileTheme";
import { BrandLogo } from "./BrandLogo";
import { QrCameraScannerModal } from "./QrCameraScannerModal";
import { QrMatrixSvg } from "./QrMatrixSvg";

export type MobileSheetKind = "tools" | "control-center" | "whitelist" | "pair" | "my-card" | null;

interface SheetShellProps {
  visible: boolean;
  title: string;
  subtitle?: string;
  onClose: () => void;
  children: ReactNode;
}

/**
 * 100% HeroUI Native BottomSheet wrapper backed by native TrueSheet
 * (UISheetPresentationController on iOS, Material BottomSheet on Android).
 */
function SheetShell({ visible, title, subtitle, onClose, children }: SheetShellProps) {
  const { isDark } = useMobileTheme();
  const insets = useSafeAreaInsets();
  const sheetRef = useRef<BottomSheetRef>(null);
  const scrollRef = useRef<ComponentRef<typeof ScrollView>>(null);
  const presentedRef = useRef(false);

  useEffect(() => {
    if (visible && !presentedRef.current) {
      presentedRef.current = true;
      void sheetRef.current?.present(0, true)?.catch(() => undefined);
    } else if (!visible && presentedRef.current) {
      presentedRef.current = false;
      void sheetRef.current?.dismiss(true)?.catch(() => undefined);
    }
  }, [visible]);

  return (
    <BottomSheet
      ref={sheetRef}
      detents={["auto", 0.85]}
      grabber
      dimmed
      cornerRadius={22}
      backgroundColor={isDark ? "#182133" : "#FFFFFF"}
      scrollableRef={scrollRef}
      onDidDismiss={() => {
        if (presentedRef.current) {
          presentedRef.current = false;
          onClose();
        }
      }}
    >
      <BottomSheet.Content
        className="px-[16px]"
        style={{ paddingBottom: Math.max(insets.bottom, 16) + 8 }}
      >
        <BottomSheet.Header className="mb-[12px] flex-row items-start justify-between gap-[10px]">
          <View className="min-w-0 flex-1">
            <BottomSheet.Title className="text-ad-fg text-[15px] font-semibold" numberOfLines={2}>
              {title}
            </BottomSheet.Title>
            {subtitle ? (
              <BottomSheet.Description className="text-ad-muted mt-[2px] text-[11.5px]">
                {subtitle}
              </BottomSheet.Description>
            ) : null}
          </View>
          <BottomSheet.Close aria-label="关闭弹窗" />
        </BottomSheet.Header>

        <BottomSheet.Body>
          <ScrollView
            ref={scrollRef}
            nestedScrollEnabled
            contentContainerClassName="gap-[12px] pb-[8px]"
          >
            {children}
          </ScrollView>
        </BottomSheet.Body>
      </BottomSheet.Content>
    </BottomSheet>
  );
}

interface MobileSheetsHostProps {
  bridge?: RuntimeBridge;
  activeSheet: MobileSheetKind;
  onOpenSheet?: (sheet: MobileSheetKind) => void;
  onPairSuccess?: (hostLabel: string) => void;
  onClose: () => void;
}

export function MobileSheetsHost({
  bridge,
  activeSheet,
  onOpenSheet,
  onPairSuccess,
  onClose,
}: MobileSheetsHostProps) {
  const { isDark, palette } = useMobileTheme();
  const accentIconColor = isDark ? palette.accentCyan : palette.accent;
  const config = useAetherStore((s) => s.config);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const activeViewer = useAetherStore((s) => s.activeViewer);
  const setShowLiveStatsOverlay = useAetherStore((s) => s.setShowLiveStatsOverlay);
  const setRelayUrl = useAetherStore((s) => s.setRelayUrl);
  const updateHostViewerOverrides = useAetherStore((s) => s.updateHostViewerOverrides);
  const clearHostViewerOverrides = useAetherStore((s) => s.clearHostViewerOverrides);
  const upsertSavedHost = useAetherStore((s) => s.upsertSavedHost);
  const upsertAllowedPeer = useAetherStore((s) => s.upsertAllowedPeer);
  const removeAllowedPeer = useAetherStore((s) => s.removeAllowedPeer);
  const setSelectedHostId = useAetherStore((s) => s.setSelectedHostId);
  const localEndpointId = useAetherStore((s) => s.agentHub.local_endpoint_id);

  const [pairUriInput, setPairUriInput] = useState("");
  const [peerIdInput, setPeerIdInput] = useState("");
  const [peerLabelInput, setPeerLabelInput] = useState("");
  const [toolNotice, setToolNotice] = useState<string | null>(null);
  const [cardQrExpanded, setCardQrExpanded] = useState(false);
  const [copiedUri, setCopiedUri] = useState(false);
  const [scannerOpen, setScannerOpen] = useState(false);

  const isPairSheetVisible = activeSheet === "pair" || activeSheet === "my-card";

  useEffect(() => {
    if (activeSheet === "my-card") {
      setCardQrExpanded(true);
    } else if (activeSheet === "pair") {
      setCardQrExpanded(false);
    }
  }, [activeSheet]);

  const hostId = activeViewer?.host_id ?? selectedHostId ?? config.saved_hosts[0]?.id ?? "";
  const host = config.saved_hosts.find((h) => h.id === hostId);
  const eff = host
    ? resolveEffectiveViewerSettings(extractDefaultViewerSettings(config), host.viewer_overrides)
    : null;
  const hasOv = hasAnyHostOverride(host?.viewer_overrides);
  const isEditingActiveSession = useAetherStore((s) =>
    s.suspendedSessions.some((pod) => pod.kind === "remote" && pod.hostId === hostId),
  );

  const directAddr = hostStatus.state === "listening" ? (hostStatus.direct_addrs[0] ?? "") : "";

  const hasValidLocalId = /^[0-9a-fA-F]{64}$/.test(localEndpointId);
  const shareUri = hasValidLocalId
    ? buildPairUri({
        endpoint_id: localEndpointId,
        label: config.device_name,
        direct_addr: directAddr,
        relay_url: config.relay_url,
        mac_address: "",
      })
    : "正在初始化本机 Ed25519 零信任身份…";

  const applying = useRef(false);
  const [controlError, setControlError] = useState("");
  const handleUpdateOverride = async (
    patch: Partial<{
      privacy_screen: boolean;
      view_only: boolean;
      quality_preset: QualityPreset;
      target_fps: number;
    }> | null,
  ) => {
    if (!host || applying.current) return;
    applying.current = true;
    setControlError("");
    try {
      if (isEditingActiveSession && bridge?.updateSessionOverrides) {
        await bridge.updateSessionOverrides(
          patch ?? {
            quality_preset: config.quality_preset,
            target_fps: config.target_fps,
            view_only: false,
            privacy_screen: false,
          },
        );
      }
      if (patch) updateHostViewerOverrides(host.id, patch);
      else clearHostViewerOverrides(host.id);
    } catch (error) {
      setControlError(String(error));
    } finally {
      applying.current = false;
    }
  };

  const importPairUri = (rawUri: string): boolean => {
    const clean = rawUri.trim();
    if (!clean) return false;
    try {
      const parsed = parsePairUri(clean);
      const label = parsed.label || `Peer ${parsed.endpoint_id.slice(0, 6)}`;
      if (parsed.relay_url && !config.relay_url) {
        setRelayUrl(parsed.relay_url);
      }
      upsertSavedHost({
        id: parsed.endpoint_id,
        label,
        direct_addr: parsed.direct_addr ?? "",
        mac_address: parsed.mac_address ?? "",
        last_os: "Desktop",
        viewer_overrides: {},
        agent_discovery_enabled: true,
      });
      setSelectedHostId(parsed.endpoint_id);
      setPairUriInput("");
      setToolNotice(null);
      setScannerOpen(false);
      onClose();
      onPairSuccess?.(label);
      void (async () => {
        await bridge?.saveConfig(useAetherStore.getState().config).catch(() => undefined);
        await bridge?.probeHosts?.();
      })();
      return true;
    } catch {
      setToolNotice("请输入有效的 aether://connect?... 配对链接");
      return false;
    }
  };

  const handleImportPair = () => {
    importPairUri(pairUriInput);
  };

  const handleCopyShareUri = async () => {
    if (!hasValidLocalId) return;
    await Clipboard.setStringAsync(shareUri).catch(() => undefined);
    setCopiedUri(true);
    setTimeout(() => setCopiedUri(false), 1800);
  };

  const handleShareUri = async () => {
    if (!hasValidLocalId) return;
    await Share.share({
      title: `${config.device_name} · AetherDesk 配对名片`,
      message: shareUri,
    }).catch(() => undefined);
  };

  const handleLaunchCameraScanner = () => {
    setToolNotice(null);
    onClose();
    setTimeout(() => {
      setScannerOpen(true);
    }, 180);
  };

  const confirmPeer = (raw: string, label: string) => {
    const id = raw.trim().toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(id) || id === localEndpointId.toLowerCase()) {
      setToolNotice("请核对对方的 64 位设备 ID");
      return;
    }
    const existing = config.allowed_peers.find((p) => p.id.toLowerCase() === id);
    if (existing && (pairingState(existing) === "expired" || existing.bound_nic_mac)) {
      setToolNotice("旧记录已过期或绑定网卡，核对身份并解除原配对后再添加");
      return;
    }
    NativeAlert.alert(
      "允许此设备连接本机？",
      id +
        "\n配对长期有效，允许对方使用本机支持的全部连接服务，包括共享屏幕与操作本机。仍需系统权限，随时可解除。反向连接单独确认。",
      [
        { text: "取消", style: "cancel" },
        {
          text: "确认配对",
          onPress: () => {
            const current = useAetherStore.getState();
            if (
              current.hostStatus.state !== "stopped" ||
              current.config.allowed_peers !== config.allowed_peers
            ) {
              setToolNotice("请停止被控并重新核对设备后配对");
              return;
            }
            upsertAllowedPeer({
              ...existing,
              id: existing?.id ?? id,
              label: label.trim() || existing?.label || `Peer ${id.slice(0, 6)}`,
              permissions: PeerPermissionsSchema.parse(
                existing && existing.expires_at_unix == null
                  ? {
                      power_control: existing.permissions.power_control,
                      audit_read: existing.permissions.audit_read,
                    }
                  : {},
              ),
              expires_at_unix: null,
              granted_at_unix: Math.floor(Date.now() / 1000),
            });
            setPeerIdInput("");
            setPeerLabelInput("");
            setToolNotice(null);
          },
        },
      ],
    );
  };

  return (
    <>
      {/* 1. Converged Low-Frequency Tools Sheet */}
      <SheetShell
        visible={activeSheet === "tools"}
        title="高级工具"
        subtitle="功能预览，暂不执行远程操作"
        onClose={() => {
          setToolNotice(null);
          onClose();
        }}
      >
        <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
          <ListGroup.Item
            onPress={() => setToolNotice("终端预览，尚未建立连接。")}
            className="min-h-[52px] px-[13px] py-[10px]"
          >
            <ListGroup.ItemPrefix>
              <TerminalWindowIcon size={18} weight="regular" color={accentIconColor} />
            </ListGroup.ItemPrefix>
            <ListGroup.ItemContent>
              <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                无画面 PTY 终端
              </ListGroup.ItemTitle>
              <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                低功耗直连远端 Shell
              </ListGroup.ItemDescription>
            </ListGroup.ItemContent>
            <ListGroup.ItemSuffix>
              <CaretRightIcon size={14} weight="regular" color={palette.muted} />
            </ListGroup.ItemSuffix>
          </ListGroup.Item>

          <Separator />

          <ListGroup.Item
            onPress={() => setToolNotice("转发预览，未创建端口映射。")}
            className="min-h-[52px] px-[13px] py-[10px]"
          >
            <ListGroup.ItemPrefix>
              <PlugsConnectedIcon size={18} weight="regular" color={palette.success} />
            </ListGroup.ItemPrefix>
            <ListGroup.ItemContent>
              <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                端口转发隧道
              </ListGroup.ItemTitle>
              <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                通过加密隧道访问远端端口
              </ListGroup.ItemDescription>
            </ListGroup.ItemContent>
            <ListGroup.ItemSuffix>
              <CaretRightIcon size={14} weight="regular" color={palette.muted} />
            </ListGroup.ItemSuffix>
          </ListGroup.Item>

          <Separator />

          <ListGroup.Item
            onPress={() => setToolNotice("文件传输预览，未读取远端文件。")}
            className="min-h-[52px] px-[13px] py-[10px]"
          >
            <ListGroup.ItemPrefix>
              <FolderSimpleIcon size={18} weight="regular" color={accentIconColor} />
            </ListGroup.ItemPrefix>
            <ListGroup.ItemContent>
              <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                远端文件传输
              </ListGroup.ItemTitle>
              <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                直通 QUIC 双向传文件
              </ListGroup.ItemDescription>
            </ListGroup.ItemContent>
            <ListGroup.ItemSuffix>
              <CaretRightIcon size={14} weight="regular" color={palette.muted} />
            </ListGroup.ItemSuffix>
          </ListGroup.Item>

          <Separator />

          <ListGroup.Item
            onPress={() => setToolNotice("诊断导出预览，未生成文件。")}
            className="min-h-[52px] px-[13px] py-[10px]"
          >
            <ListGroup.ItemPrefix>
              <DownloadSimpleIcon size={18} weight="regular" color={palette.warn} />
            </ListGroup.ItemPrefix>
            <ListGroup.ItemContent>
              <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                导出脱敏诊断包与审计日志
              </ListGroup.ItemTitle>
              <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                查看诊断与审计信息
              </ListGroup.ItemDescription>
            </ListGroup.ItemContent>
            <ListGroup.ItemSuffix>
              <CaretRightIcon size={14} weight="regular" color={palette.muted} />
            </ListGroup.ItemSuffix>
          </ListGroup.Item>
        </ListGroup>

        {toolNotice ? (
          <Alert status="accent" className="rounded-[10px] p-[10px]">
            <Alert.Content>
              <Alert.Description className="text-[12px] font-medium">
                {toolNotice}
              </Alert.Description>
            </Alert.Content>
          </Alert>
        ) : null}
      </SheetShell>

      {/* 2. Per-Host Viewer Overrides Control Center Sheet */}
      <SheetShell
        visible={activeSheet === "control-center"}
        title={host ? `单机覆写 · ${host.label || compactEndpointId(host.id)}` : "控制中心"}
        subtitle="调整仅保存在控制端此设备覆盖记录，绝不修改被控端原始配置"
        onClose={onClose}
      >
        {host && eff ? (
          <>
            <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
              <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
                <ListGroup.ItemContent>
                  <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                    防窥黑屏
                  </ListGroup.ItemTitle>
                  <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                    锁定远端物理键鼠并遮罩屏幕
                  </ListGroup.ItemDescription>
                </ListGroup.ItemContent>
                <ListGroup.ItemSuffix>
                  <Switch
                    isSelected={eff.privacy_screen}
                    onSelectedChange={(v) => handleUpdateOverride({ privacy_screen: v })}
                  />
                </ListGroup.ItemSuffix>
              </ListGroup.Item>

              <Separator />

              <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
                <ListGroup.ItemContent>
                  <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                    只读观察模式
                  </ListGroup.ItemTitle>
                  <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                    仅观看画面，屏蔽控制输入
                  </ListGroup.ItemDescription>
                </ListGroup.ItemContent>
                <ListGroup.ItemSuffix>
                  <Switch
                    isSelected={eff.view_only}
                    onSelectedChange={(v) => handleUpdateOverride({ view_only: v })}
                  />
                </ListGroup.ItemSuffix>
              </ListGroup.Item>

              <Separator />

              <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
                <ListGroup.ItemContent>
                  <ListGroup.ItemTitle className="text-ad-fg text-[13px] font-medium">
                    右下角 8 行遥测浮层
                  </ListGroup.ItemTitle>
                  <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                    半透明不挡触控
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

            <View className="gap-[6px]">
              <Text className="text-ad-muted px-[4px] text-[11px] font-medium">画质编码预设</Text>
              <View className="flex-row gap-[8px]">
                {(["Smooth", "CodingSharp", "BandwidthSaver"] as QualityPreset[]).map((q) => (
                  <Button
                    key={q}
                    size="sm"
                    variant={eff.quality_preset === q ? "primary" : "secondary"}
                    onPress={() => handleUpdateOverride({ quality_preset: q })}
                    className="h-[38px] flex-1 rounded-[9px]"
                  >
                    <Button.Label>
                      {q === "Smooth" ? "流畅" : q === "CodingSharp" ? "锐利" : "省流"}
                    </Button.Label>
                  </Button>
                ))}
              </View>
            </View>

            <View className="gap-[6px]">
              <Text className="text-ad-muted px-[4px] text-[11px] font-medium">
                目标帧率 · {eff.target_fps} FPS
              </Text>
              <View className="flex-row gap-[8px]">
                {[15, 30, 60].map((fps) => (
                  <Button
                    key={fps}
                    size="sm"
                    variant={eff.target_fps === fps ? "primary" : "secondary"}
                    onPress={() => void handleUpdateOverride({ target_fps: fps })}
                    className="h-[38px] flex-1 rounded-[9px]"
                  >
                    <Button.Label style={MONO_TEXT_STYLE}>{fps} FPS</Button.Label>
                  </Button>
                ))}
              </View>
            </View>
            {controlError ? (
              <Text accessibilityRole="alert" className="text-ad-danger text-[13px]">
                {controlError}
              </Text>
            ) : null}

            {hasOv ? (
              <Button
                size="md"
                variant="secondary"
                onPress={() => void handleUpdateOverride(null)}
                className="h-[44px] w-full rounded-[11px]"
              >
                <Button.Label>清除覆写，恢复沿用被控端默认</Button.Label>
              </Button>
            ) : null}

            <Button
              size="lg"
              variant="primary"
              onPress={onClose}
              className="h-[48px] w-full rounded-[11px]"
            >
              <Button.Label>完成</Button.Label>
            </Button>
          </>
        ) : null}
      </SheetShell>

      {/* 3. Authorized Whitelist Sheet */}
      <SheetShell
        visible={activeSheet === "whitelist"}
        title={`允许连接本机的设备（${config.allowed_peers.length} 台）`}
        subtitle="请先停止被控，再确认配对。Android 触控需要系统无障碍服务。"
        onClose={() => {
          setToolNotice(null);
          onClose();
        }}
      >
        {config.allowed_peers.length > 0 ? (
          <ListGroup className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
            {config.allowed_peers.map((peer, idx) => (
              <Fragment key={peer.id}>
                {idx > 0 ? <Separator /> : null}
                <ListGroup.Item disabled className="min-h-[52px] px-[13px] py-[10px]">
                  <ListGroup.ItemPrefix>
                    <DesktopIcon size={18} weight="regular" color={accentIconColor} />
                  </ListGroup.ItemPrefix>
                  <ListGroup.ItemContent>
                    <ListGroup.ItemTitle
                      className="text-ad-fg text-[13px] font-medium"
                      numberOfLines={1}
                    >
                      {peer.label || compactEndpointId(peer.id)}
                    </ListGroup.ItemTitle>
                    <ListGroup.ItemDescription className="text-ad-muted text-[11px]">
                      {compactEndpointId(peer.id)}
                    </ListGroup.ItemDescription>
                  </ListGroup.ItemContent>
                  <ListGroup.ItemSuffix className="flex-row items-center gap-[6px]">
                    <Chip size="sm" variant="soft" color="default">
                      <Chip.Label className="text-[11px]">
                        {accessLabels[desktopAccess(peer)]}
                      </Chip.Label>
                    </Chip>
                    {pairingState(peer) === "restricted" && !peer.bound_nic_mac && (
                      <Button
                        size="sm"
                        variant="secondary"
                        onPress={() => confirmPeer(peer.id, peer.label)}
                      >
                        <Button.Label>更新配对</Button.Label>
                      </Button>
                    )}
                    <Button
                      isIconOnly
                      size="sm"
                      variant="ghost"
                      aria-label="解除配对"
                      onPress={() => removeAllowedPeer(peer.id)}
                      className="h-[28px] w-[28px] rounded-[7px]"
                    >
                      <TrashIcon size={14} weight="regular" color={palette.danger} />
                    </Button>
                  </ListGroup.ItemSuffix>
                </ListGroup.Item>
              </Fragment>
            ))}
          </ListGroup>
        ) : (
          <Alert status="default" className="rounded-[12px] p-[10px]">
            <Alert.Content>
              <Alert.Description className="text-[12px]">
                暂无授权。请选择已保存设备或粘贴公钥。
              </Alert.Description>
            </Alert.Content>
          </Alert>
        )}

        {config.saved_hosts.some((h) => !config.allowed_peers.some((p) => p.id === h.id)) ? (
          <View className="gap-[6px]">
            <Text className="text-ad-muted px-[4px] text-[11px] font-medium">
              从已保存设备选择并核对
            </Text>
            <View className="flex-row flex-wrap gap-[6px]">
              {config.saved_hosts
                .filter((h) => !config.allowed_peers.some((p) => p.id === h.id))
                .map((h) => (
                  <Button
                    key={h.id}
                    size="sm"
                    variant="secondary"
                    onPress={() => confirmPeer(h.id, h.label)}
                    aria-label={`配对设备 ${h.label} ${h.id}`}
                    className="h-[32px] max-w-full flex-row items-center gap-[6px] rounded-[8px] px-[10px]"
                  >
                    <PlusIcon size={14} weight="regular" color={accentIconColor} />
                    {h.label ? (
                      <Button.Label className="min-w-0 shrink text-[11.5px]" numberOfLines={1}>
                        {h.label}
                      </Button.Label>
                    ) : null}
                    <Button.Label className="shrink-0 font-mono text-[11px]" numberOfLines={1}>
                      {compactEndpointId(h.id)}
                    </Button.Label>
                  </Button>
                ))}
            </View>
          </View>
        ) : null}

        <View className="gap-[8px]">
          <Input
            value={peerIdInput}
            onChangeText={setPeerIdInput}
            placeholder="粘贴对方 64 位 Ed25519 Endpoint ID…"
            className="h-[42px] rounded-[9px]"
          />
          <Input
            value={peerLabelInput}
            onChangeText={setPeerLabelInput}
            placeholder="备注名称（可选，如 Windows 工作站）"
            className="h-[42px] rounded-[9px]"
          />
          {toolNotice ? (
            <Alert status="danger" className="rounded-[10px] p-[10px]">
              <Alert.Content>
                <Alert.Description className="text-[11.5px]">{toolNotice}</Alert.Description>
              </Alert.Content>
            </Alert>
          ) : null}
          <Button
            size="md"
            variant="secondary"
            onPress={() => confirmPeer(peerIdInput, peerLabelInput)}
            className="h-[42px] w-full rounded-[10px]"
          >
            <Button.Label>核对并配对</Button.Label>
          </Button>
        </View>

        <Button
          size="lg"
          variant="primary"
          onPress={onClose}
          className="h-[48px] w-full flex-row items-center justify-center gap-[6px] rounded-[11px]"
        >
          <KeyIcon size={16} weight="regular" color="#FFFFFF" />
          <Button.Label>完成管理</Button.Label>
        </Button>
      </SheetShell>

      {/* 4. QR Share & Pair Sheet */}
      <SheetShell
        visible={isPairSheetVisible}
        title="扫码配对与本机名片"
        subtitle="展示本机二维码供对方扫描，或使用相机扫描添加设备"
        onClose={() => {
          setToolNotice(null);
          onClose();
        }}
      >
        {/* Expandable Self Business Card with crisp vector QR code */}
        <View className="border-ad-border bg-ad-surface overflow-hidden rounded-[14px] border">
          <Pressable
            accessibilityRole="button"
            accessibilityLabel={`${config.device_name}，本机配对二维码`}
            accessibilityState={{ expanded: cardQrExpanded }}
            onPress={() => setCardQrExpanded((prev) => !prev)}
            className="active:bg-ad-accent-soft min-h-[64px] flex-row items-center gap-[10px] px-[14px] py-[11px]"
          >
            <BrandLogo size={38} />
            <View className="min-w-0 flex-1">
              <Text className="text-ad-fg text-[13.5px] font-medium" numberOfLines={1}>
                {config.device_name}
              </Text>
              <Text
                style={MONO_TEXT_STYLE}
                className="text-ad-muted mt-[2px] text-[10.5px]"
                numberOfLines={1}
              >
                {hasValidLocalId ? compactEndpointId(localEndpointId) : "正在初始化设备身份…"}
              </Text>
            </View>
            <QrCodeIcon size={18} weight="regular" color={accentIconColor} />
            {cardQrExpanded ? (
              <CaretUpIcon size={14} weight="regular" color={palette.muted} />
            ) : (
              <CaretDownIcon size={14} weight="regular" color={palette.muted} />
            )}
          </Pressable>

          {cardQrExpanded ? (
            <View className="gap-[10px] px-[14px] pb-[14px]">
              <View className="items-center pt-[4px]">
                <View className="items-center justify-center rounded-[11px] bg-white p-[12px]">
                  {hasValidLocalId ? (
                    <QrMatrixSvg value={shareUri} size={196} />
                  ) : (
                    <View className="h-[196px] w-[196px] items-center justify-center gap-[8px]">
                      <BrandLogo size={44} />
                      <Text className="text-[11.5px] text-slate-500">身份初始化中…</Text>
                    </View>
                  )}
                </View>
                <Text
                  style={MONO_TEXT_STYLE}
                  className="text-ad-muted mt-[8px] text-center text-[10px]"
                  numberOfLines={2}
                >
                  {shareUri}
                </Text>
              </View>

              <View className="flex-row gap-[8px]">
                <Button
                  size="sm"
                  variant="secondary"
                  isDisabled={!hasValidLocalId}
                  onPress={() => void handleCopyShareUri()}
                  className="h-[36px] flex-1 flex-row items-center justify-center gap-[5px] rounded-[9px]"
                >
                  {copiedUri ? (
                    <CheckIcon size={14} weight="regular" color={palette.success} />
                  ) : (
                    <CopyIcon size={14} weight="regular" color={accentIconColor} />
                  )}
                  <Button.Label className="text-[12px] font-medium">
                    {copiedUri ? "已复制链接" : "复制配对链接"}
                  </Button.Label>
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  isDisabled={!hasValidLocalId}
                  onPress={() => void handleShareUri()}
                  className="h-[36px] flex-1 flex-row items-center justify-center gap-[5px] rounded-[9px]"
                >
                  <ShareNetworkIcon size={14} weight="regular" color={accentIconColor} />
                  <Button.Label className="text-[12px] font-medium">系统分享</Button.Label>
                </Button>
              </View>
            </View>
          ) : null}
        </View>

        {/* Primary Camera QR Scanner CTA */}
        <Button
          size="lg"
          variant="primary"
          onPress={handleLaunchCameraScanner}
          className="h-[48px] w-full flex-row items-center justify-center gap-[7px] rounded-[11px]"
        >
          <CameraIcon size={18} weight="regular" color="#FFFFFF" />
          <Button.Label>打开相机扫描设备二维码</Button.Label>
        </Button>

        <Separator />

        {/* Fallback Manual Link Input */}
        <View className="gap-[8px]">
          <Text className="text-ad-fg text-[12.5px] font-medium">
            或手动粘贴对方配对链接添加设备
          </Text>
          <Input
            value={pairUriInput}
            onChangeText={setPairUriInput}
            placeholder="aether://connect?id=..."
            className="h-[44px] rounded-[9px]"
          />
          {toolNotice ? (
            <Alert status="danger" className="rounded-[10px] p-[10px]">
              <Alert.Content>
                <Alert.Description className="text-[11.5px]">{toolNotice}</Alert.Description>
              </Alert.Content>
            </Alert>
          ) : null}
          <Button
            size="md"
            variant="secondary"
            onPress={handleImportPair}
            className="h-[44px] w-full rounded-[10px]"
          >
            <Button.Label>通过链接添加信任设备</Button.Label>
          </Button>
        </View>
      </SheetShell>

      {/* Full-Screen Native Camera QR Scanner Modal (mounted outside TrueSheet to avoid Android z-order issues) */}
      <QrCameraScannerModal
        visible={scannerOpen}
        onClose={() => setScannerOpen(false)}
        onShowMyCard={() => {
          setScannerOpen(false);
          setTimeout(() => {
            onOpenSheet?.("my-card");
          }, 160);
        }}
        onScannedUri={(uri) => {
          importPairUri(uri);
        }}
      />
    </>
  );
}
