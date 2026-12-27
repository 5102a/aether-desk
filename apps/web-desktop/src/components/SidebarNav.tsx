import { type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { PC_NAV_ITEMS, type PcPrimaryRoute } from "@aetherdesk/ui-shared";
import { Button, Card, Chip, Switch } from "@heroui/react";
import { GearSix, Graph, Robot, ShieldCheck, SquaresFour } from "@phosphor-icons/react";
import type { ComponentType } from "react";
import { notify } from "./Notifications";

interface SidebarNavProps {
  bridge: RuntimeBridge;
  onOpenSafetyOrb: () => void;
}

const ROUTE_ICONS: Record<PcPrimaryRoute, ComponentType<{ size?: number; weight?: "regular" }>> = {
  workbench: SquaresFour,
  topology: Graph,
  agents: Robot,
  settings: GearSix,
};

/**
 * Quiet 190px left primary navigation sidebar (Final Edition, 100% HeroUI v3).
 * Holds the 4 primary modules + bottom Local Host service control Card.
 */
export function SidebarNav({ bridge, onOpenSafetyOrb }: SidebarNavProps) {
  const activeTab = useAetherStore((s) => s.activeTab);
  const setActiveTab = useAetherStore((s) => s.setActiveTab);
  const hostStatus = useAetherStore((s) => s.hostStatus);
  const setHostStatus = useAetherStore((s) => s.setHostStatus);
  const showOrb = useAetherStore((s) => s.config.show_host_floating_orb);
  const pendingCount = useAetherStore(
    (s) => s.pendingApprovals.filter((a) => a.status === "pending").length,
  );

  const normalizedRoute: PcPrimaryRoute =
    activeTab === "topology" || activeTab === "agents" || activeTab === "settings"
      ? activeTab
      : "workbench";

  const hostOnline = hostStatus.state === "listening" || hostStatus.state === "connected";
  const hostStarting = hostStatus.state === "starting";
  const hostSummary =
    hostStatus.state === "connected"
      ? `${hostStatus.input_control === false ? "对方仅查看" : "远端控制中"} · ${hostStatus.client_name}`
      : hostStatus.state === "listening"
        ? `监听中 · ${hostStatus.direct_addrs[0] ?? "白名单零信任接入"}`
        : hostStarting
          ? "正在启动 QUIC 被控监听…"
          : hostStatus.state === "error"
            ? "启动异常"
            : "已停用 · 外部无法连接本机";

  const handleToggleHost = async (next: boolean) => {
    try {
      const status = next ? await bridge.startHost() : await bridge.stopHost();
      setHostStatus(status);
    } catch {
      notify(next ? "启动被控服务失败" : "停止被控服务失败", "error");
    }
  };

  return (
    <aside
      aria-label="主导航栏"
      className="border-ad-border bg-ad-chrome flex w-[190px] shrink-0 flex-col justify-between border-r p-[12px]"
    >
      <nav className="flex flex-col gap-[4px]">
        {PC_NAV_ITEMS.map((item) => {
          const Icon = ROUTE_ICONS[item.id];
          const active = normalizedRoute === item.id;
          return (
            <Button
              key={item.id}
              fullWidth
              size="sm"
              variant={active ? "secondary" : "ghost"}
              onPress={() => setActiveTab(item.id)}
              aria-current={active ? "page" : undefined}
              className={`h-[34px] justify-between rounded-[9px] px-[11px] text-[13px] font-medium ${
                active
                  ? "bg-ad-accent-soft text-ad-fg border-ad-accent-border border"
                  : "text-ad-muted"
              }`}
            >
              <span className="flex items-center gap-[8px]">
                <Icon size={16} weight="regular" />
                <span>{item.labelZh}</span>
              </span>
              {item.id === "agents" && pendingCount > 0 ? (
                <Chip size="sm" variant="soft" color="warning" className="tabular-telemetry">
                  {pendingCount}
                </Chip>
              ) : null}
            </Button>
          );
        })}
      </nav>

      {/* Bottom Local Host Status Card — HeroUI Card + Switch + Button */}
      <Card className="border-ad-border gap-[8px] rounded-[12px] border p-[11px]">
        <div className="flex items-center justify-between gap-[8px]">
          <div className="flex items-center gap-[6px]">
            <span
              className={
                hostOnline
                  ? "bg-ad-success h-[7px] w-[7px] rounded-full shadow-[0_0_8px_rgba(52,211,153,0.65)]"
                  : "bg-ad-meta h-[7px] w-[7px] rounded-full"
              }
            />
            <span className="text-ad-fg text-[12px] font-medium">本机被控</span>
          </div>
          <Switch
            isSelected={hostOnline || hostStarting}
            onChange={handleToggleHost}
            aria-label="开关本机被控服务"
          >
            <Switch.Content>
              <Switch.Control>
                <Switch.Thumb />
              </Switch.Control>
            </Switch.Content>
          </Switch>
        </div>

        <p className="text-ad-muted m-0 truncate text-[11px]" title={hostSummary}>
          {hostSummary}
        </p>

        <Button
          size="sm"
          variant="ghost"
          fullWidth
          onPress={onOpenSafetyOrb}
          className="text-ad-fg-2 hover:text-ad-accent h-[26px] justify-start gap-[5px] rounded-[7px] px-[4px] text-[11px] font-medium"
        >
          <ShieldCheck size={13} weight="regular" className="text-ad-success shrink-0" />
          <span className="truncate">
            {showOrb ? "46pt 安全浮窗保护中" : "46pt 安全浮窗已关闭"}
          </span>
        </Button>
      </Card>
    </aside>
  );
}
