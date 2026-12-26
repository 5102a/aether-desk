import type { PerHostViewerOverrides, QualityPreset } from "@aetherdesk/contracts";
import {
  buildPairUri,
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  parsePairUri,
  type RuntimeBridge,
  resolveEffectiveViewerSettings,
  useAetherStore,
} from "@aetherdesk/core";
import {
  Button,
  Card,
  Chip,
  Input,
  Modal,
  Separator,
  Switch,
  ToggleButton,
  ToggleButtonGroup,
} from "@heroui/react";
import { Copy, Plus, Power, QrCode, ShieldCheck, SlidersHorizontal } from "@phosphor-icons/react";
import QRCode from "qrcode";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { DEMO_LOCAL_ENDPOINT_ID, isTauriRuntime } from "../bridge/desktop-bridge";
import { queuePairing } from "../bridge/pairing";
import { notify } from "../components/Notifications";
import { BrandLogo } from "./BrandLogo";
import { MacHostAccess } from "./MacHostAccess";
import { NearbyDevices, NearbyVisibility } from "./NearbyDevices";

/**
 * Track whether the user is actively navigating via keyboard (Tab / Arrow keys)
 * so pointer-driven modal closes don't leave a sticky focus ring on topbar triggers.
 */
let keyboardNavActive = false;
let modalityListenersBound = false;

export function ensureModalityTracking() {
  if (modalityListenersBound || typeof window === "undefined") return;
  modalityListenersBound = true;
  window.addEventListener(
    "pointerdown",
    () => {
      keyboardNavActive = false;
    },
    { capture: true, passive: true },
  );
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Tab" || e.key.startsWith("Arrow")) {
        keyboardNavActive = true;
      }
    },
    { capture: true },
  );
}

export function blurRestoredPointerFocus() {
  if (keyboardNavActive || typeof document === "undefined") return;
  const clear = () => {
    const active = document.activeElement;
    if (active instanceof HTMLElement && active !== document.body) {
      active.blur();
    }
  };
  clear();
  if (typeof requestAnimationFrame === "function") {
    requestAnimationFrame(clear);
  }
}

interface AetherModalProps {
  open: boolean;
  onClose: () => void;
  title: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
}

/**
 * Official HeroUI v3 Modal wrapper with blur backdrop, scroll containment,
 * CloseTrigger, and pointer-modality focus cleanup.
 */
