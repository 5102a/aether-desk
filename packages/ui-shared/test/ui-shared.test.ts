import { describe, expect, it } from "vitest";
import {
  A2A_TASK_STATE_META,
  bentoCard,
  cn,
  controlSurface,
  devicePreviewCard,
  formatBitrateKbps,
  hitlApprovalCard,
  MOBILE_PRIMARY_TABS,
  mobileSettingsRow,
  PC_PRIMARY_ROUTES,
  safetyOrbSurface,
  shouldShowPcDeviceInspector,
  statusPill,
  TOOL_APPROVAL_RISK_META,
  telemetryOverlay,
} from "../src/index";

describe("@aetherdesk/ui-shared", () => {
  it("merges Tailwind v4 classes deterministically", () => {
    expect(cn("px-[10px]", "px-[14px]", false && "hidden")).toBe("px-[14px]");
  });

  it("enforces AetherDesk golden control heights and pointer-events-none telemetry", () => {
    expect(controlSurface({ size: "xs" })).toContain("h-[22px]");
    expect(controlSurface({ size: "sm" })).toContain("h-[28px]");
    expect(controlSurface({ size: "md" })).toContain("h-[34px]");
    expect(controlSurface({ size: "lg" })).toContain("h-[40px]");
    expect(controlSurface({ size: "mobileLg" })).toContain("h-[48px]");
    expect(telemetryOverlay()).toContain("pointer-events-none");
    expect(bentoCard({ tier: "hero" })).toContain("p-[18px]");
    expect(statusPill({ tone: "success", mono: true })).toContain("tabular-telemetry");
  });

  it("maps A2A task states, tool approval risks, and bitrates cleanly", () => {
    expect(A2A_TASK_STATE_META.working.tone).toBe("accent");
    expect(TOOL_APPROVAL_RISK_META.critical.tone).toBe("danger");
    expect(formatBitrateKbps(4500)).toBe("4.50 Mbps");
    expect(formatBitrateKbps(640)).toBe("640 kbps");
  });

  it("enforces Final Edition layout rules (context-scoped PC inspector & mobile specs)", () => {
    expect(PC_PRIMARY_ROUTES).toEqual(["workbench", "topology", "agents", "settings"]);
    expect(shouldShowPcDeviceInspector("workbench")).toBe(true);
    expect(shouldShowPcDeviceInspector("topology")).toBe(true);
    expect(shouldShowPcDeviceInspector("agents")).toBe(false);
    expect(shouldShowPcDeviceInspector("settings")).toBe(false);
    expect(MOBILE_PRIMARY_TABS).toEqual(["connect", "agents", "sessions", "settings"]);
    expect(devicePreviewCard({ selected: true })).toContain("border-ad-accent");
    expect(mobileSettingsRow({ separated: true })).toContain("min-h-[50px]");
    expect(hitlApprovalCard({ risk: "critical" })).toContain("bg-ad-danger-soft");
    expect(safetyOrbSurface()).toContain("h-[46px]");
  });
});
