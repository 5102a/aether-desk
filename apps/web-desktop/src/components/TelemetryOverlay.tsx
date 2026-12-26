import { useAetherStore } from "@aetherdesk/core";
import { formatBitrateKbps, telemetryOverlay } from "@aetherdesk/ui-shared";

/**
 * Translucent bottom-right 8-row live transfer telemetry panel.
 * Strictly pointer-events-none per AGENTS.md redline.
 */
export function TelemetryOverlay({ drawFps }: { drawFps?: number }) {
  const show = useAetherStore((s) => s.config.show_live_stats_overlay);
  const telemetry = useAetherStore((s) => s.liveTelemetry);
  const viewer = useAetherStore((s) => s.activeViewer);

  if (!show || !viewer) return null;
  if (!telemetry) {
    return (
      <aside
        role="status"
        className={`fixed right-[18px] bottom-[18px] z-40 text-[11px] text-slate-100 ${telemetryOverlay()}`}
      >
        等待会话遥测
      </aside>
    );
  }

  const rows: Array<[string, string]> = [
    ["PATH", telemetry.path_mode === "DirectP2p" ? "Direct P2P" : "Relay Fallback"],
    [
      "DELIVERY",
      telemetry.delivery_mode === "P2pDatagramFec" ? "QUIC DG + FEC" : "Cancellable Stream",
    ],
    ["CODEC", `${viewer.codec} · ${viewer.bit_depth} · ${viewer.chroma}`],
    ["RTT", `${telemetry.rtt_ms.toFixed(1)} ms`],
    ["FPS 收 / 绘", `${telemetry.fps.toFixed(0)} / ${drawFps ?? "–"}`],
    ["BITRATE", formatBitrateKbps(telemetry.bitrate_kbps)],
    ["DECODE", `${telemetry.decode_ms.toFixed(1)} ms`],
    ["LOSS / FEC", `${telemetry.packet_loss_pct.toFixed(2)}% / ${telemetry.fec_recoveries}`],
  ];

  return (
    <aside className={`fixed right-[18px] bottom-[18px] z-40 w-[232px] ${telemetryOverlay()}`}>
      <div className="space-y-[3px]">
        {rows.map(([label, value]) => (
          <div key={label} className="flex items-center justify-between gap-[10px]">
            <span className="text-[10.5px] font-normal text-slate-100">{label}</span>
            <span className="text-[11px] font-medium text-slate-100">{value}</span>
          </div>
        ))}
      </div>
    </aside>
  );
}