export function AetherModal({ open, onClose, title, children, footer }: AetherModalProps) {
  useEffect(() => {
    ensureModalityTracking();
  }, []);

  const handleOpenChange = (nextOpen: boolean) => {
    if (!nextOpen) {
      onClose();
      blurRestoredPointerFocus();
    }
  };

  return (
    <Modal.Backdrop isOpen={open} onOpenChange={handleOpenChange} variant="blur" isDismissable>
      <Modal.Container placement="center" size="md" scroll="inside">
        <Modal.Dialog className="border-ad-border rounded-[18px] border p-[18px]">
          <Modal.CloseTrigger />
          <Modal.Header className="min-w-0 pr-[28px] pb-[8px]">
            <Modal.Heading className="text-ad-fg flex min-w-0 items-center gap-[8px] text-[15px] font-semibold">
              {title}
            </Modal.Heading>
          </Modal.Header>
          <Separator />
          <Modal.Body className="aether-scroll flex flex-col gap-[12px] py-[14px]">
            {children}
          </Modal.Body>
          {footer ? (
            <>
              <Separator />
              <Modal.Footer className="justify-between pt-[12px]">{footer}</Modal.Footer>
            </>
          ) : null}
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}

export function PairDeviceModal({
  open,
  onClose,
  bridge,
}: {
  open: boolean;
  onClose: () => void;
  bridge: RuntimeBridge;
}) {
  const native = isTauriRuntime();
  const [starting, setStarting] = useState(false);
  const start = async () => {
    setStarting(true);
    try {
      const status = await bridge.startHost();
      useAetherStore.getState().setHostStatus(status);
      if (status.state === "error") notify(status.message, "error");
    } catch (err) {
      notify(String(err), "error");
    } finally {
      setStarting(false);
    }
  };
  const deviceName = useAetherStore((s) => s.config.device_name);
  const relayUrl = useAetherStore((s) => s.config.relay_url);
  const setRelayUrl = useAetherStore((s) => s.setRelayUrl);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  const endpointId =
    useAetherStore((s) => s.agentHub.local_endpoint_id) ||
    (isTauriRuntime() ? "" : DEMO_LOCAL_ENDPOINT_ID);
  const upsertSavedHost = useAetherStore((s) => s.upsertSavedHost);
  const setSelectedHostId = useAetherStore((s) => s.setSelectedHostId);

  const [qrDataUrl, setQrDataUrl] = useState<string>("");
  const [pairInput, setPairInput] = useState("");
  const directAddr = hostStatus.state === "listening" ? (hostStatus.direct_addrs[0] ?? "") : "";

  const hasValidEndpointId = /^[0-9a-fA-F]{64}$/.test(endpointId);
  const shareUri =
    hasValidEndpointId && hostStatus.state === "listening"
      ? buildPairUri({
          endpoint_id: endpointId,
          label: deviceName,
          direct_addr: directAddr,
          relay_url: relayUrl,
          mac_address: "",
        })
      : "";

  useEffect(() => {
    setQrDataUrl("");
    if (!open || !shareUri) return;
    let active = true;
    void QRCode.toDataURL(shareUri, { width: 128, margin: 1 })
      .then((url) => {
        if (active) setQrDataUrl(url);
      })
      .catch(() => {
        if (active) notify("二维码生成失败，请复制配对链接", "error");
      });
    return () => {
      active = false;
    };
  }, [open, shareUri]);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(shareUri);
      notify("已复制共享链接", "success");
    } catch {
      notify("复制失败，请手动复制共享链接", "error");
    }
  };

  const handleImportUri = (uri: string) => {
    const trimmed = uri.trim();
    if (!trimmed) return;
    try {
      const parsed = parsePairUri(trimmed);
      if (parsed.endpoint_id.toLowerCase() === endpointId.toLowerCase()) {
        notify("不能添加本机", "error");
        return;
      }
      const cfg = useAetherStore.getState().config;
      const existing = cfg.saved_hosts.find(
        (h) => h.id.toLowerCase() === parsed.endpoint_id.toLowerCase(),
      );
      if (parsed.relay_url && !relayUrl && !cfg.backup_relay_urls.length) {
        const url = new URL(parsed.relay_url);
        if (!["https:", "http:"].includes(url.protocol) || url.username || url.password)
          throw new Error("中继地址无效");
        setRelayUrl(parsed.relay_url);
      }
      const id = existing?.id ?? parsed.endpoint_id.toLowerCase();
      queuePairing(id);
      upsertSavedHost(
        existing
          ? { ...existing, direct_addr: parsed.direct_addr || existing.direct_addr }
          : {
              id,
              label: parsed.label || `Peer ${parsed.endpoint_id.slice(0, 6)}`,
              direct_addr: parsed.direct_addr ?? "",
              mac_address: parsed.mac_address ?? "",
              last_os: "Desktop",
              viewer_overrides: {},
              agent_discovery_enabled: false,
            },
      );
      setSelectedHostId(id);
      useAetherStore.getState().setActiveTab("workbench");
      setPairInput("");

      onClose();
      blurRestoredPointerFocus();
    } catch {
      notify("请输入有效的 aether://connect?... 共享配对链接", "error");
    }
  };

  return (
    <AetherModal
      open={open}
      onClose={onClose}
      title={
        <>
          <QrCode size={17} weight="regular" className="text-ad-accent" />
          添加设备
        </>
      }
    >
      {native && open && <NearbyDevices onAdd={handleImportUri} />}
      <div className="flex flex-col gap-[6px]">
        <label htmlFor="pair-uri-input" className="text-ad-fg text-[12.5px] font-medium">
          {native ? "或粘贴对方的配对链接" : "粘贴对方的配对链接"}
        </label>
        <div className="flex items-center gap-[8px]">
          <Input
            id="pair-uri-input"
            value={pairInput}
            onChange={(e) => setPairInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) handleImportUri(pairInput);
            }}
            placeholder="aether://connect?id=..."
            className="min-w-0 flex-1"
          />
          <Button
            size="sm"
            variant="secondary"
            isDisabled={!pairInput.trim()}
            onPress={() => handleImportUri(pairInput)}
          >
            <Plus size={14} weight="regular" />
            {native ? "添加并申请" : "添加"}
          </Button>
        </div>
      </div>
      <Separator />
      <div className="flex flex-col gap-[8px]">
        <div className="text-ad-fg text-[13.5px] font-semibold">让对方连接本机</div>
        {hostStatus.state === "listening" ? (
          <>
            {native && open && <NearbyVisibility />}
            {native && open && <MacHostAccess warningsOnly />}
            <details className="text-ad-fg-2 text-[12px]">
              <summary className="cursor-pointer">本机配对链接和二维码</summary>
              <div className="mt-[8px] flex items-center gap-[12px]">
                <Card className="border-ad-border flex h-[120px] w-[120px] shrink-0 items-center justify-center rounded-[12px] border bg-white p-[6px]">
                  {qrDataUrl ? (
                    <img
                      src={qrDataUrl}
                      alt="AetherDesk 本机配对二维码"
                      className="h-full w-full"
                    />
                  ) : (
                    <BrandLogo size={36} />
                  )}
                </Card>
                <div className="flex min-w-0 flex-1 flex-col items-start gap-[6px]">
                  <code className="text-[10.5px] break-all select-text">
                    {shareUri || "正在读取本机身份…"}
                  </code>
                  <Button size="sm" variant="secondary" isDisabled={!shareUri} onPress={handleCopy}>
                    <Copy size={14} weight="regular" />
                    复制本机配对链接
                  </Button>
                </div>
              </div>
            </details>
          </>
        ) : hostStatus.state === "connected" ? (
          <p className="text-ad-muted m-0 text-[12px]">本机正在被控，结束当前会话后可再次分享。</p>
        ) : (
          <div className="flex items-center justify-between gap-[8px]">
            <p className="text-ad-muted m-0 text-[12px]">
              开启后可接收申请。关闭此窗口后被控服务会继续运行。
            </p>
            <Button
              size="sm"
              variant="secondary"
              isPending={starting || hostStatus.state === "starting"}
              onPress={() => void start()}
            >
              <Power weight="regular" size={14} />
              开启本机被控
            </Button>
          </div>
        )}
        <div className="text-ad-muted text-[11px]">本机设备 ID · 请与对方核对</div>
        <code className="text-ad-fg-2 text-[11px] break-all select-text">
          {endpointId || "正在读取本机身份…"}
        </code>
      </div>
    </AetherModal>
  );
}

