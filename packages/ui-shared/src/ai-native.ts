import type { A2aTaskState, ToolApprovalRisk } from "@aetherdesk/contracts";

export interface BadgeToneSpec {
  tone: "neutral" | "accent" | "success" | "warn" | "danger";
  labelZh: string;
  labelEn: string;
}

export const A2A_TASK_STATE_META: Record<A2aTaskState, BadgeToneSpec> = {
  submitted: { tone: "neutral", labelZh: "已提交", labelEn: "Submitted" },
  working: { tone: "accent", labelZh: "执行中", labelEn: "Working" },
  "input-required": { tone: "warn", labelZh: "待确认", labelEn: "Input Required" },
  completed: { tone: "success", labelZh: "已完成", labelEn: "Completed" },
  failed: { tone: "danger", labelZh: "失败", labelEn: "Failed" },
  canceled: { tone: "neutral", labelZh: "已取消", labelEn: "Canceled" },
};

export const TOOL_APPROVAL_RISK_META: Record<ToolApprovalRisk, BadgeToneSpec> = {
  low: { tone: "neutral", labelZh: "低风险", labelEn: "Low Risk" },
  medium: { tone: "accent", labelZh: "中风险", labelEn: "Medium Risk" },
  high: { tone: "warn", labelZh: "高风险", labelEn: "High Risk" },
  critical: { tone: "danger", labelZh: "关键风险", labelEn: "Critical" },
};

export function formatTelemetryLine(
  label: string,
  value: string,
): { label: string; value: string } {
  return { label, value };
}

export function formatBitrateKbps(kbps: number): string {
  if (kbps >= 1000) {
    return `${(kbps / 1000).toFixed(2)} Mbps`;
  }
  return `${Math.round(kbps)} kbps`;
}
