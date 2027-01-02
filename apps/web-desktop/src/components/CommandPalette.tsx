import { useAetherStore } from "@aetherdesk/core";
import { Modal, Separator } from "@heroui/react";
import {
  Desktop,
  GearSix,
  Graph,
  QrCode,
  Robot,
  ShieldCheck,
  SquaresFour,
} from "@phosphor-icons/react";
import { Command } from "cmdk";
import { useEffect, useRef } from "react";
import { blurRestoredPointerFocus, ensureModalityTracking } from "./Modals";

interface CommandPaletteProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onQuickDispatchAgent: (agentId: string, targetPeerId?: string) => void;
  onOpenPairModal: () => void;
}

/**
 * AI-Native Global Command Palette (Ctrl+K / Cmd+K) hosted inside HeroUI v3 Modal.
 */
export function CommandPalette({
  open,
  onOpenChange,
  onQuickDispatchAgent,
  onOpenPairModal,
}: CommandPaletteProps) {
  const savedHosts = useAetherStore((s) => s.config.saved_hosts);
  const agentHub = useAetherStore((s) => s.agentHub);
  const setActiveTab = useAetherStore((s) => s.setActiveTab);
  const setSelectedHostId = useAetherStore((s) => s.setSelectedHostId);
  const wasOpenRef = useRef(open);

  useEffect(() => {
    ensureModalityTracking();
  }, []);

  useEffect(() => {
    if (wasOpenRef.current && !open) {
      blurRestoredPointerFocus();
    }
    wasOpenRef.current = open;
  }, [open]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        onOpenChange(!open);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onOpenChange]);

  const handleOpenChange = (nextOpen: boolean) => {
    onOpenChange(nextOpen);
    if (!nextOpen) blurRestoredPointerFocus();
  };

  return (
    <Modal.Backdrop isOpen={open} onOpenChange={handleOpenChange} variant="opaque" isDismissable>
      <Modal.Container placement="top" size="md" className="pt-[10vh]">
        <Modal.Dialog
          aria-label="全局搜索与命令面板"
          className="border-ad-border overflow-hidden rounded-[18px] border p-0"
        >
          <Command label="AetherDesk Command Palette" className="flex flex-col">
            <div className="flex items-center gap-[8px] px-[14px] py-[11px]">
              <Robot size={16} weight="regular" className="text-ad-accent shrink-0" />
              <Command.Input
                autoFocus
                placeholder="搜索设备、页面、配对或 Agent…"
                className="text-ad-fg placeholder:text-ad-muted w-full bg-transparent text-[13px] font-normal outline-none"
              />
            </div>

            <Separator />

            <Command.List className="aether-scroll max-h-[340px] overflow-y-auto p-[8px]">
              <Command.Empty className="text-ad-muted py-[24px] text-center text-[12px]">
                未找到匹配的设备或 Agent
              </Command.Empty>

              <Command.Group
                heading="页面与快捷操作"
                className="text-ad-muted px-[6px] py-[4px] text-[11px] font-medium"
              >
                <Command.Item
                  onSelect={() => {
                    setActiveTab("workbench");
                    handleOpenChange(false);
                  }}
                  className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center gap-[8px] rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                >
                  <SquaresFour size={15} weight="regular" />
                  <span>打开两列预览工作台</span>
                </Command.Item>
                <Command.Item
                  onSelect={() => {
                    setActiveTab("topology");
                    handleOpenChange(false);
                  }}
                  className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center gap-[8px] rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                >
                  <Graph size={15} weight="regular" />
                  <span>查看节点路由拓扑图</span>
                </Command.Item>
                <Command.Item
                  onSelect={() => {
                    setActiveTab("agents");
                    handleOpenChange(false);
                  }}
                  className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center gap-[8px] rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                >
                  <Robot size={15} weight="regular" />
                  <span>打开 Agent 协作与 HITL 审批中心</span>
                </Command.Item>
                <Command.Item
                  onSelect={() => {
                    setActiveTab("settings");
                    handleOpenChange(false);
                  }}
                  className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center gap-[8px] rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                >
                  <GearSix size={15} weight="regular" />
                  <span>打开角色偏好与诊断设置</span>
                </Command.Item>
                <Command.Item
                  onSelect={() => {
                    handleOpenChange(false);
                    onOpenPairModal();
                  }}
                  className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center gap-[8px] rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                >
                  <QrCode size={15} weight="regular" />
                  <span>添加设备与扫码共享配对</span>
                </Command.Item>
              </Command.Group>

              {savedHosts.length > 0 ? (
                <Command.Group
                  heading="选中已保存设备"
                  className="text-ad-muted mt-[6px] px-[6px] py-[4px] text-[11px] font-medium"
                >
                  {savedHosts.map((host) => (
                    <Command.Item
                      key={host.id}
                      onSelect={() => {
                        setSelectedHostId(host.id);
                        setActiveTab("workbench");
                        handleOpenChange(false);
                      }}
                      className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center justify-between rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                    >
                      <span className="flex min-w-0 items-center gap-[8px] pr-[8px]">
                        <Desktop size={15} weight="regular" className="shrink-0" />
                        <span className="truncate" title={host.label}>
                          {host.label}
                        </span>
                      </span>
                      <span className="tabular-telemetry text-ad-muted text-[11px]">
                        {host.last_os || "Desktop"}
                      </span>
                    </Command.Item>
                  ))}
                </Command.Group>
              ) : null}

              {agentHub.local_agents.length > 0 ? (
                <Command.Group
                  heading="立即派发给本机 Agent"
                  className="text-ad-muted mt-[6px] px-[6px] py-[4px] text-[11px] font-medium"
                >
                  {agentHub.local_agents.map((agent) => (
                    <Command.Item
                      key={agent.id}
                      onSelect={() => {
                        onQuickDispatchAgent(agent.id);
                        handleOpenChange(false);
                      }}
                      className="text-ad-fg aria-selected:bg-ad-accent-soft mt-[4px] flex cursor-pointer items-center justify-between rounded-[9px] px-[10px] py-[8px] text-[13px] font-medium"
                    >
                      <span className="flex items-center gap-[8px]">
                        <ShieldCheck size={15} weight="regular" className="text-ad-success" />
                        {agent.name}
                      </span>
                      <span className="text-ad-muted text-[11px]">{agent.adapter}</span>
                    </Command.Item>
                  ))}
                </Command.Group>
              ) : null}
            </Command.List>
          </Command>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
