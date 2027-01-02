/**
 * Executable Layout & Interaction Specification for AetherDesk Minimal UI v3.0.
 * Single source of truth consumed by apps/web-desktop (PC + Web) and apps/mobile-rn (iOS + Android).
 */

export const PC_PRIMARY_ROUTES = ["workbench", "topology", "agents", "settings"] as const;
export type PcPrimaryRoute = (typeof PC_PRIMARY_ROUTES)[number];

/** Right single-device Inspector MUST ONLY render on routes with a selected remote device context. */
export const PC_INSPECTOR_VISIBLE_ROUTES: readonly PcPrimaryRoute[] = ["workbench", "topology"];

export const PC_INSPECTOR_TABS = ["overrides", "telemetry", "agent"] as const;
export type PcInspectorTab = (typeof PC_INSPECTOR_TABS)[number];

export function shouldShowPcDeviceInspector(route: string): boolean {
  return (PC_INSPECTOR_VISIBLE_ROUTES as readonly string[]).includes(route);
}

export const MOBILE_PRIMARY_TABS = ["connect", "agents", "sessions", "settings"] as const;
export type MobilePrimaryTab = (typeof MOBILE_PRIMARY_TABS)[number];

export const MOBILE_PRIMARY_ROLES = ["connect", "host"] as const;
export type MobilePrimaryRole = (typeof MOBILE_PRIMARY_ROLES)[number];

export const MOBILE_TOUCH_MODES = ["trackpad", "direct"] as const;
export type MobileTouchMode = (typeof MOBILE_TOUCH_MODES)[number];

/** Low-frequency desktop power tools converged into Mobile "工具" BottomSheet. */
export const MOBILE_CONVERGED_TOOLS = ["pty", "ports", "files", "diagnostics"] as const;
export type MobileConvergedTool = (typeof MOBILE_CONVERGED_TOOLS)[number];

export const MOBILE_SETTINGS_GROUPS = [
  {
    id: "viewer",
    titleZh: "控制端（Viewer · 连接他人时生效）",
    titleEn: "Viewer (When Controlling)",
  },
  {
    id: "host",
    titleZh: "被控端（Host · 仅影响本机被连接）",
    titleEn: "Host (Incoming Connections)",
  },
  { id: "agent", titleZh: "AI Agent 协作与安全审批", titleEn: "AI Agent & Approvals" },
  { id: "appearance", titleZh: "外观与高级工具", titleEn: "Appearance & Tools" },
] as const;

export const PC_NAV_ITEMS: ReadonlyArray<{
  id: PcPrimaryRoute;
  labelZh: string;
  labelEn: string;
}> = [
  { id: "workbench", labelZh: "工作台", labelEn: "Workbench" },
  { id: "topology", labelZh: "节点拓扑", labelEn: "Topology" },
  { id: "agents", labelZh: "Agent 协作", labelEn: "Agents" },
  { id: "settings", labelZh: "角色偏好", labelEn: "Preferences" },
];
