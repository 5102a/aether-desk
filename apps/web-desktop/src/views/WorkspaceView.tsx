import { compactEndpointId, useAetherStore } from "@aetherdesk/core";
import { Card, Chip } from "@heroui/react";
import { FolderOpen, GitBranch, TerminalWindow } from "@phosphor-icons/react";

export function WorkspaceView() {
  const savedHosts = useAetherStore((s) => s.config.saved_hosts);

  return (
    <div className="space-y-[18px]">
      <div>
        <h2 className="text-ad-fg m-0 text-[18px] leading-[1.25] font-semibold tracking-[-0.02em]">
          无画面隧道与终端工作区
        </h2>
        <p className="text-ad-muted mt-[4px] mb-0 text-[12px]">
          基于 QUIC 多路复用承载远程 PTY 终端、SFTP 文件传输与正反向端口转发。
        </p>
      </div>

      <div className="grid grid-cols-1 gap-[12px] md:grid-cols-3">
        <Card className="glass-panel border-ad-border gap-[6px] rounded-[14px] border p-[14px]">
          <div className="text-ad-fg flex items-center gap-[8px]">
            <TerminalWindow size={17} weight="regular" className="text-ad-accent" />
            <span className="text-[14px] font-semibold">远程 PTY 终端</span>
          </div>
          <p className="text-ad-muted m-0 text-[12px]">
            Web/Tauri 接入 xterm.js WebGL 渲染，底层复用 aether-desk-runtime::tunnel_backend。
          </p>
        </Card>
        <Card className="glass-panel border-ad-border gap-[6px] rounded-[14px] border p-[14px]">
          <div className="text-ad-fg flex items-center gap-[8px]">
            <FolderOpen size={17} weight="regular" className="text-ad-success" />
            <span className="text-[14px] font-semibold">SHA-256 校验文件传输</span>
          </div>
          <p className="text-ad-muted m-0 text-[12px]">
            支持拖拽直传远端桌面、双向断点浏览与目录管理。
          </p>
        </Card>
        <Card className="glass-panel border-ad-border gap-[6px] rounded-[14px] border p-[14px]">
          <div className="text-ad-fg flex items-center gap-[8px]">
            <GitBranch size={17} weight="regular" className="text-ad-warn" />
            <span className="text-[14px] font-semibold">正反向端口转发 / SOCKS5</span>
          </div>
          <p className="text-ad-muted m-0 text-[12px]">
            复用单条加密隧道直通远端内网开发端口与本地服务。
          </p>
        </Card>
      </div>

      <Card className="glass-panel border-ad-border gap-[10px] rounded-[16px] border p-[18px]">
        <div className="flex items-center justify-between">
          <span className="text-ad-fg text-[13px] font-semibold">可接入节点</span>
          <Chip size="sm" variant="soft" color="default" className="tabular-telemetry">
            {savedHosts.length} 节点
          </Chip>
        </div>
        <div className="space-y-[8px]">
          {savedHosts.map((h) => (
            <Card
              key={h.id}
              variant="secondary"
              className="border-ad-border flex-row items-center justify-between rounded-[10px] border px-[12px] py-[8px]"
            >
              <span className="text-ad-fg min-w-0 truncate text-[13px] font-medium" title={h.label}>
                {h.label}
              </span>
              <span className="tabular-telemetry text-ad-muted shrink-0 text-[11px]">
                {compactEndpointId(h.id)}
              </span>
            </Card>
          ))}
        </div>
      </Card>
    </div>
  );
}
