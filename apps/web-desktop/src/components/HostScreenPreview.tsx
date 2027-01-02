import { DeviceMobile, Monitor } from "@phosphor-icons/react";
import type { HostPreviewMeta } from "../bridge/desktop-bridge";

interface HostScreenPreviewProps {
  meta: HostPreviewMeta;
  osLabel: string;
}

/**
 * Flat 16:9.5 device status preview inside Workbench device cards.
 * Neutral surface that follows the active light/dark theme; no gradients.
 */
export function HostScreenPreview({ meta, osLabel }: HostScreenPreviewProps) {
  const isMobileOs = /android|ios|iphone|ipad/i.test(osLabel);

  if (!meta.online) {
    return (
      <div className="border-ad-border bg-ad-surface-warm flex aspect-[16/9.5] flex-col items-center justify-center gap-[6px] rounded-[8px] border border-dashed p-[12px]">
        <span className="text-ad-muted">
          {isMobileOs ? (
            <DeviceMobile size={22} weight="regular" />
          ) : (
            <Monitor size={22} weight="regular" />
          )}
        </span>
        <span className="text-ad-fg-2 text-[11.5px] font-medium">{meta.status}</span>
        <span className="tabular-telemetry text-ad-muted max-w-full truncate text-[10px]">
          {meta.previewLine2}
        </span>
      </div>
    );
  }

  return (
    <div className="border-ad-border bg-ad-surface-warm flex aspect-[16/9.5] flex-col justify-between overflow-hidden rounded-[8px] border p-[10px]">
      <div className="flex items-center justify-between gap-[6px]">
        <span className="border-ad-border bg-ad-surface text-ad-fg-2 inline-flex h-[20px] items-center gap-[5px] rounded-full border px-[7px] text-[10px] font-medium">
          <Monitor size={11} weight="regular" />
          {meta.displays.length ? `${meta.displays.length} 屏` : meta.previewTag}
        </span>
        <span className="tabular-telemetry text-ad-muted text-[10px]">
          {meta.fps != null
            ? `${Math.round(meta.fps)} fps`
            : meta.connected
              ? "等待遥测"
              : meta.online
                ? "在线"
                : "未连接"}
        </span>
      </div>

      <div className="border-ad-border bg-ad-surface rounded-[6px] border px-[9px] py-[7px]">
        <div className="mb-[3px] flex items-center justify-between">
          <span className="text-ad-fg text-[10.5px] font-medium">
            {meta.connected ? "会话信息" : "设备信息"}
          </span>
        </div>
        <div className="tabular-telemetry text-ad-fg-2 truncate text-[10px]">
          {meta.previewLine1}
        </div>
        <div className="tabular-telemetry text-ad-muted truncate text-[10px]">
          {meta.previewLine2}
        </div>
      </div>
    </div>
  );
}
