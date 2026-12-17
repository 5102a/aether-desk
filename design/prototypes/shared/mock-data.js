/* Shared reactive state & realistic domain mock data for AetherDesk v2.0 Prototypes */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  AP.FINAL_EDITION = {
    id: "final",
    code: "FINAL",
    name: "AetherDesk Final Edition",
    zhName: "最终定稿版 · PC 静谧两列预览 + 移动 F1 精修",
    defaultTheme: "light",
    mentalModel: "PC 端纯净无菜单顶栏 + 两列 16:10 实时预览工作台 + 上下文右侧三项配置 + 升级拓扑；移动端 F1 对称连控 + 易懂交互精修。",
    styleDesc: "支持 Porcelain Light 瓷白极简与 Spatial Dark 深空钛晶双模式，全端严格遵守 5 项 UI 红线",
    pcLogic: "左侧静谧导航 + 两列预览卡（点击选配置 / 点按钮全屏沉浸远控+顶栏切屏）+ 贝塞尔路由拓扑；Agent/设置自动隐藏右侧配置栏",
    mobileLogic: "顶部显性「工具 / 扫码」+ 对称「连接远端 / 本机被控」+ 可管理运行会话舱 + 高亮「预览中」节点列表 + 原生分组设置",
  };

  AP.FINALISTS = [
    {
      id: "f1",
      code: "F1",
      name: "Spatial Workbench",
      zhName: "设备工作台心智 · 空间通透全能",
      defaultTheme: "dark",
      mentalModel: "「设备直达」心智：打开先看最常连设备画面预览与右侧三项配置，一步进全屏沉浸远控。",
      styleDesc: "深空钛晶毛玻璃（支持瓷白浅色），柔润 16–18px 圆角与 1px 顶部光学折射高光",
      pcLogic: "顶栏全局搜索 + 56px 精简药丸 Dock + 中央大预览 Hero + 右侧常驻三项 Inspector；进远控整窗沉浸并顶栏切屏",
      mobileLogic: "顶部对称「连接远端 / 本机被控」+ 活跃会话舱条 + 大预览与节点列表 + 4 Tab 悬浮底栏 + 原生分组设置",
    },
    {
      id: "f2",
      code: "F2",
      name: "Porcelain Precision Studio",
      zhName: "极简器物心智 · 低干扰专注",
      defaultTheme: "light",
      mentalModel: "「低干扰任务」心智：只关注连别人与被连接，详情按需展开，进远控忘掉软件本身。",
      styleDesc: "默认瓷白极简日间（纯白发丝描边 + 克莱因蓝，零霓虹噪点），同配石墨暗色",
      pcLogic: "顶栏搜索 + 190px 静谧文字侧栏 + 宽裕预览主轴 + 右侧可折叠三项 Inspector；远控可缩成极小浮动返回微点",
      mobileLogic: "极简 3 Tab 底栏（工作台 / Agent / 原生设置）+ 顶部右上会话舱胶囊 + 对称分段 + 低频工具收敛抽屉",
    },
    {
      id: "f3",
      code: "F3",
      name: "Mesh Topology Command",
      zhName: "全局多机 AI 协控心智 · 拓扑主控",
      defaultTheme: "dark",
      mentalModel: "「跨网全局态势」心智：首屏纵览多设备与 Agent 拓扑，点节点联动预览与审批，一键全屏接管。",
      styleDesc: "深邃星云曜石暗色（天青 × AI 靛紫 × P2P 翡翠绿），同配冰川浅色",
      pcLogic: "取消左侧栏释放宽幅：左区交互拓扑 + 下方实时预览条联动右侧三项 Inspector；进远控顶栏支持切屏与切已连主机",
      mobileLogic: "顶部物理对称双大卡（零二次切换）+ 横向大预览节点卡片流 + 节点列表 + 4 Tab（总览/Agent/会话舱/原生设置）",
    },
  ];

  AP.EDITIONS = [
    {
      id: "v1",
      code: "V1",
      name: "Spatial Bento Glass",
      zhName: "空间晶璃 · 旗舰平衡",
      defaultTheme: "dark",
      styleDesc: "深空钛晶毛玻璃 + 瓷白通透，18px 柔润圆角与 1px 顶部光学折射高光",
      pcLogic: "左侧 54px 悬浮药丸 Dock + 非对称 Bento 空间拼图 + UU 多屏顶栏 / 灵动岛双态",
      mobileLogic: "Hero 大卡 + 双列 Bento 磁贴 + 底部悬浮毛玻璃 4 Tab 胶囊 + BottomSheet 控制中心",
    },
    {
      id: "v2",
      code: "V2",
      name: "Mission Command Deck",
      zhName: "战情指令台 · 极客效率",
      defaultTheme: "dark",
      styleDesc: "曜石碳黑高精度面板 + 细腻工程网格线 + 翡翠 P2P 绿 / 电光天青，锐利克制圆角",
      pcLogic: "顶部常驻 Ctrl+K 命令框 + 可折叠树状节点侧栏 + 三联主从台 + 右侧实时 Inspector",
      mobileLogic: "紧凑状态清单 + 顶部分类胶囊 + 悬浮闪电指令球 + 工程师快捷修饰键矩阵",
    },
    {
      id: "v3",
      code: "V3",
      name: "AI-Native Mesh Canvas",
      zhName: "AI 路由画布 · Agent 优先",
      defaultTheme: "dark",
      styleDesc: "极光深靛紫星云 + 冰青拓扑光脉，突出跨公网/局域网万物互联与多 Agent 路由",
      pcLogic: "顶部分段场景栏 + 可交互多设备 Agent 路由拓扑图 + 右侧常驻副驾驶与 HITL 审批流",
      mobileLogic: "AI 对话与零信任审批流即首页 + 顶部横向在线节点故事条 + 节点快捷远控抽屉",
    },
    {
      id: "v4",
      code: "V4",
      name: "Porcelain Studio Minimal",
      zhName: "瓷白极简器物 · 静谧专注",
      defaultTheme: "light",
      styleDesc: "默认瓷白日间极简美学（纸感纯白 + 发丝描边 + 克莱因蓝），亦完整适配石墨暗色",
      pcLogic: "208px 静谧侧栏 + 宽裕留白单主轴阅读流 + 渐进式披露 + 98% 纯净无干扰远控画布",
      mobileLogic: "原生大标题分组卡片 + 极简 3 Tab 底栏 + 清晰分段切换与原生设置分组",
    },
    {
      id: "v5",
      code: "V5",
      name: "Multi-Session Spatial Tabs",
      zhName: "空间多会话舱 · 并发重度",
      defaultTheme: "dark",
      styleDesc: "深海午夜磨砂玻璃 + 琥珀状态微光，专为多机并行、多终端与 Agent 并发挂起打造",
      pcLogic: "36px 顶栏融合浏览器级多会话标签 + 44px 极细空间条 + 一键双机/远控+Agent 并排分屏",
      mobileLogic: "多会话卡片堆叠切换器 + 底部悬浮胶囊会话切换条，拇指单手秒切并发会话",
    },
  ];

  AP.state = {
    view: "final", // "final" | "spec" | "f1".."f3" | "v1".."v5"
    archiveMode: "none", // "none" | "f" | "v"
    viewport: "both", // "both" | "pc" | "mobile"
    theme: "light", // "dark" | "light"
    themeManual: false,
    pcOs: "windows", // "windows" | "macos"
    mobileOs: "ios", // "ios" | "android"
    selectedHostId: "host-macbook",
    hudMode: "topbar", // "topbar" | "island"
    immersiveMinimalDot: false,
    inspectorTab: "overrides", // "overrides" | "telemetry" | "agent"
    mobileTouchMode: "trackpad", // "trackpad" | "direct"
    hitlStrict: true,
    activeDisplay: 0,
    telemetryVisible: true,
    hostListening: true,
    hostControlled: true,
    safetyOrbEnabled: true,
    safetyOrbInputLocked: true,
    settingsDomain: "viewer", // "viewer" | "host" | "app" | "diagnostics"
    mobileSheet: null, // null | "control-center" | "command" | "more-tools" | "sessions" | "whitelist"
    // Final Approved Edition state
    final: {
      pcTab: "workbench", // "workbench" | "topology" | "agents" | "settings"
      pcRemote: false,
      inspectorOpen: true,
      topoFilter: "all", // "all" | "online" | "agent"
      mobTab: "connect", // "connect" | "agents" | "sessions" | "settings"
      mobRole: "connect", // "connect" | "host"
      mobRemote: false,
      mobSessions: [
        {
          id: "ms-remote-mac",
          kind: "remote",
          hostId: "host-macbook",
          badge: "远控后台保活 · 屏1",
          title: "Studio MacBook Pro M4",
          sub: "HEVC HW · 单机覆写生效中",
          meta: "4.8 ms · 60fps",
        },
        {
          id: "ms-agent-4090",
          kind: "agent",
          hostId: "host-4090",
          badge: "Agent 协同任务",
          title: "Codex-Architect @ Lab-4090",
          sub: "4 个工作树体检完成 · 待人工确认重启",
          meta: "1 待审批",
        },
      ],
    },
    // Stage-2 Finalist editions internal state
    f1: { pcTab: "workbench", pcRemote: false, mobTab: "connect", mobRole: "connect", mobRemote: false },
    f2: { pcTab: "workbench", pcRemote: false, inspectorOpen: true, mobTab: "workbench", mobRole: "connect", mobRemote: false },
    f3: { pcTab: "topology", pcRemote: false, mobTab: "home", mobRemote: false },
    // Per-edition internal UI state (V1-V5 archive)
    v1: { pcTab: "home", mobTab: "home", pcScene: "dashboard", mobScene: "dashboard" },
    v2: {
      pcMode: "tri-pane", // "tri-pane" | "remote" | "workspace" | "settings"
      mobFilter: "all", // "all" | "online" | "agents" | "host"
      mobRemote: false,
      inspectorTab: "overrides", // "overrides" | "telemetry" | "agents"
    },
    v3: {
      pcScene: "topology", // "topology" | "chat" | "remote" | "settings"
      selectedNodeId: "host-4090",
      mobTab: "feed", // "feed" | "nodes" | "remote" | "settings"
    },
    v4: {
      pcTab: "devices", // "devices" | "remote" | "agents" | "settings"
      mobTab: "workbench", // "workbench" | "agents" | "settings"
      mobRoleSeg: "viewer", // "viewer" | "host"
    },
    v5: {
      activeSessionTab: "sess-mac", // "overview" | "sess-mac" | "sess-4090-pty" | "sess-a2a" | "settings"
      splitMode: true,
      mobCardIdx: 0, // 0: Remote MacBook, 1: Lab-4090 PTY, 2: Agent Hub, 3: Home Overview
      mobStackOpen: false,
    },
    hosts: [
      {
        id: "host-macbook",
        label: "Studio MacBook Pro M4",
        os: "macOS 15.4",
        icon: "laptop",
        endpointId: "aeth_9f2a8c7e41b0d391",
        online: true,
        pathMode: "UDP P2P",
        rttMs: 4.8,
        fps: 60,
        bitrateKbps: 4820,
        codec: "HEVC HW",
        displays: ["屏 1 · Liquid Retina 3456×2234", "屏 2 · Studio 5K"],
        agents: ["Claude-Reviewer", "Codex-UI"],
        hostDefaults: {
          privacy: false,
          quality: "CodingSharp",
          fps: 60,
          audio: true,
          clipboard: true,
          readOnly: false,
        },
        overrides: {
          privacy: true,
          quality: "CodingSharp",
        },
      },
      {
        id: "host-4090",
        label: "Lab-4090 Ubuntu Workstation",
        os: "Ubuntu 24.04 · Wayland",
        icon: "desktop",
        endpointId: "aeth_3d81c04f92a7e512",
        online: true,
        pathMode: "UDP P2P",
        rttMs: 6.2,
        fps: 60,
        bitrateKbps: 6410,
        codec: "AV1 HW",
        displays: ["屏 1 · 4K 144Hz DP-1", "屏 2 · 2K Vertical DP-2"],
        agents: ["Codex-Architect", "Training-Watchdog"],
        hostDefaults: {
          privacy: true,
          quality: "Smooth",
          fps: 60,
          audio: false,
          clipboard: true,
          readOnly: false,
        },
        overrides: {},
      },
      {
        id: "host-thinkpad",
        label: "Office ThinkPad X1 Carbon",
        os: "Windows 11 24H2",
        icon: "laptop",
        endpointId: "aeth_7c14b9e210ff4823",
        online: true,
        pathMode: "QUIC Relay",
        rttMs: 18.4,
        fps: 45,
        bitrateKbps: 2650,
        codec: "H.264 HW",
        displays: ["屏 1 · 2880×1800 OLED"],
        agents: ["Antigravity-Ops"],
        hostDefaults: {
          privacy: false,
          quality: "BandwidthSaver",
          fps: 30,
          audio: true,
          clipboard: true,
          readOnly: false,
        },
        overrides: { readOnly: true },
      },
      {
        id: "host-android",
        label: "Pixel 9 Pro · 移动被控节点",
        os: "Android 16 · MediaProjection",
        icon: "mobile",
        endpointId: "aeth_51e9a4c8b220190f",
        online: false,
        pathMode: "Standby",
        rttMs: null,
        fps: 0,
        bitrateKbps: 0,
        codec: "HEVC HW",
        displays: ["屏 1 · 1280×2856"],
        agents: ["Mobile-QA-Agent"],
        hostDefaults: {
          privacy: false,
          quality: "Smooth",
          fps: 60,
          audio: true,
          clipboard: false,
          readOnly: false,
        },
        overrides: {},
      },
    ],
    approvals: [
      {
        id: "appr-1",
        agent: "Codex-Architect",
        hostLabel: "Lab-4090 Ubuntu Workstation",
        risk: "high",
        tool: "shell.exec",
        summary: "重启 systemd GPU 训练守护进程并清理旧检查点缓存",
        command: "systemctl --user restart aether-worker && rm -rf /var/tmp/ckpt-old",
        status: "pending", // "pending" | "approved" | "rejected"
      },
      {
        id: "appr-2",
        agent: "Antigravity-Ops",
        hostLabel: "Office ThinkPad X1 Carbon",
        risk: "critical",
        tool: "gateway.route_policy",
        summary: "放行新零信任子网 198.51.100.0/24 的 P2P A2A 双向路由规则",
        command: "aether-gw policy allow --cidr 198.51.100.0/24 --scope a2a-readwrite",
        status: "pending",
      },
    ],
    agentMessages: [
      {
        id: "m1",
        role: "agent",
        from: "Codex-Architect @ Lab-4090",
        time: "00:41",
        state: "working",
        text: "已完成 4 个工作树静态验证（0 warnings），准备执行重启 worker 以释放 14.2 GB VRAM，等待零信任人工确认。",
      },
      {
        id: "m2",
        role: "agent",
        from: "Claude-Reviewer @ MacBook Pro",
        time: "00:43",
        state: "completed",
        text: "已核验 design/tokens.css 与 HeroUI v3 / HeroUI Native 映射表：三阶字重 400/500/600 合规，零硬编码暗色冲突。",
      },
    ],
    ptyLines: [
      { ts: "00:42:11", text: "aether@lab-4090:~/aether-desk$ pnpm verify:tokens", tone: "cmd" },
      { ts: "00:42:12", text: "PASS [verify-tokens] Unified Design System v2.0 synchronized.", tone: "ok" },
      { ts: "00:42:18", text: "aether@lab-4090:~/aether-desk$ aether-gw status --mesh", tone: "cmd" },
      { ts: "00:42:18", text: "MESH  4 peers · 3 UDP P2P direct · E2EE Noise_IK · 0% loss", tone: "info" },
    ],
    portForwards: [
      { id: "pf-1", name: "Web Dev Server", local: "127.0.0.1:5173", remote: "Lab-4090:5173", active: true },
      { id: "pf-2", name: "A2A Agent Gateway", local: "127.0.0.1:41920", remote: "MacBook:41920", active: true },
    ],
    files: [
      { name: "design/DESIGN.md", size: "11.4 KB", kind: "file", updated: "2 分钟前" },
      { name: "packages/tokens/", size: "4 项", kind: "folder", updated: "刚刚" },
      { name: "release/aether-v2-arm64.apk", size: "18.6 MB", kind: "file", updated: "今天 22:14" },
    ],
  };

  AP.getSelectedHost = function () {
    return AP.state.hosts.find((h) => h.id === AP.state.selectedHostId) || AP.state.hosts[0];
  };

  AP.getEffectiveSettings = function (host) {
    return Object.assign({}, host.hostDefaults, host.overrides);
  };

  AP.hasOverrides = function (host) {
    return Object.keys(host.overrides || {}).length > 0;
  };

  AP.shortId = function (id) {
    return id.length > 14 ? id.slice(0, 8) + "…" + id.slice(-4) : id;
  };

  AP.fmtBitrate = function (kbps) {
    if (!kbps) return "0 kbps";
    return kbps >= 1000 ? (kbps / 1000).toFixed(2) + " Mbps" : Math.round(kbps) + " kbps";
  };

  /* Reusable Always-Dark 8-Line Telemetry Overlay (pointer-events: none) */
  AP.renderTelemetryHud = function (host, compact) {
    if (!AP.state.telemetryVisible) return "";
    const eff = AP.getEffectiveSettings(host);
    if (compact) {
      return `
        <div class="telemetry-hud" style="min-width:128px;padding:6px 8px;font-size:9.5px;right:8px;bottom:8px">
          <div class="tele-row"><span style="color:#34D399">${host.pathMode}</span><span>${host.rttMs ?? "--"} ms</span></div>
          <div class="tele-row"><span>${host.fps} fps</span><span>${AP.fmtBitrate(host.bitrateKbps)}</span></div>
          <div class="tele-row"><span class="tele-k">${host.codec}</span><span>0.0% 丢包</span></div>
        </div>
      `;
    }
    return `
      <div class="telemetry-hud" aria-hidden="true">
        <div class="tele-row"><span class="tele-k">链路模式</span><span style="color:#34D399">${host.pathMode}</span></div>
        <div class="tele-row"><span class="tele-k">端到端 RTT</span><span>${host.rttMs ?? "--"} ms</span></div>
        <div class="tele-row"><span class="tele-k">渲染帧率</span><span>${host.fps} / ${eff.fps} fps</span></div>
        <div class="tele-row"><span class="tele-k">实时码率</span><span>${AP.fmtBitrate(host.bitrateKbps)}</span></div>
        <div class="tele-row"><span class="tele-k">硬件编解码</span><span>${host.codec}</span></div>
        <div class="tele-row"><span class="tele-k">UDP 丢包率</span><span>0.00%</span></div>
        <div class="tele-row"><span class="tele-k">画质预设</span><span>${eff.quality}</span></div>
        <div class="tele-row"><span class="tele-k">端到端加密</span><span style="color:#38BDF8">Noise_IK · E2EE</span></div>
      </div>
    `;
  };

  /* Reusable 46pt Host Safety Orb (local-only interactive trigger) */
  AP.renderSafetyOrb = function () {
    if (!AP.state.safetyOrbEnabled || !AP.state.hostControlled) return "";
    return `
      <button type="button" class="safety-orb" data-action="open-dialog" data-dialog="safety-orb"
        title="46pt 被控安全小浮窗（仅本机物理鼠标可点，拦截远端点击）"
        aria-label="打开被控安全小浮窗">
        ${AP.brandLogo(26)}
      </button>
    `;
  };

  /* Reusable PC Frameless 36px Window Chrome */
  AP.renderPcChrome = function (opts) {
    const ic = AP.icon;
    const isMac = AP.state.pcOs === "macos";
    const leftExtra = opts.left || "";
    const center = opts.center || "";
    const rightExtra = opts.right || "";
    return `
      <header class="win-chrome">
        <div class="win-chrome-left">
          ${
            isMac
              ? `<div class="mac-lights" aria-hidden="true">
                  <span style="background:#FB7185"></span>
                  <span style="background:#FBBF24"></span>
                  <span style="background:#34D399"></span>
                </div>`
              : ""
          }
          ${AP.brandLogo(18)}
          <span style="font-size:12px;font-weight:600;letter-spacing:-0.01em">AetherDesk</span>
          ${leftExtra}
        </div>
        <div class="win-chrome-center">${center}</div>
        <div class="win-chrome-right">
          ${rightExtra}
          <button type="button" class="btn btn-sm ghost" style="height:24px;padding:0 7px;font-size:11px" data-action="toggle-pc-os" title="切换 Windows / macOS 顶栏样式">
            ${isMac ? "macOS" : "Win"}
          </button>
          ${
            !isMac
              ? `<div class="win-controls" aria-hidden="true">
                  <span class="win-ctrl-btn">${ic("minus", "xs")}</span>
                  <span class="win-ctrl-btn">${ic("square", "xs")}</span>
                  <span class="win-ctrl-btn close">${ic("x", "xs")}</span>
                </div>`
              : ""
          }
        </div>
      </header>
    `;
  };

  /* Reusable Phone Status Bar */
  AP.renderPhoneStatus = function (rightLabel) {
    const ic = AP.icon;
    const isIos = AP.state.mobileOs === "ios";
    return `
      <div class="phone-status">
        <span class="mono" style="font-size:11px">00:46</span>
        ${isIos ? `<div class="phone-cutout-ios" aria-hidden="true"></div>` : `<div class="phone-cutout-android" aria-hidden="true"></div>`}
        <button type="button" class="btn ghost" style="height:20px;padding:0 4px;font-size:10.5px;gap:4px" data-action="toggle-mob-os" title="切换 iOS / Android 状态栏">
          ${ic("wifi", "xs")}
          <span>${rightLabel || (isIos ? "iOS" : "Android")}</span>
        </button>
      </div>
    `;
  };

  /* Reusable Role-Separated Settings Panel (Viewer / Host / App / Diagnostics) */
  AP.renderRoleSettings = function (compact) {
    const ic = AP.icon;
    const dom = AP.state.settingsDomain;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const domains = [
      { id: "viewer", label: "控制端 (Viewer)", icon: "monitor" },
      { id: "host", label: "被控端 (Host)", icon: "broadcast" },
      { id: "app", label: "应用常规 (App)", icon: "sliders" },
      { id: "diagnostics", label: "诊断审计", icon: "pulse" },
    ];

    let body = "";
    if (dom === "viewer") {
      body = `
        <div class="card col" style="gap:10px">
          <div class="row-between">
            <div>
              <div style="font-size:13px;font-weight:600">当前设备单机覆写（PerHostViewerOverrides）</div>
              <div class="muted-sub">${host.label} · 调整仅保存在控制端，绝不篡改被控端默认配置</div>
            </div>
            <span class="pill-xs ${hasOv ? "accent" : "neutral"}">${ic("faders", "xs")}${hasOv ? "已启用单机覆写" : "沿用被控默认"}</span>
          </div>
          <div class="divider"></div>
          <div class="row-between">
            <span>防窥黑屏（锁定远端物理键鼠）</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${eff.privacy}" data-action="toggle-override" data-key="privacy"></button>
          </div>
          <div class="row-between">
            <span>只读观察模式（屏蔽控制端输入）</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${eff.readOnly}" data-action="toggle-override" data-key="readOnly"></button>
          </div>
          <div class="row-between">
            <span>画质策略</span>
            <div class="row" style="gap:4px">
              ${["Smooth", "CodingSharp", "BandwidthSaver"]
                .map(
                  (q) =>
                    `<button type="button" class="btn btn-sm ${eff.quality === q ? "active-seg" : ""}" data-action="set-override" data-key="quality" data-val="${q}">${q === "Smooth" ? "流畅" : q === "CodingSharp" ? "锐利代码" : "省流"}</button>`,
                )
                .join("")}
            </div>
          </div>
          <div class="row-between">
            <span>远控默认 HUD 形态</span>
            <div class="row" style="gap:4px">
              <button type="button" class="btn btn-sm ${AP.state.hudMode === "topbar" ? "active-seg" : ""}" data-action="set-hud" data-val="topbar">36px UU 顶栏</button>
              <button type="button" class="btn btn-sm ${AP.state.hudMode === "island" ? "active-seg" : ""}" data-action="set-hud" data-val="island">灵动玻璃顶岛</button>
            </div>
          </div>
          ${
            hasOv
              ? `<div class="row-between" style="padding-top:4px"><span class="muted-sub">当前存在 ${Object.keys(host.overrides).length} 项专属覆写</span><button type="button" class="btn btn-sm" data-action="reset-overrides">${ic("refresh", "xs")}恢复沿用被控默认</button></div>`
              : ""
          }
        </div>
      `;
    } else if (dom === "host") {
      body = `
        <div class="card col" style="gap:10px">
          <div class="row-between">
            <div>
              <div style="font-size:13px;font-weight:600">本机被控服务与零信任白名单</div>
              <div class="muted-sub">独立于控制端设置 · 仅允许已授权公钥设备接入</div>
            </div>
            <span class="pill-xs ${AP.state.hostListening ? "success" : "warn"}">${AP.state.hostListening ? "监听中" : "已停止"}</span>
          </div>
          <div class="divider"></div>
          <div class="row-between">
            <span>启用本机被控服务</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${AP.state.hostListening}" data-action="toggle-host"></button>
          </div>
          <div class="row-between">
            <span>被控时显示 46pt 本机独享安全小浮窗</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${AP.state.safetyOrbEnabled}" data-action="toggle-safety-orb"></button>
          </div>
          <div class="row-between">
            <span>本机 A2A Agent 桥接网关（E2EE P2P）</span>
            <span class="pill-xs ai mono">127.0.0.1:41920</span>
          </div>
        </div>
      `;
    } else if (dom === "app") {
      body = `
        <div class="card col" style="gap:10px">
          <div style="font-size:13px;font-weight:600">应用外观与交互偏好</div>
          <div class="divider"></div>
          <div class="row-between">
            <span>外观模式（Spatial Dark / Porcelain Light）</span>
            <div class="row" style="gap:4px">
              <button type="button" class="btn btn-sm ${AP.state.theme === "dark" ? "active-seg" : ""}" data-action="set-theme" data-val="dark">${ic("moon", "xs")}深色</button>
              <button type="button" class="btn btn-sm ${AP.state.theme === "light" ? "active-seg" : ""}" data-action="set-theme" data-val="light">${ic("sun", "xs")}瓷白浅色</button>
            </div>
          </div>
          <div class="row-between">
            <span>右下角 8 行鼠标穿透遥测面板</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${AP.state.telemetryVisible}" data-action="toggle-telemetry"></button>
          </div>
          <div class="row-between">
            <span>扫码配对与共享链接协议</span>
            <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("qr", "xs")}打开扫码 / 分享</button>
          </div>
        </div>
      `;
    } else {
      body = `
        <div class="card col" style="gap:10px">
          <div class="row-between">
            <div style="font-size:13px;font-weight:600">诊断脱敏包与安全审计</div>
            <span class="pill-xs success">${ic("shieldCheck", "xs")}Noise_IK 验证通过</span>
          </div>
          <div class="divider"></div>
          <div class="row-between"><span class="muted-sub">桌面硬解管线</span><span class="mono" style="font-size:11.5px">wgpu DX12 / Metal · Zero-Copy</span></div>
          <div class="row-between"><span class="muted-sub">移动硬解管线</span><span class="mono" style="font-size:11.5px">SurfaceView / VideoToolbox · 16KB Align</span></div>
          <div class="row-between"><span class="muted-sub">最近 HITL 审批审计</span><span class="mono" style="font-size:11.5px">2 条待人工确认</span></div>
          <button type="button" class="btn btn-sm" data-action="toast" data-msg="已生成脱敏诊断包（已自动剔除私钥与主机路径）">${ic("download", "sm")}导出脱敏诊断包</button>
        </div>
      `;
    }

    return `
      <div class="col" style="gap:10px">
        <div class="${compact ? "scroll-x" : "row"}" style="gap:6px;flex-wrap:${compact ? "nowrap" : "wrap"}">
          ${domains
            .map(
              (d) =>
                `<button type="button" class="btn btn-sm ${dom === d.id ? "active-seg" : ""}" style="flex:none" data-action="set-settings-domain" data-val="${d.id}">${ic(d.icon, "sm")}${d.label}</button>`,
            )
            .join("")}
        </div>
        ${body}
      </div>
    `;
  };
})();
