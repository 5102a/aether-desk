export const AETHER_I18N_RESOURCES = {
  "zh-CN": {
    translation: {
      brand: {
        name: "AetherDesk",
        tagline: "零信任多端远控与 AI Agent 路由网关",
      },
      nav: {
        home: "总览",
        devices: "设备",
        workspace: "隧道工作区",
        agents: "Agent 枢纽",
        settings: "设置",
      },
      settingsRoles: {
        viewer: "控制端 (Viewer)",
        host: "被控端与服务 (Host)",
        app: "应用常规 (App)",
        diagnostics: "诊断与审计 (Diagnostics)",
      },
      agents: {
        title: "多设备 AI Agent 枢纽",
        subtitle: "跨公网与局域网零信任发现、路由并协同调度多端 Agent",
        localAgents: "本机注册 Agent",
        remotePeers: "远端节点 Agent 目录",
        dispatch: "派发 A2A 任务",
        approvals: "零信任高风险审批",
        approve: "授权执行",
        deny: "拒绝",
        commandPalettePlaceholder: "搜索设备、切换防窥、或向任意在线 Agent 下发指令…",
      },
      remote: {
        topbarMode: "UU 融合顶栏",
        floatingMode: "灵动玻璃顶岛",
        liveTelemetry: "实时数据传输面板",
        safetyOrb: "被控端本地安全小浮窗",
      },
    },
  },
  "en-US": {
    translation: {
      brand: {
        name: "AetherDesk",
        tagline: "Zero-Trust Remote Control & AI Agent Routing Gateway",
      },
      nav: {
        home: "Overview",
        devices: "Devices",
        workspace: "Workspace",
        agents: "Agent Hub",
        settings: "Settings",
      },
      settingsRoles: {
        viewer: "Controller (Viewer)",
        host: "Host & Services",
        app: "General (App)",
        diagnostics: "Diagnostics & Audit",
      },
      agents: {
        title: "Multi-Device AI Agent Hub",
        subtitle: "Zero-trust discovery, routing, and A2A orchestration across devices",
        localAgents: "Local Agents",
        remotePeers: "Remote Peer Catalog",
        dispatch: "Dispatch A2A Task",
        approvals: "Zero-Trust Tool Approvals",
        approve: "Approve",
        deny: "Deny",
        commandPalettePlaceholder: "Search devices, toggle privacy, or dispatch to any agent...",
      },
      remote: {
        topbarMode: "Docked Multi-Display Bar",
        floatingMode: "Floating Glass Island",
        liveTelemetry: "Live Transfer Telemetry",
        safetyOrb: "Local-Only Host Safety Orb",
      },
    },
  },
} as const;
