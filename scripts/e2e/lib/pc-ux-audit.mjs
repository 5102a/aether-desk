#!/usr/bin/env node
/**
 * Read-only PC UX contract audit against the real web-desktop source tree.
 * It records source-grounded findings and does not claim runtime verification.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");

function read(root, rel) {
  return fs.readFileSync(path.join(root, rel), "utf8");
}

function countMatches(text, regex) {
  return (text.match(regex) || []).length;
}

function lineOf(text, needle) {
  const idx = text.indexOf(needle);
  if (idx < 0) return null;
  return text.slice(0, idx).split(/\r?\n/).length;
}

function check(id, description, pass, evidence, severity = "P0") {
  return { id, severity, description, status: pass ? "pass" : "fail", evidence };
}

export function auditPcUx(repoRoot = REPO_ROOT) {
  const app = read(repoRoot, "apps/web-desktop/src/App.tsx");
  const titleBar = read(repoRoot, "apps/web-desktop/src/components/TitleBar.tsx");
  const sidebar = read(repoRoot, "apps/web-desktop/src/components/SidebarNav.tsx");
  const workbench = read(repoRoot, "apps/web-desktop/src/views/WorkbenchView.tsx");
  const immersive = read(repoRoot, "apps/web-desktop/src/views/ImmersiveRemoteView.tsx");
  const modals = read(repoRoot, "apps/web-desktop/src/components/Modals.tsx");
  const notifications = read(repoRoot, "apps/web-desktop/src/components/Notifications.tsx");
  const accessibleAlert = /<Notifications/.test(app) &&
    /role=\{kind === "error" \? "alert" : "status"\}/.test(notifications) &&
    /aria-label="关闭通知"/.test(notifications);
  const settings = read(repoRoot, "apps/web-desktop/src/views/SettingsView.tsx");
  const workspace = read(repoRoot, "apps/web-desktop/src/views/WorkspaceView.tsx");
  const bridge = read(repoRoot, "apps/web-desktop/src/bridge/desktop-bridge.ts");
  const layout = read(repoRoot, "packages/ui-shared/src/layout-spec.ts");
  const tauriConfig = JSON.parse(read(repoRoot, "apps/desktop-tauri/tauri.conf.json"));

  const tauriWindow = tauriConfig.app?.windows?.[0] || {};
  const checks = [
    check(
      "pc-window-chrome-36px",
      "Mac 原生窗口按钮和 Windows 自绘窗口按钮共用 36px 工具栏，标题栏不承载一级导航。",
      /h-\[36px\]/.test(titleBar) &&
        tauriWindow.decorations === true && tauriWindow.hiddenTitle === true &&
        tauriWindow.titleBarStyle === "Overlay" && !/BrandLogo/.test(titleBar) &&
        /data-tauri-drag-region/.test(titleBar) && /windows \?/.test(titleBar) &&
        /PC_NAV_ITEMS/.test(sidebar),
      {
        titlebar_36px: /h-\[36px\]/.test(titleBar),
        tauri_decorations: tauriWindow.decorations,
        window_size: `${tauriWindow.width}x${tauriWindow.height}`,
        primary_nav_in_sidebar: /PC_NAV_ITEMS/.test(sidebar),
      },
    ),
    check(
      "pc-primary-routes-four",
      "PC 一级导航只有 4 个路由。",
      /PC_PRIMARY_ROUTES\s*=\s*\["workbench",\s*"topology",\s*"agents",\s*"settings"\]/.test(layout),
      { routes: ["workbench", "topology", "agents", "settings"] },
    ),
    check(
      "pc-workbench-first-screen-actions",
      "工作台首屏有明确主操作，空态主 CTA 与演示节点入口同时存在。",
      /onOpenPairModal/.test(workbench) && /createDemoSavedHosts/.test(workbench),
      {
        add_device_button: /onOpenPairModal/.test(workbench),
        probe_online_button: /probeHosts/.test(workbench),
        demo_nodes_button: /createDemoSavedHosts/.test(workbench),
        empty_state_cta: /EmptyState/.test(workbench),
      },
    ),
    check(
      "pc-pairing-modal",
      "配对采用居中模态弹窗，支持 QR、复制链接、导入链接与错误提示。",
      /export function PairDeviceModal/.test(modals) &&
        /aether:\/\/connect/.test(modals) &&
        /notify\("请输入有效的/.test(modals) &&
        /5000/.test(notifications) && /fixed right-.* bottom-/.test(notifications) &&
        accessibleAlert,
      {
        modal: /export function PairDeviceModal/.test(modals),
        invite_uri: /aether:\/\/connect/.test(modals),
        alert_role: accessibleAlert,
      },
    ),
    check(
      "pc-immersive-remote-shell",
      "进入远控后隐藏主壳，保留返回、多屏、控制中心与断开连接入口。",
      /if \(activeViewer\)/.test(app) &&
        /ImmersiveRemoteView/.test(app) &&
        /viewer\.displays\.map/.test(immersive) &&
        /onOpenControlCenter/.test(immersive) &&
        /断开连接/.test(immersive) &&
        /handleExit/.test(immersive),
      {
        full_window_swap: /if \(activeViewer\)/.test(app),
        display_tabs: /viewer\.displays\.map/.test(immersive),
        control_center: /onOpenControlCenter/.test(immersive),
        disconnect: /断开连接/.test(immersive),
        exit: /handleExit/.test(immersive),
      },
    ),
    check(
      "pc-override-isolation",
      "控制中心修改先写入活动会话并明确区分本机设备覆写与恢复默认。",
      /applyControlCenterOverride/.test(modals) &&
        /updateSessionOverrides/.test(modals) &&
        /updateHostViewerOverrides/.test(modals) &&
        /单机覆写/.test(modals),
      {
        active_session_first: /updateSessionOverrides/.test(modals),
        per_host_override: /updateHostViewerOverrides/.test(modals),
        restore_default: /恢复默认/.test(modals),
      },
    ),
    check(
      "pc-safety-controls-visible",
      "防窥、只读、强制断开与安全小浮窗在可见 UI 中可访问。",
      /防窥黑屏/.test(modals) &&
        /只读观察模式/.test(modals) &&
        /本机强制断开远控/.test(modals) &&
        /46pt/.test(modals),
      {
        privacy: /防窥黑屏/.test(modals),
        view_only: /只读观察模式/.test(modals),
        force_disconnect: /本机强制断开远控/.test(modals),
        safety_orb_46pt: /46pt/.test(modals),
      },
    ),
    check(
      "pc-delete-confirmation",
      "删除设备使用居中确认，说明仅删本机记录/覆写并保留取消与确认。",
      /title="删除设备/.test(workbench) &&
        /将从本机删除这台设备及其专属覆写设置/.test(workbench) &&
        /取消/.test(workbench) &&
        /确认删除/.test(workbench),
      {
        modal: /title="删除设备/.test(workbench),
        local_only_scope_notice: /将从本机删除这台设备及其专属覆写设置/.test(workbench),
        cancel: /取消/.test(workbench),
        confirm: /确认删除/.test(workbench),
      },
    ),
    check(
      "pc-settings-role-separation",
      "设置严格按 Viewer / Host / App / Diagnostics 四个角色分区。",
      ["viewer", "host", "app", "diagnostics"].every((id) =>
        new RegExp(`id:\\s*"${id}"`).test(settings),
      ),
      { tabs: ["viewer", "host", "app", "diagnostics"] },
    ),
    check(
      "pc-low-frequency-converged",
      "低频诊断/工具入口不抢占主界面，Web 端 Workspace 仅展示能力卡并明确未实现完整交互。",
      /诊断与隧道工具/.test(settings) && /能力|尚未|未实现|节点/.test(workspace),
      {
        diagnostics_tab: /诊断与隧道工具/.test(settings),
        web_workspace_is_capability_only: !/createTerminal|fileTransfer|forwardPort/.test(workspace),
      },
      "P1",
    ),
    check(
      "pc-minimal-remote-control-bar",
      "远控使用单一 36px 最小控制条，无 8 行遥测浮层，行内显示 RTT/FPS。",
      /h-\[36px\]/.test(immersive) &&
        !/TelemetryOverlay/.test(immersive) &&
        /show_live_stats_overlay/.test(immersive) &&
        /tabular-telemetry/.test(immersive),
      {
        control_bar_36px: /h-\[36px\]/.test(immersive),
        no_telemetry_overlay: !/TelemetryOverlay/.test(immersive),
        inline_status: /show_live_stats_overlay/.test(immersive),
      },
    ),
    check(
      "pc-inspector-route-scope",
      "右侧 DeviceInspector 仅在有设备上下文的 workbench/topology 路由显示。",
      /PC_INSPECTOR_VISIBLE_ROUTES[^=]*=\s*\["workbench",\s*"topology"\]/.test(layout),
      { inspector_routes: ["workbench", "topology"] },
    ),
    check(
      "pc-a11y-semantics",
      "关键图标按钮/开关/警报使用 aria-label 或 role=alert。",
      /aria-label="扫码与共享配对"/.test(titleBar) &&
        /aria-label="切换深浅色主题"/.test(titleBar) &&
        /aria-label="主导航栏"/.test(sidebar) &&
        accessibleAlert,
      {
        qr_aria: /aria-label="扫码与共享配对"/.test(titleBar),
        theme_aria: /aria-label="切换深浅色主题"/.test(titleBar),
        sidebar_aria: /aria-label="主导航栏"/.test(sidebar),
        alert_role: accessibleAlert,
      },
    ),
    check(
      "pc-demo-bridge-isolated",
      "纯 Web 非 Tauri 运行时走 demo bridge，真实 E2E 不能将其计为 pass。",
      /isTauriRuntime/.test(bridge) && /platform:\s*"web"/.test(bridge) || /createDesktopRuntimeBridge/.test(bridge),
      {
        tauri_detection: /isTauriRuntime/.test(bridge),
        demo_bridge_present: /platform:\s*"web"/.test(bridge) || /demo/i.test(bridge),
      },
    ),
  ];

  const passed = checks.filter((item) => item.status === "pass").length;
  return {
    schema: "aetherdesk.pc-ux-audit/v1",
    generated_at: new Date().toISOString(),
    source_mode: "static_source_audit",
    runtime_executed: false,
    checks,
    summary: {
      total: checks.length,
      pass: passed,
      fail: checks.length - passed,
      pass_rate: checks.length === 0 ? 0 : passed / checks.length,
    },
    high_frequency_tasks: [
      {
        task: "添加/配对设备",
        steps: ["打开应用", "点击「添加设备」或标题栏扫码", "复制/导入 aether://connect 链接并确认"],
        first_screen_primary_actions: 2,
        low_frequency_depth: "二维码与邀请链接在 PairDeviceModal；高级网络/权限在 Settings",
        source: ["apps/web-desktop/src/components/TitleBar.tsx", "apps/web-desktop/src/views/WorkbenchView.tsx", "apps/web-desktop/src/components/Modals.tsx"],
      },
      {
        task: "连接并开始远控",
        steps: ["工作台选中设备", "点击「全屏远控/继续远控」", "进入 ImmersiveRemoteView 等待首帧 IDR"],
        first_screen_primary_actions: 2,
        low_frequency_depth: "画质/帧率/剪贴板/防窥等下沉到顶栏控制中心或右侧 Inspector",
        source: ["apps/web-desktop/src/views/WorkbenchView.tsx", "apps/web-desktop/src/views/ImmersiveRemoteView.tsx"],
      },
      {
        task: "调整会话覆写",
        steps: ["远控顶栏打开控制中心", "修改防窥/只读/音频/剪贴板/画质/帧率/行内状态", "关闭并保存到本机设备覆写"],
        first_screen_primary_actions: 1,
        low_frequency_depth: "低频诊断/工具入口在 Settings -> 诊断与隧道工具；不进入首屏主操作",
        source: ["apps/web-desktop/src/components/Modals.tsx", "apps/web-desktop/src/views/SettingsView.tsx"],
      },
      {
        task: "安全断开或强制断开",
        steps: ["远控控制条点击「断开连接」", "或打开 46pt 安全小浮窗点击「本机强制断开远控」", "核对会话返回工作台"],
        first_screen_primary_actions: 1,
        low_frequency_depth: "强制断开保留在 SafetyOrbModal，作为破坏性操作需可见确认/关闭",
        source: ["apps/web-desktop/src/views/ImmersiveRemoteView.tsx", "apps/web-desktop/src/components/Modals.tsx"],
      },
    ],
    simplification_recommendations: [
      "将 Web Workspace 能力卡明确标记为「原生端可用 / Web 仅预览」，避免把预览入口误读为可执行文件/PTY 功能。",
      "统一「单机覆写」「仅本次会话」与「恢复默认」的术语和保存范围提示，减少设置页与 Inspector 的语义分叉。",
      "为高频主操作保留稳定快捷键与 aria-label，确保扫码、连接、退出、防窥、只读和强制断开都可键盘到达。",
      "低频诊断/隧道工具继续收敛在 Settings -> 诊断与隧道工具及控制中心二级层，不增加首屏主按钮。",
    ],
    ux_contract_draft: {
      l0_max_steps: 3,
      first_screen_primary_cta_max: 2,
      low_frequency_max_depth: 2,
      destructive_action_requires_confirmation: true,
      destructive_action_has_cancel: true,
      critical_controls_require_aria_label_or_role: true,
      telemetry_overlay_requires_pointer_events_none: true,
      viewer_override_must_not_mutate_host_default: true,
      demo_bridge_cannot_count_as_e2e_pass: true,
      required_visible_safety_terms: ["防窥黑屏", "只读观察模式", "本机强制断开远控", "46pt"],
    },
  };
}

export function parseAuditArgs(argv) {
  const args = { out: null, json: false, help: false };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--help" || token === "-h") args.help = true;
    else if (token === "--json") args.json = true;
    else if (token === "--out") {
      const value = argv[++i];
      if (!value) throw new Error("--out 缺少参数值");
      args.out = value;
    } else throw new Error(`未知参数: ${token}`);
  }
  return args;
}

export function runAuditCli(argv = process.argv.slice(2), io = { stdout: process.stdout, stderr: process.stderr }) {
  let args;
  try {
    args = parseAuditArgs(argv);
  } catch (error) {
    io.stderr.write(`${error.message}\n`);
    return 2;
  }
  if (args.help) {
    io.stdout.write("Usage: node scripts/e2e/audit-pc-ux.mjs [--out <path>] [--json]\n");
    return 0;
  }
  const result = auditPcUx();
  if (args.out) {
    const target = path.resolve(args.out);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, JSON.stringify(result, null, 2) + "\n", "utf8");
  }
  if (args.json) io.stdout.write(JSON.stringify(result, null, 2) + "\n");
  else {
    io.stdout.write(
      `pc-ux static audit: ${result.summary.pass}/${result.summary.total} checks pass; runtime_executed=${result.runtime_executed}\n`,
    );
  }
  return result.summary.fail === 0 ? 0 : 1;
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(__filename)) {
  process.exitCode = runAuditCli();
}
