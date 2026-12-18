import { DeviceMobile, Monitor } from "@phosphor-icons/react";
import type { HostPreviewMeta } from "../bridge/desktop-bridge";

interface HostScreenPreviewProps {
  meta: HostPreviewMeta;
  osLabel: string;
}

/**
 * Balanced 16:9.5 always-dark device status rendered inside Workbench 2-column cards.
 * Guarantees crisp readability under both Porcelain Light and Spatial Dark modes.
 */
export function HostScreenPreview({ meta, osLabel }: HostScreenPreviewProps) {
  const isMobileOs = /android|ios|iphone|ipad/i.test(osLabel);

  if (!meta.online) {
    return (
      <div className="surface-always-dark flex aspect-[16/9.5] flex-col items-center justify-center gap-[6px] rounded-[10px] border border-dashed border-white/15 bg-gradient-to-br from-[#0c111c] to-[#151c2b] p-[12px]">
        {isMobileOs ? (
          <DeviceMobile size={22} weight="regular" className="text-slate-400" />
        ) : (
          <Monitor size={22} weight="regular" className="text-slate-400" />
        )}
        <span className="text-[11.5px] font-medium text-slate-300">{meta.status}</span>
        <span className="tabular-telemetry max-w-full truncate text-[10px] text-slate-500">
          {meta.previewLine2}
        </span>
      </div>
    );
  }

  const gradientClass =
    meta.pathLabel === "QUIC Relay"
      ? "from-[#111528] via-[#1d2544] to-[#131932]"
      : meta.codecLabel?.startsWith("AV1")
        ? "from-[#091620] via-[#112b39] to-[#0c1e2b]"
        : "from-[#0b172c] via-[#163056] to-[#10203b]";

  return (
    <div
      className={`surface-always-dark flex aspect-[16/9.5] flex-col justify-between overflow-hidden rounded-[10px] border border-white/12 bg-gradient-to-br ${gradientClass} p-[10px]`}
    >
      <div className="flex items-center justify-between gap-[6px]">
        <span className="inline-flex h-[20px] items-center gap-[5px] rounded-full border border-white/15 bg-black/55 px-[7px] text-[10px] font-medium text-slate-100">
          <Monitor size={11} weight="regular" />
          {meta.displays.length ? `${meta.displays.length} 屏` : meta.previewTag}
        </span>
        <span className="tabular-telemetry text-[10px] text-sky-300">
          {meta.fps != null
            ? `${Math.round(meta.fps)} fps`
            : meta.connected
              ? "等待遥测"
              : "未连接"}
        </span>
      </div>

      <div className="rounded-[8px] border border-white/10 bg-slate-950/65 px-[9px] py-[7px]">
        <div className="mb-[3px] flex items-center justify-between">
          <span className="text-[10.5px] font-semibold text-slate-100">
            {meta.connected ? "会话信息" : "设备信息"}
          </span>
        </div>
        <div className="tabular-telemetry truncate text-[10px] text-slate-200">
          {meta.previewLine1}
        </div>
        <div className="tabular-telemetry truncate text-[10px] text-slate-400">
          {meta.previewLine2}
        </div>
      </div>
    </div>
  );
}