// null explicitly restores the baseline. A preference update is a full snapshot,
// while privacy and input mode are separate commands with physical side effects.
export async function applyControlCenterOverride(
  hostId: string,
  patch: PerHostViewerOverrides | null,
  bridge?: Pick<RuntimeBridge, "updateSessionOverrides">,
) {
  const store = useAetherStore.getState();
  const host = store.config.saved_hosts.find((item) => item.id === hostId);
  if (!host) throw new Error("设备不存在");
  if (store.activeViewer?.host_id === hostId) {
    if (!bridge?.updateSessionOverrides) throw new Error("当前会话不支持实时调整");
    const access = store.activeViewer.desktop_access;
    if (patch?.view_only === false && access?.input_control === false)
      throw new Error("对方仅允许查看，不能开启远程键鼠");
    const previous = host.viewer_overrides;
    const defaults = extractDefaultViewerSettings(store.config);
    const next = patch ? { ...previous, ...patch } : {};
    const effective = resolveEffectiveViewerSettings(defaults, next);
    const preferences: PerHostViewerOverrides = {
      quality_preset: effective.quality_preset,
      target_fps: effective.target_fps,
      enable_audio: access?.audio !== false && effective.enable_audio,
      enable_clipboard_sync: access?.clipboard !== false && effective.enable_clipboard_sync,
    };
    if (patch ? patch.view_only != null : previous.view_only != null) {
      preferences.view_only = access?.input_control === false || effective.view_only;
    }
    if (
      patch
        ? patch.privacy_screen != null
        : previous.privacy_screen != null && previous.privacy_screen !== defaults.privacy_screen
    ) {
      if (access?.privacy_screen !== false) preferences.privacy_screen = effective.privacy_screen;
    }
    await bridge.updateSessionOverrides(preferences);
    if (useAetherStore.getState().activeViewer?.host_id !== hostId) {
      throw new Error("远控会话已切换，未保存覆写");
    }
  }
  if (patch) store.updateHostViewerOverrides(hostId, patch);
  else store.clearHostViewerOverrides(hostId);
}

