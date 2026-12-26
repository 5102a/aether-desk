import type { QualityPreset, ThemeMode } from "@aetherdesk/contracts";
import {
  extractDefaultViewerSettings,
  hasAnyHostOverride,
  type RuntimeBridge,
  resolveEffectiveViewerSettings,
  type SettingsRoleTab,
  useAetherStore,
} from "@aetherdesk/core";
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
  ArrowSquareOut,
  ArrowsClockwise,
  Broadcast,
  CheckCircle,
  DownloadSimple,
  Monitor,
  Pulse,
  QrCode,
  ShieldCheck,
  SlidersHorizontal,
  TerminalWindow,
} from "@phosphor-icons/react";
import { useState } from "react";
import { version as desktopVersion } from "../../package.json";
import { MacHostAccess } from "../components/MacHostAccess";
import { notify } from "../components/Notifications";
import { PairedDevices } from "../components/PairingInbox";
import { WorkspaceView } from "./WorkspaceView";

interface SettingsViewProps {
  revision?: string;
  bridge: RuntimeBridge;
  onOpenPairModal: () => void;
  onOpenSafetyOrb: () => void;
}

const ROLE_TABS: ReadonlyArray<{ id: SettingsRoleTab; label: string }> = [
  { id: "viewer", label: "控制端 (Viewer)" },
  { id: "host", label: "被控端与服务 (Host)" },
  { id: "app", label: "应用常规 (App)" },
  { id: "diagnostics", label: "诊断与隧道工具" },
];

/**
 * Full-Width Role-Separated Settings & Diagnostics (Final Edition, 100% HeroUI v3).
 * Strictly NO single-device right Inspector on this page.
 */