export function ControlCenterModal({
  bridge,
  open,
  onClose,
}: {
  bridge?: RuntimeBridge;
  open: boolean;
  onClose: () => void;
}) {
  const config = useAetherStore((s) => s.config);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const activeViewer = useAetherStore((s) => s.activeViewer);
  const immersiveMinimalDot = useAetherStore((s) => s.immersiveMinimalDot);
  const setImmersiveMinimalDot = useAetherStore((s) => s.setImmersiveMinimalDot);
  const setShowLiveStatsOverlay = useAetherStore((s) => s.setShowLiveStatsOverlay);
  const busy = useRef(false);
  const [pending, setPending] = useState(false);

  const supported = !activeViewer || !!bridge?.updateSessionOverrides;
  const disabled = pending || !supported;
  const access = activeViewer?.desktop_access;
  const forcedViewOnly = access?.input_control === false;

  const hostId = activeViewer?.host_id ?? selectedHostId ?? config.saved_hosts[0]?.id ?? "";
  const host = config.saved_hosts.find((h) => h.id === hostId);
  if (!host) return null;

  const eff = resolveEffectiveViewerSettings(
    extractDefaultViewerSettings(config),
    host.viewer_overrides,
  );
  const hasOv = hasAnyHostOverride(host.viewer_overrides);

  const applyOverride = async (patch: PerHostViewerOverrides | null) => {
    if (busy.current || !supported) return;
    busy.current = true;
    setPending(true);

    try {
      await applyControlCenterOverride(hostId, patch, bridge);
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err), "error");
    } finally {
      busy.current = false;
      setPending(false);
    }
  };

  return (
    <AetherModal
      open={open}
      onClose={onClose}
      title={
        <>
          <SlidersHorizontal size={17} weight="regular" className="text-ad-accent" />
          <span className="min-w-0 truncate" title={host.label}>
            控制中心 · {host.label}
          </span>
        </>
      }
      footer={
        <>
          {hasOv ? (
            <Button
              size="sm"
              variant="secondary"
              isDisabled={disabled}
              onPress={() => void applyOverride(null)}
            >
              {host.viewer_overrides.privacy_screen === false &&
              config.privacy_screensaver.auto_enable_on_connect
                ? "恢复默认并开启防窥锁定"
                : "恢复沿用被控默认"}
            </Button>
          ) : (
            <span className="text-ad-muted text-[11.5px]">当前完全沿用被控端默认配置</span>
          )}
          <Button
            size="sm"
            variant="primary"
            onPress={() => {
              onClose();
              blurRestoredPointerFocus();
            }}
          >
            完成
          </Button>
        </>
      }
    >
      {!supported && <p className="text-ad-muted text-[12px]">当前会话不支持实时调整</p>}
      {forcedViewOnly && (
        <p className="text-ad-fg text-[12px]">
          对方仅允许查看。需要操作时，请对方检查本机授权和键鼠权限后重新连接。
        </p>
      )}
      <div className="flex items-center justify-between gap-[8px]">
        <span className="text-ad-muted text-[12px]">仅在本机保存此设备的偏好</span>
        <Chip size="sm" variant="soft" color={hasOv ? "accent" : "default"}>
          {hasOv ? "单机覆写中" : "被控默认"}
        </Chip>
      </div>

      <div className="flex items-center justify-between gap-[8px]">
        <span className="text-ad-fg text-[13px]">远控顶栏形态</span>
        <ToggleButtonGroup
          size="sm"
          selectionMode="single"
          disallowEmptySelection
          selectedKeys={new Set([immersiveMinimalDot ? "dot" : "bar"])}
          onSelectionChange={(keys) => {
            const k = Array.from(keys)[0];
            if (k === "dot" || k === "bar") setImmersiveMinimalDot(k === "dot");
          }}
        >
          <ToggleButton id="bar">36px 切屏顶栏</ToggleButton>
          <ToggleButton id="dot">极简悬浮微点</ToggleButton>
        </ToggleButtonGroup>
      </div>

      <div className="flex items-center justify-between">
        <span className="text-ad-fg text-[13px]">防窥黑屏（锁定远端物理键鼠）</span>
        <Switch
          isDisabled={disabled || access?.privacy_screen === false}
          isSelected={access?.privacy_screen !== false && eff.privacy_screen}
          onChange={(v) => applyOverride({ privacy_screen: v })}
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
        <span className="text-ad-fg text-[13px]">只读观察模式</span>
        <Switch
          isDisabled={disabled || forcedViewOnly}
          isSelected={forcedViewOnly || eff.view_only}
          onChange={(v) => applyOverride({ view_only: v })}
          aria-label="只读观察模式"
        >
          <Switch.Content>
            <Switch.Control>
              <Switch.Thumb />
            </Switch.Control>
          </Switch.Content>
        </Switch>
      </div>

      {supported && (
        <>
          {(
            [
              ["enable_audio", "远端音频", access?.audio],
              ["enable_clipboard_sync", "剪贴板同步", access?.clipboard],
            ] as const
          ).map(([field, label, permitted]) => (
            <div key={field} className="flex items-center justify-between">
              <span className="text-ad-fg text-[13px]">{label}</span>
              <Switch
                isDisabled={pending || permitted === false}
                aria-label={label}
                isSelected={permitted !== false && eff[field]}
                onChange={(value) => void applyOverride({ [field]: value })}
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>
          ))}
          <div className="flex items-center justify-between gap-[8px]">
            <span className="text-ad-fg text-[13px]">目标帧率</span>
            <ToggleButtonGroup
              size="sm"
              aria-label="目标帧率"
              isDisabled={pending}
              selectionMode="single"
              disallowEmptySelection
              selectedKeys={new Set([String(eff.target_fps)])}
              onSelectionChange={(keys) => {
                const fps = Number(Array.from(keys)[0]);
                if ([30, 60, 90, 120].includes(fps)) void applyOverride({ target_fps: fps });
              }}
            >
              {[30, 60, 90, 120].map((fps) => (
                <ToggleButton className="tabular-telemetry" key={fps} id={String(fps)}>
                  {fps}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
          </div>
        </>
      )}

      <div className="flex items-center justify-between">
        <span className="text-ad-fg text-[13px]">右下角 8 行鼠标穿透遥测面板</span>
        <Switch
          isSelected={config.show_live_stats_overlay}
          onChange={setShowLiveStatsOverlay}
          aria-label="右下角遥测面板"
        >
          <Switch.Content>
            <Switch.Control>
              <Switch.Thumb />
            </Switch.Control>
          </Switch.Content>
        </Switch>
      </div>

      <div className="flex items-center justify-between gap-[8px]">
        <span className="text-ad-fg text-[13px]">画质预设</span>
        <ToggleButtonGroup
          size="sm"
          selectionMode="single"
          disallowEmptySelection
          isDisabled={disabled}
          selectedKeys={new Set([eff.quality_preset])}
          onSelectionChange={(keys) => {
            const q = Array.from(keys)[0] as QualityPreset | undefined;
            if (q) applyOverride({ quality_preset: q });
          }}
        >
          <ToggleButton id="Smooth">流畅</ToggleButton>
          <ToggleButton id="CodingSharp">锐利</ToggleButton>
          <ToggleButton id="BandwidthSaver">省流</ToggleButton>
        </ToggleButtonGroup>
      </div>
    </AetherModal>
  );
}

export function SafetyOrbModal({
  bridge,
  open,
  onClose,
  onForceDisconnect,
}: {
  bridge?: RuntimeBridge;
  open: boolean;
  onClose: () => void;
  onForceDisconnect: () => void;
}) {
  const showOrb = useAetherStore((s) => s.config.show_host_floating_orb);
  const setShowHostFloatingOrb = useAetherStore((s) => s.setShowHostFloatingOrb);

  return (
    <AetherModal
      open={open}
      onClose={onClose}
      title={
        <>
          <ShieldCheck size={17} weight="regular" className="text-ad-success" />
          46pt 被控端本机独享安全小浮窗
        </>
      }
      footer={
        <>
          <div className="flex items-center gap-[6px]">
            <Button
              size="sm"
              variant="secondary"
              onPress={() => {
                void bridge?.hostDisablePrivacy?.();
              }}
            >
              解除防窥黑屏
            </Button>
            <Button
              size="sm"
              variant="danger-soft"
              onPress={() => {
                onForceDisconnect();
                onClose();
                blurRestoredPointerFocus();
              }}
            >
              <Power size={14} weight="regular" />
              本机强制断开远控
            </Button>
          </div>
          <Button
            size="sm"
            variant="primary"
            onPress={() => {
              onClose();
              blurRestoredPointerFocus();
            }}
          >
            关闭
          </Button>
        </>
      }
    >
      <Card className="surface-always-dark flex-row items-center gap-[14px] rounded-[14px] border border-emerald-400/35 p-[14px]">
        <div className="flex h-[46px] w-[46px] shrink-0 items-center justify-center rounded-full border border-emerald-400/65 bg-slate-950/90 shadow-lg">
          <BrandLogo size={26} />
        </div>
        <div className="flex flex-col gap-[4px]">
          <div className="text-[13px] font-semibold text-slate-100">
            置顶安全浮窗，仅允许本机操作
          </div>
          <p className="m-0 text-[12px] text-slate-300">
            远端控制者发出的鼠标点击会被输入滤层自动拦截；即便处于防窥锁键鼠状态，本机物理鼠标依然可随时改权或一键强断。
          </p>
        </div>
      </Card>

      <div className="flex items-center justify-between">
        <span className="text-ad-fg text-[13px]">进入被控状态时默认显示 46pt 安全小浮窗</span>
        <Switch
          isSelected={showOrb}
          onChange={setShowHostFloatingOrb}
          aria-label="显示 46pt 安全小浮窗"
        >
          <Switch.Content>
            <Switch.Control>
              <Switch.Thumb />
            </Switch.Control>
          </Switch.Content>
        </Switch>
      </div>
    </AetherModal>
  );
}