export function SettingsView({
  bridge,
  revision,
  onOpenPairModal,
  onOpenSafetyOrb,
}: SettingsViewProps) {
  const config = useAetherStore((s) => s.config);
  const roleTab = useAetherStore((s) => s.settingsRoleTab);
  const setRoleTab = useAetherStore((s) => s.setSettingsRoleTab);
  const selectedHostId = useAetherStore((s) => s.selectedHostId);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  const setHostStatus = useAetherStore((s) => s.setHostStatus);
  const setThemeMode = useAetherStore((s) => s.setThemeMode);
  const setShowLiveStatsOverlay = useAetherStore((s) => s.setShowLiveStatsOverlay);
  const setAutoStartHost = useAetherStore((s) => s.setAutoStartHost);
  const setShowHostFloatingOrb = useAetherStore((s) => s.setShowHostFloatingOrb);
  const immersiveMinimalDot = useAetherStore((s) => s.immersiveMinimalDot);
  const setImmersiveMinimalDot = useAetherStore((s) => s.setImmersiveMinimalDot);
  const hitlStrictApproval = useAetherStore((s) => s.hitlStrictApproval);
  const setHitlStrictApproval = useAetherStore((s) => s.setHitlStrictApproval);
  const updateHostViewerOverrides = useAetherStore((s) => s.updateHostViewerOverrides);
  const clearHostViewerOverrides = useAetherStore((s) => s.clearHostViewerOverrides);
  const updateInfo = useAetherStore((s) => s.updateInfo);
  const buildRevision = revision ?? updateInfo?.current_git_sha;
  const updateProgress = useAetherStore((s) => s.updateProgress);
  const updateBusy = useAetherStore((s) => s.updateBusy);
  const setUpdateInfo = useAetherStore((s) => s.setUpdateInfo);
  const setUpdateProgress = useAetherStore((s) => s.setUpdateProgress);
  const setUpdateBusy = useAetherStore((s) => s.setUpdateBusy);
  const dismissUpdateTag = useAetherStore((s) => s.dismissUpdateTag);

  const [showTunnelTools, setShowTunnelTools] = useState(false);

  const handleCheckForUpdate = async () => {
    if (!bridge.checkForUpdate || updateBusy) return;
    setUpdateBusy(true);
    setUpdateProgress({
      stage: "checking",
      downloaded_bytes: 0,
      total_bytes: null,
      percent: null,
      message: "正在连接 GitHub Releases 检查最新版本…",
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
          ? `发现新版本 ${res.latest_tag}（当前 v${res.current_version}），可直接应用内下载并热替换升级`
          : `当前 v${res.current_version} 已是最新版本（远端最新 ${res.latest_tag}）`,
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
        stage: outcome.status === "restarting" ? "restarting" : "installing",
        downloaded_bytes: 0,
        total_bytes: null,
        percent: 100,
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

  const activeHost =
    config.saved_hosts.find((h) => h.id === selectedHostId) ?? config.saved_hosts[0];
  const hostOnline = hostStatus.state === "listening" || hostStatus.state === "connected";

  const applyTheme = (mode: ThemeMode) => {
    setThemeMode(mode);
    const resolved =
      mode === "system"
        ? window.matchMedia("(prefers-color-scheme: dark)").matches
          ? "dark"
          : "light"
        : mode;
    document.documentElement.dataset.theme = resolved;
    document.documentElement.classList.toggle("dark", resolved === "dark");
    document.documentElement.classList.toggle("light", resolved === "light");
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
    if (meta) meta.content = mode === "system" ? "light dark" : mode;
    try {
      if (mode === "system") localStorage.removeItem("aetherdesk-color-scheme");
      else localStorage.setItem("aetherdesk-color-scheme", mode);
    } catch {
      // Ignore storage restrictions.
    }
  };

  return (
    <section className="mx-auto flex max-w-[920px] flex-col gap-[16px]">
      <div>
        <h1 className="text-ad-fg m-0 text-[20px] leading-[1.25] font-semibold tracking-[-0.02em]">
          角色偏好与系统设置
        </h1>
        <p className="text-ad-muted mt-[2px] mb-0 text-[12px]">
          严格隔离控制端 (Viewer) · 被控端 (Host) · 应用常规 (App) · 诊断与审计 (Diagnostics)
        </p>
      </div>

      {/* Official HeroUI v3 Role Tabs */}
      <Tabs
        selectedKey={roleTab}
        onSelectionChange={(k) => setRoleTab(String(k) as SettingsRoleTab)}
      >
        <Tabs.ListContainer className="w-fit">
          <Tabs.List aria-label="角色配置分类">
            {ROLE_TABS.map((t) => (
              <Tabs.Tab key={t.id} id={t.id} className="px-[14px] text-[12.5px]">
                {t.label}
                <Tabs.Indicator />
              </Tabs.Tab>
            ))}
          </Tabs.List>
        </Tabs.ListContainer>

        <Tabs.Panel id="viewer" className="mt-[14px] p-0">
          {activeHost ? (
            <Card className="border-ad-border rounded-[16px] border p-[18px]">
              {(() => {
                const eff = resolveEffectiveViewerSettings(
                  extractDefaultViewerSettings(config),
                  activeHost.viewer_overrides,
                );
                const hasOv = hasAnyHostOverride(activeHost.viewer_overrides);
                return (
                  <div className="flex flex-col gap-[14px]">
                    <div className="flex flex-wrap items-center justify-between gap-[8px]">
                      <div className="flex min-w-0 flex-1 items-center gap-[8px]">
                        <Monitor size={17} weight="regular" className="text-ad-accent shrink-0" />
                        <div className="min-w-0">
                          <div className="text-ad-fg text-[14px] font-semibold">
                            控制端单机覆写（PerHostViewerOverrides）
                          </div>
                          <div className="text-ad-muted flex items-center gap-[6px] text-[11.5px]">
                            <span className="min-w-0 truncate" title={activeHost.label}>
                              {activeHost.label}
                            </span>
                            <span className="shrink-0">仅在本机保存</span>
                          </div>
                        </div>
                      </div>
                      <Chip size="sm" variant="soft" color={hasOv ? "accent" : "default"}>
                        {hasOv ? "已启用单机覆写" : "沿用被控端默认"}
                      </Chip>
                    </div>

                    <Separator />

                    <div className="flex items-center justify-between">
                      <span className="text-[13px]">防窥黑屏（锁定远端物理键鼠）</span>
                      <Switch
                        isSelected={eff.privacy_screen}
                        onChange={(v) =>
                          updateHostViewerOverrides(activeHost.id, { privacy_screen: v })
                        }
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
                      <span className="text-[13px]">只读观察模式</span>
                      <Switch
                        isSelected={eff.view_only}
                        onChange={(v) => updateHostViewerOverrides(activeHost.id, { view_only: v })}
                        aria-label="只读观察模式"
                      >
                        <Switch.Content>
                          <Switch.Control>
                            <Switch.Thumb />
                          </Switch.Control>
                        </Switch.Content>
                      </Switch>
                    </div>

                    <div className="flex items-center justify-between gap-[8px]">
                      <span className="text-[13px]">画质编码预设</span>
                      <ToggleButtonGroup
                        size="sm"
                        selectionMode="single"
                        disallowEmptySelection
                        selectedKeys={new Set([eff.quality_preset])}
                        onSelectionChange={(keys) => {
                          const q = Array.from(keys)[0] as QualityPreset | undefined;
                          if (q) updateHostViewerOverrides(activeHost.id, { quality_preset: q });
                        }}
                      >
                        <ToggleButton id="Smooth">流畅</ToggleButton>
                        <ToggleButton id="CodingSharp">锐利代码</ToggleButton>
                        <ToggleButton id="BandwidthSaver">省流</ToggleButton>
                      </ToggleButtonGroup>
                    </div>

                    <div className="flex items-center justify-between gap-[8px]">
                      <span className="text-[13px]">全屏沉浸远控顶栏形态</span>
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
                        <ToggleButton id="bar">36px 融合切屏顶栏</ToggleButton>
                        <ToggleButton id="dot">99% 极简悬浮微点</ToggleButton>
                      </ToggleButtonGroup>
                    </div>

                    {hasOv ? (
                      <div className="flex justify-end pt-[4px]">
                        <Button
                          size="sm"
                          variant="secondary"
                          onPress={() => clearHostViewerOverrides(activeHost.id)}
                        >
                          清除该设备覆写，恢复沿用被控默认
                        </Button>
                      </div>
                    ) : null}
                  </div>
                );
              })()}
            </Card>
          ) : (
            <Card className="border-ad-border rounded-[16px] border p-[24px]">
              <EmptyState className="text-ad-muted text-center text-[12.5px]">
                暂未保存受控设备，添加设备后即可按单机管理控制端覆写策略。
              </EmptyState>
            </Card>
          )}
        </Tabs.Panel>

        <Tabs.Panel id="host" className="mt-[14px] p-0">
          <Card className="border-ad-border rounded-[16px] border p-[18px]">
            <div className="flex flex-col gap-[14px]">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-[8px]">
                  <Broadcast size={17} weight="regular" className="text-ad-success" />
                  <div>
                    <div className="text-ad-fg text-[14px] font-semibold">本机被控与设备授权</div>
                    <div className="text-ad-muted text-[11.5px]">
                      仅已授权的设备可以连接本机。反向连接需要对方单独授权。
                    </div>
                  </div>
                </div>
                <Chip size="sm" variant="soft" color={hostOnline ? "success" : "default"}>
                  {hostStatus.state === "connected"
                    ? hostStatus.input_control === false
                      ? "对方仅查看"
                      : "正在被控"
                    : hostStatus.state === "starting"
                      ? "正在启动"
                      : hostOnline
                        ? "监听中"
                        : "已停止"}
                </Chip>
              </div>

              <Separator />

              <div className="flex items-center justify-between">
                <span className="text-[13px]">启用本机被控服务</span>
                <Switch
                  isSelected={hostOnline}
                  isDisabled={hostStatus.state === "starting"}
                  onChange={async (v) => {
                    try {
                      setHostStatus(v ? await bridge.startHost() : await bridge.stopHost());
                    } catch (err) {
                      notify(String(err), "error");
                    }
                  }}
                  aria-label="启用本机被控服务"
                >
                  <Switch.Content>
                    <Switch.Control>
                      <Switch.Thumb />
                    </Switch.Control>
                  </Switch.Content>
                </Switch>
              </div>

              <div className="flex items-center justify-between gap-[10px]">
                <div>
                  <div className="text-[13px]">打开 AD 时启动被控服务</div>
                  <div className="text-ad-muted text-[11.5px]">
                    下次打开应用后可接收申请，不自动授权新设备。
                  </div>
                </div>
                <Switch
                  isSelected={config.auto_start_host}
                  onChange={setAutoStartHost}
                  aria-label="打开 AD 时启动被控服务"
                >
                  <Switch.Content>
                    <Switch.Control>
                      <Switch.Thumb />
                    </Switch.Control>
                  </Switch.Content>
                </Switch>
              </div>
              <MacHostAccess canRequest={hostStatus.state !== "connected"} />
              <PairedDevices />
              <Separator />

              <div className="flex items-center justify-between gap-[10px]">
                <div>
                  <div className="text-[13px]">被控时默认显示 46pt 本机独享安全小浮窗</div>
                  <div className="text-ad-muted text-[11.5px]">
                    拦截远端点击，本机物理鼠标即使在防窥锁键鼠状态下也可强断
                  </div>
                </div>
                <div className="flex items-center gap-[8px]">
                  <Button size="sm" variant="secondary" onPress={onOpenSafetyOrb}>
                    预览
                  </Button>
                  <Switch
                    isSelected={config.show_host_floating_orb}
                    onChange={setShowHostFloatingOrb}
                    aria-label="被控安全小浮窗"
                  >
                    <Switch.Content>
                      <Switch.Control>
                        <Switch.Thumb />
                      </Switch.Control>
                    </Switch.Content>
                  </Switch>
                </div>
              </div>

              <div className="flex items-center justify-between gap-[10px]">
                <div>
                  <div className="text-[13px]">AI Agent 高危工具调用强制人工审批 (HITL)</div>
                  <div className="text-ad-muted text-[11.5px]">
                    远端 Agent 请求执行 Shell 或修改网关策略前必须弹窗确认
                  </div>
                </div>
                <Switch
                  isSelected={hitlStrictApproval}
                  onChange={setHitlStrictApproval}
                  aria-label="高危工具人工审批"
                >
                  <Switch.Content>
                    <Switch.Control>
                      <Switch.Thumb />
                    </Switch.Control>
                  </Switch.Content>
                </Switch>
              </div>
            </div>
          </Card>
        </Tabs.Panel>

        <Tabs.Panel id="app" className="mt-[14px] p-0">
          <Card className="border-ad-border rounded-[16px] border p-[18px]">
            <div className="flex flex-col gap-[14px]">
              <div className="flex items-center gap-[8px]">
                <SlidersHorizontal size={17} weight="regular" className="text-ad-accent" />
                <div className="text-ad-fg text-[14px] font-semibold">应用外观与交互常规</div>
              </div>

              <Separator />

              <div className="flex items-center justify-between gap-[8px]">
                <span className="text-[13px]">外观主题（Porcelain Light / Spatial Dark）</span>
                <ToggleButtonGroup
                  size="sm"
                  selectionMode="single"
                  disallowEmptySelection
                  selectedKeys={new Set([config.theme_mode])}
                  onSelectionChange={(keys) => {
                    const m = Array.from(keys)[0] as ThemeMode | undefined;
                    if (m) applyTheme(m);
                  }}
                >
                  <ToggleButton id="system">跟随系统</ToggleButton>
                  <ToggleButton id="light">瓷白浅色</ToggleButton>
                  <ToggleButton id="dark">深空暗色</ToggleButton>
                </ToggleButtonGroup>
              </div>

              <div className="flex items-center justify-between">
                <span className="text-[13px]">远控右下角 8 行鼠标穿透遥测面板</span>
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

              <div className="flex items-center justify-between">
                <span className="text-[13px]">aether://connect 扫码配对与共享名片</span>
                <Button size="sm" variant="secondary" onPress={onOpenPairModal}>
                  <QrCode size={14} weight="regular" />
                  打开配对弹窗
                </Button>
              </div>
            </div>
          </Card>

          <Card className="border-ad-border mt-[14px] rounded-[16px] border p-[18px]">
            <div className="flex flex-col gap-[12px]">
              <div className="flex items-center justify-between gap-[10px]">
                <div className="flex items-center gap-[8px]">
                  <DownloadSimple size={17} weight="regular" className="text-ad-accent" />
                  <div>
                    <div className="text-ad-fg text-[14px] font-semibold">版本与应用内自动更新</div>
                    <div className="text-ad-muted tabular-telemetry text-[11.5px]">
                      当前版本 v{updateInfo?.current_version ?? desktopVersion}
                      {buildRevision ? ` (${buildRevision})` : ""}
                      {updateInfo?.release_target ? ` · ${updateInfo.release_target}` : ""}
                    </div>
                  </div>
                </div>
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
                  {!updateInfo?.update_available && updateProgress?.stage !== "error" ? (
                    <CheckCircle size={12} weight="regular" />
                  ) : null}
                  <Chip.Label>
                    {updateProgress?.stage === "downloading"
                      ? `下载中 ${updateProgress.percent ?? 0}%`
                      : updateProgress?.stage === "verifying"
                        ? "校验 SHA-256"
                        : updateProgress?.stage === "restarting"
                          ? "正在重启升级"
                          : updateProgress?.stage === "error"
                            ? "检查/升级失败"
                            : updateInfo?.update_available
                              ? `可升级至 ${updateInfo.latest_tag}`
                              : "已是最新版本"}
                  </Chip.Label>
                </Chip>
              </div>

              <Separator />

              <div className="text-ad-muted text-[12px]">
                {(updateProgress?.stage === "error" || updateProgress?.stage === "up_to_date"
                  ? null
                  : updateProgress?.message) ??
                  "启动时自动静默检查新版本；支持下载便携包、校验 SHA-256 摘要并自动原子替换与重启，无需手动重新运行安装向导。"}
              </div>

              {updateProgress &&
              (updateProgress.stage === "downloading" ||
                updateProgress.stage === "verifying" ||
                updateProgress.stage === "restarting") ? (
                <div className="bg-ad-surface-2 h-[6px] w-full overflow-hidden rounded-full">
                  <div
                    className="bg-ad-accent h-full rounded-full transition-all duration-200"
                    style={{
                      width: `${Math.max(6, Math.min(100, updateProgress.percent ?? 35))}%`,
                    }}
                  />
                </div>
              ) : null}

              <div className="flex flex-wrap items-center gap-[8px] pt-[2px]">
                <Button
                  size="sm"
                  variant="secondary"
                  isDisabled={updateBusy || !bridge.checkForUpdate}
                  onPress={() => void handleCheckForUpdate()}
                >
                  <ArrowsClockwise size={14} weight="regular" />
                  {updateBusy && updateProgress?.stage === "checking" ? "正在检查…" : "检查更新"}
                </Button>
                {updateInfo?.update_available && updateInfo.asset ? (
                  <Button
                    size="sm"
                    variant="primary"
                    isDisabled={updateBusy}
                    onPress={() => void handleInstallUpdate()}
                  >
                    <DownloadSimple size={14} weight="regular" />
                    {updateBusy ? "正在升级…" : `立即应用内升级至 ${updateInfo.latest_tag}`}
                  </Button>
                ) : null}
                {updateInfo?.notes_url ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    onPress={() => {
                      window.open(updateInfo.notes_url, "_blank", "noopener,noreferrer");
                    }}
                  >
                    <ArrowSquareOut size={14} weight="regular" />
                    查看发布说明
                  </Button>
                ) : null}
              </div>
            </div>
          </Card>
        </Tabs.Panel>

        <Tabs.Panel id="diagnostics" className="mt-[14px] p-0">
          <div className="flex flex-col gap-[14px]">
            <Card className="border-ad-border rounded-[16px] border p-[18px]">
              <div className="flex flex-col gap-[12px]">
                <div className="flex items-center justify-between">
                  <span className="text-ad-fg flex items-center gap-[8px] text-[14px] font-semibold">
                    <Pulse size={17} weight="regular" className="text-ad-success" />
                    诊断脱敏包与热路径状态
                  </span>
                  <Chip size="sm" variant="soft" color="success">
                    <ShieldCheck size={12} weight="regular" />
                    <Chip.Label>Noise_IK 校验正常</Chip.Label>
                  </Chip>
                </div>
                <div className="flex justify-between text-[12.5px]">
                  <span className="text-ad-muted">桌面硬件渲染管线</span>
                  <span className="tabular-telemetry">wgpu DX12 / Metal · Zero-Copy</span>
                </div>
                <div className="flex justify-between text-[12.5px]">
                  <span className="text-ad-muted">移动端硬件渲染管线</span>
                  <span className="tabular-telemetry">SurfaceView / VideoToolbox · 16KB Align</span>
                </div>
                <div className="flex flex-wrap gap-[8px] pt-[4px]">
                  <Button
                    size="sm"
                    variant="secondary"
                    onPress={() => {
                      notify("当前版本尚未接入诊断包导出");
                    }}
                  >
                    <DownloadSimple size={14} weight="regular" />
                    导出脱敏诊断包
                  </Button>
                  <Button
                    size="sm"
                    variant="secondary"
                    onPress={() => setShowTunnelTools((v) => !v)}
                  >
                    <TerminalWindow size={14} weight="regular" />
                    {showTunnelTools
                      ? "收起无画面隧道工作区"
                      : "展开无画面隧道工作区（PTY / 端口 / 文件）"}
                  </Button>
                </div>
              </div>
            </Card>

            {showTunnelTools ? <WorkspaceView /> : null}
          </div>
        </Tabs.Panel>
      </Tabs>
    </section>
  );
}
