/* V1 · Spatial Bento Glass (空间晶璃 · 旗舰平衡版)
 * PC: 54px Left Floating Pill Dock + Asymmetric Bento Spatial Grid + Dual Remote HUD (UU Topbar <-> Dynamic Island)
 * Mobile: Hero Preview Card + 2-Column Bento Tiles + Floating Glass 4-Tab Pill Nav + BottomSheet Control Center
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderV1Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const v1 = st.v1;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const pendingApprovals = st.approvals.filter((a) => a.status === "pending");

    const isRemote = v1.pcScene === "remote";
    const useTopbarHud = isRemote && st.hudMode === "topbar";

    const chromeCenter = useTopbarHud
      ? `<div class="row" style="gap:4px">
          ${host.displays
            .map(
              (d, idx) =>
                `<button type="button" class="btn btn-sm ${st.activeDisplay === idx ? "active-seg" : "ghost"}" style="height:26px;font-size:11.5px" data-action="set-display" data-val="${idx}">${ic("monitor", "xs")}${d.split("·")[0].trim()}</button>`,
            )
            .join("")}
          <span class="pill-xs success mono" style="margin-inline-start:4px">${host.rttMs} ms · ${host.fps}fps</span>
        </div>`
      : `<button type="button" class="btn btn-sm ghost" style="height:24px;padding:0 10px;border:1px solid var(--border-soft);background:var(--surface)" data-action="open-dialog" data-dialog="command">
          ${ic("search", "xs")}<span style="color:var(--muted);font-size:11.5px">搜索设备、派发 Agent 或执行命令</span><span class="mono" style="font-size:10px;opacity:.7;margin-inline-start:8px">Ctrl+K</span>
        </button>`;

    const chromeRight = isRemote
      ? `<button type="button" class="btn btn-sm" style="height:24px" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}控制中心</button>
         <button type="button" class="btn btn-sm danger-soft" style="height:24px" data-action="v1-pc-scene" data-val="dashboard">${ic("power", "xs")}断开</button>`
      : `<button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="扫码 / 共享配对链接">${ic("qr", "sm")}</button>`;

    let mainContent = "";
    if (isRemote) {
      mainContent = `
        <div class="remote-stage" style="flex:1;margin:12px;min-height:540px">
          ${
            st.hudMode === "island"
              ? `<div class="dyn-island">
                  ${ic("monitor", "xs")}
                  <span>${host.label}</span>
                  <span class="mono" style="color:#34D399">${host.rttMs}ms</span>
                  <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px;color:#F4F7FC" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}控制</button>
                  <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px;color:#FB7185" data-action="v1-pc-scene" data-val="dashboard">${ic("power", "xs")}</button>
                </div>`
              : ""
          }
          <div class="remote-mock-desktop">
            <div class="remote-mock-win col" style="gap:6px">
              <div class="row-between">
                <span style="font-weight:600;color:#F4F7FC">${ic("terminal", "xs")} ${host.label} · ${host.displays[st.activeDisplay] || host.displays[0]}</span>
                <span class="pill-xs ${eff.privacy ? "warn" : "success"}">${eff.privacy ? "防窥黑屏已开" : "屏幕可见"}</span>
              </div>
              <div class="mono" style="font-size:10.5px;color:#93C5FD">cargo test --workspace --locked · PASS (42/42)</div>
              <div class="mono" style="font-size:10.5px;color:#86EFAC">wgpu DX12 Zero-Copy Surface · top_inset_px: ${st.hudMode === "topbar" ? "36" : "0"}</div>
              <div class="row" style="margin-top:6px;flex-wrap:wrap">
                <button type="button" class="btn btn-sm" style="background:rgba(255,255,255,0.08);color:#F4F7FC;border-color:rgba(255,255,255,0.16)" data-action="toggle-hud">
                  ${ic("swap", "xs")}切为${st.hudMode === "topbar" ? "灵动玻璃顶岛" : "36px UU 融合顶栏"}
                </button>
                <button type="button" class="btn btn-sm" style="background:rgba(255,255,255,0.08);color:#F4F7FC;border-color:rgba(255,255,255,0.16)" data-action="open-dialog" data-dialog="control-center">
                  ${ic("faders", "xs")}${hasOv ? "单机覆写生效中" : "沿用被控默认"}
                </button>
              </div>
            </div>
            <div class="remote-mock-win col" style="gap:6px">
              <div class="row-between">
                <span style="font-weight:600;color:#F4F7FC">${ic("robot", "xs")} 伴随 Agent 会话</span>
                <span class="pill-xs ai">A2A P2P</span>
              </div>
              <div style="font-size:11px;color:#CBD5E1">${host.agents.join(" · ")} 正在此节点待命，可随时通过 Ctrl+K 唤醒协作。</div>
              <div style="font-size:10.5px;color:#94A3B8">提示：点击右上角 46pt 品牌小浮窗可体验被控端本机独享防拦截安全舱。</div>
            </div>
          </div>
          ${AP.renderSafetyOrb()}
          ${AP.renderTelemetryHud(host, false)}
        </div>
      `;
    } else if (v1.pcTab === "workspace") {
      mainContent = `
        <div class="col" style="gap:12px;flex:1">
          <div class="row-between">
            <div>
              <h2 class="page-h1">无画面隧道工作区</h2>
              <div class="muted-sub">独立 QUIC 复用通道 · 无需开启视频流即可秒开 PTY 终端、双栏文件与端口转发</div>
            </div>
            <button type="button" class="btn btn-md primary" data-action="v1-pc-scene" data-val="remote">${ic("monitor", "sm")}切入画面远控</button>
          </div>
          <div style="display:grid;grid-template-columns:1.25fr 0.75fr;gap:12px;flex:1">
            <div class="card surface-always-dark col" style="gap:8px;border-color:rgba(255,255,255,0.12)">
              <div class="row-between">
                <span class="mono" style="font-size:12px;color:#38BDF8">${ic("terminal", "sm")} PTY · ${host.label}</span>
                <span class="pill-xs success">低功耗无画面</span>
              </div>
              <div class="col mono" style="gap:5px;font-size:11px;margin-top:4px">
                ${st.ptyLines
                  .map(
                    (l) =>
                      `<div><span style="color:#64748B">${l.ts}</span> <span style="color:${l.tone === "ok" ? "#34D399" : l.tone === "cmd" ? "#F4F7FC" : "#93C5FD"}">${l.text}</span></div>`,
                  )
                  .join("")}
              </div>
              <div class="row" style="margin-top:auto">
                <button type="button" class="btn btn-sm" style="background:rgba(255,255,255,0.08);color:#F4F7FC;border-color:rgba(255,255,255,0.14)" data-action="run-pty-cmd">${ic("play", "xs")}执行健康探针</button>
              </div>
            </div>
            <div class="col" style="gap:10px">
              <div class="card col" style="gap:8px">
                <div class="row-between"><span style="font-weight:600">${ic("plugs", "sm")} 端口转发</span><span class="pill-xs accent mono">${st.portForwards.length} 活跃</span></div>
                ${st.portForwards
                  .map(
                    (p) =>
                      `<div class="row-between" style="font-size:11.5px"><span>${p.name}</span><span class="mono muted-sub">${p.local.split(":")[1]} → ${p.remote}</span></div>`,
                  )
                  .join("")}
              </div>
              <div class="card col" style="gap:8px;flex:1">
                <div class="row-between"><span style="font-weight:600">${ic("folder", "sm")} 远端文件</span><button type="button" class="btn btn-sm ghost" data-action="toast" data-msg="已触发零拷贝增量文件上传">${ic("upload", "xs")}上传</button></div>
                ${st.files
                  .map(
                    (f) =>
                      `<div class="row-between" style="font-size:11.5px"><span>${ic(f.kind === "folder" ? "folder" : "file", "xs")} ${f.name}</span><span class="mono muted-sub">${f.size}</span></div>`,
                  )
                  .join("")}
              </div>
            </div>
          </div>
        </div>
      `;
    } else if (v1.pcTab === "agents") {
      mainContent = `
        <div class="col" style="gap:12px;flex:1">
          <div class="row-between">
            <div>
              <h2 class="page-h1">AI Agent 桥接枢纽</h2>
              <div class="muted-sub">本机 A2A 网关 · 跨设备发现 Codex / Claude / Antigravity 与零信任 HITL 审批</div>
            </div>
            <div class="row">
              <button type="button" class="btn btn-sm" data-action="toast" data-msg="已复制 MCP Hub JSON 配置">${ic("copy", "xs")}复制 MCP 配置</button>
              <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("sparkle", "sm")}派发巡检任务</button>
            </div>
          </div>
          ${
            pendingApprovals.length
              ? `<div class="hitl-card ${pendingApprovals[0].risk === "critical" ? "critical" : ""}">
                  <div class="row-between">
                    <div class="row">
                      <span class="pill-xs ${pendingApprovals[0].risk === "critical" ? "danger" : "warn"}">${ic("shieldWarn", "xs")}HITL 人工审批 · ${pendingApprovals[0].risk.toUpperCase()}</span>
                      <span style="font-weight:600;font-size:12.5px">${pendingApprovals[0].agent} @ ${pendingApprovals[0].hostLabel}</span>
                    </div>
                    <span class="mono muted-sub">${pendingApprovals[0].tool}</span>
                  </div>
                  <div style="font-size:12px;color:var(--fg-2)">${pendingApprovals[0].summary}</div>
                  <div class="mono" style="font-size:11px;padding:6px 8px;border-radius:8px;background:rgba(0,0,0,0.22)">${pendingApprovals[0].command}</div>
                  <div class="row" style="justify-content:flex-end">
                    <button type="button" class="btn btn-sm danger-soft" data-action="resolve-approval" data-id="${pendingApprovals[0].id}" data-decision="rejected">${ic("x", "xs")}拒绝</button>
                    <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${pendingApprovals[0].id}" data-decision="approved">${ic("check", "xs")}仅本次放行</button>
                  </div>
                </div>`
              : `<div class="card row-between"><span class="pill-xs success">${ic("checkCircle", "xs")}零待办高危审批</span><span class="muted-sub">所有跨设备 Agent 调用均已满足零信任策略</span></div>`
          }
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:12px">
            ${st.agentMessages
              .map(
                (m) => `
                  <div class="card col" style="gap:6px">
                    <div class="row-between">
                      <span style="font-weight:600;font-size:12.5px">${ic("robot", "sm")} ${m.from}</span>
                      <span class="pill-xs ${m.state === "completed" ? "success" : "accent"}">${m.state === "completed" ? "已完成" : "执行中"}</span>
                    </div>
                    <div style="font-size:12px;color:var(--fg-2)">${m.text}</div>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    } else if (v1.pcTab === "settings") {
      mainContent = `
        <div class="col" style="gap:12px;flex:1">
          <div>
            <h2 class="page-h1">角色分层设置与审计</h2>
            <div class="muted-sub">严格隔离控制端 (Viewer) · 被控端 (Host) · 应用常规 (App) · 诊断与审计 (Diagnostics)</div>
          </div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      // Home: Asymmetric Spatial Bento Matrix
      mainContent = `
        <div class="col" style="gap:12px;flex:1">
          <div class="row-between">
            <div>
              <h2 class="page-h1">空间设备矩阵</h2>
              <div class="muted-sub">A+E 融合基准布局 · 左侧悬浮药丸 Dock × 非对称 Bento 空间拼图</div>
            </div>
            <div class="row">
              <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="pair">${ic("qr", "sm")}扫码 / 共享</button>
              <button type="button" class="btn btn-md primary" data-action="open-dialog" data-dialog="pair">${ic("plus", "sm")}添加设备</button>
            </div>
          </div>

          <div style="display:grid;grid-template-columns:1.34fr 1fr;gap:12px;flex:1">
            <!-- Hero Recent Host Card -->
            <div class="card hero col" style="grid-row:1 / span 2;justify-content:space-between;gap:12px">
              <div class="row-between">
                <div class="row">
                  <span class="status-dot ${host.online ? "online" : "offline"}"></span>
                  <div>
                    <div style="font-size:15px;font-weight:600">${host.label}</div>
                    <div class="mono muted-sub">${host.os} · ${AP.shortId(host.endpointId)}</div>
                  </div>
                </div>
                <span class="pill-xs success mono">${host.pathMode} · ${host.rttMs ?? "--"} ms</span>
              </div>

              <div class="surface-always-dark" style="flex:1;min-height:150px;border-radius:12px;border:1px solid rgba(255,255,255,0.12);padding:12px;display:flex;flex-direction:column;justify-content:space-between;background:radial-gradient(circle at 75% 25%,rgba(56,189,248,0.24),transparent 48%),linear-gradient(140deg,#0E1E36,#173256 60%,#10203B)">
                <div class="row-between">
                  <span class="pill-xs" style="background:rgba(10,14,22,0.68);border-color:rgba(255,255,255,0.16);color:#F4F7FC">${ic("monitor", "xs")}${host.displays.length} 块屏幕 · ${host.codec}</span>
                  <span class="pill-xs ${hasOv ? "accent" : "neutral"}" style="background:rgba(10,14,22,0.68);color:#93C5FD">${hasOv ? "单机覆写生效" : "沿用被控默认"}</span>
                </div>
                <div class="row-between">
                  <span class="mono" style="font-size:11px;color:rgba(244,247,252,0.8)">Agent: ${host.agents.join(" / ")}</span>
                  <span class="mono" style="font-size:11px;color:#34D399">${host.fps} fps · ${AP.fmtBitrate(host.bitrateKbps)}</span>
                </div>
              </div>

              <div class="row">
                <button type="button" class="btn btn-lg primary" style="flex:1" data-action="v1-pc-scene" data-val="remote">${ic("plugCharging", "lg")}立即连接桌面</button>
                <button type="button" class="btn btn-lg" data-action="v1-pc-tab" data-val="workspace" title="无画面隧道工作区">${ic("terminal", "md")}隧道</button>
                <button type="button" class="btn btn-lg" data-action="open-dialog" data-dialog="control-center" title="单机覆写设置">${ic("sliders", "md")}</button>
              </div>
            </div>

            <!-- Right Top Tile: Local Host + Safety Orb -->
            <div class="card col" style="justify-content:space-between;gap:10px">
              <div class="row-between">
                <div class="row">${ic("broadcast", "card")}<span class="card-title">本机被控与安全舱</span></div>
                <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
              </div>
              <div class="muted-sub">
                ${st.hostListening ? "监听中 · 2 台白名单设备可零信任直连" : "已暂停被控接入"}
              </div>
              <div class="row-between">
                <span class="pill-xs ${st.safetyOrbEnabled ? "success" : "neutral"}">${ic("shieldCheck", "xs")}46pt 安全小浮窗${st.safetyOrbEnabled ? "开启" : "关闭"}</span>
                <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="safety-orb">预览浮窗</button>
              </div>
            </div>

            <!-- Right Bottom Tile: AI Agent Hub Snapshot -->
            <div class="card col" style="justify-content:space-between;gap:10px">
              <div class="row-between">
                <div class="row">${ic("robot", "card")}<span class="card-title">A2A Agent 路由</span></div>
                ${
                  pendingApprovals.length
                    ? `<span class="pill-xs warn">${pendingApprovals.length} 待审批</span>`
                    : `<span class="pill-xs ai">3 节点在线</span>`
                }
              </div>
              <div class="muted-sub">Codex / Claude / Antigravity 跨设备自动发现与流式任务协同</div>
              <div class="row-between">
                <span class="mono muted-sub" style="font-size:11px">127.0.0.1:41920</span>
                <button type="button" class="btn btn-sm ai-soft" data-action="v1-pc-tab" data-val="agents">${ic("sparkle", "xs")}进入枢纽</button>
              </div>
            </div>
          </div>

          <!-- Bottom Device Strip -->
          <div style="display:grid;grid-template-columns:repeat(4,1fr);gap:10px">
            ${st.hosts
              .map(
                (h) => `
                  <button type="button" class="card row-between" style="text-align:left;cursor:pointer;padding:10px 12px;border-color:${h.id === host.id ? "var(--ad-accent-border)" : "var(--border)"};background:${h.id === host.id ? "var(--ad-accent-soft)" : "var(--ed-surface)"}" data-action="select-host" data-val="${h.id}">
                    <div class="row" style="min-width:0">
                      <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                      <div style="min-width:0">
                        <div style="font-size:12px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label.split(" ")[0]}</div>
                        <div class="mono muted-sub" style="font-size:10.5px">${h.online ? h.rttMs + " ms" : "待机"}</div>
                      </div>
                    </div>
                    ${ic(h.icon, "sm")}
                  </button>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    }

    const dockItems = [
      { id: "home", icon: "grid", label: "空间总览" },
      { id: "workspace", icon: "terminal", label: "隧道工作区" },
      { id: "agents", icon: "robot", label: "Agent 枢纽", badge: pendingApprovals.length },
      { id: "settings", icon: "settings", label: "角色设置" },
    ];

    return `
      <div class="pc-window" data-edition="v1">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        ${
          isRemote
            ? mainContent
            : `<div style="display:flex;gap:14px;padding:14px;flex:1;min-height:576px">
                <nav aria-label="V1 悬浮药丸导航" style="width:54px;align-self:center;border-radius:999px;padding:10px 0;background:var(--surface);backdrop-filter:blur(22px);border:1px solid var(--border);box-shadow:var(--elev-raised);display:flex;flex-direction:column;align-items:center;gap:8px;flex-shrink:0">
                  ${dockItems
                    .map(
                      (item) => `
                        <button type="button" title="${item.label}" aria-label="${item.label}"
                          style="position:relative;width:36px;height:36px;border-radius:50%;border:0;cursor:pointer;display:flex;align-items:center;justify-content:center;background:${v1.pcTab === item.id ? "var(--ad-accent-grad)" : "transparent"};color:${v1.pcTab === item.id ? "#FFF" : "var(--muted)"};box-shadow:${v1.pcTab === item.id ? "0 4px 14px rgba(59,130,246,0.34)" : "none"}"
                          data-action="v1-pc-tab" data-val="${item.id}">
                          ${ic(item.icon, "dock")}
                          ${item.badge ? `<span style="position:absolute;top:2px;right:2px;width:8px;height:8px;border-radius:50%;background:var(--warn)"></span>` : ""}
                        </button>
                      `,
                    )
                    .join("")}
                </nav>
                <main style="flex:1;min-width:0;display:flex;flex-direction:column">${mainContent}</main>
              </div>`
        }
      </div>
    `;
  }

  function renderV1Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const v1 = st.v1;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (v1.mobScene === "remote") {
      body = `
        <div class="remote-stage" style="min-height:360px;flex:1">
          <div class="dyn-island" style="height:28px;font-size:11px;padding:0 9px">
            ${ic("monitor", "xs")}<span>${host.label.split(" ")[0]} · 屏${st.activeDisplay + 1}</span>
            <span class="mono" style="color:#34D399">${host.rttMs}ms</span>
          </div>
          <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:42px 14px 14px;text-align:center">
            <div class="col" style="align-items:center;gap:6px">
              <span class="pill-xs" style="background:rgba(10,14,22,0.7);color:#38BDF8">${st.mobileOs === "ios" ? "VideoToolbox Metal 零拷贝" : "SurfaceView 硬解直出"}</span>
              <span style="font-size:11.5px;color:#CBD5E1">双指缩放 · 单指触控板/直点自由切换</span>
            </div>
          </div>
          ${AP.renderTelemetryHud(host, true)}
        </div>
        <div style="display:grid;grid-template-columns:repeat(5,1fr);gap:6px">
          <button type="button" class="btn btn-sm" style="padding:0" data-action="toast" data-msg="已发送 Esc">Esc</button>
          <button type="button" class="btn btn-sm" style="padding:0" data-action="toast" data-msg="已切换修饰键">${st.mobileOs === "ios" ? "Cmd" : "Ctrl"}</button>
          <button type="button" class="btn btn-sm" style="padding:0" data-action="toast" data-msg="已发送 Tab">Tab</button>
          <button type="button" class="btn btn-sm" style="padding:0" data-action="toast" data-msg="呼出系统软键盘">${ic("keyboard", "sm")}</button>
          <button type="button" class="btn btn-sm active-seg" style="padding:0" data-action="open-mobile-sheet" data-val="control-center">${ic("sliders", "sm")}</button>
        </div>
        <div class="row">
          <button type="button" class="btn btn-md" style="flex:1" data-action="open-mobile-sheet" data-val="control-center">${ic("faders", "sm")}控制中心</button>
          <button type="button" class="btn btn-md danger-soft" style="flex:1" data-action="v1-mob-scene" data-val="dashboard">${ic("power", "sm")}断开会话</button>
        </div>
      `;
    } else if (v1.mobTab === "agents") {
      body = `
        <div class="row-between">
          <div><div style="font-size:16px;font-weight:600">Agent 枢纽</div><div class="muted-sub">跨端 A2A 与零信任审批</div></div>
          <span class="pill-xs ai">P2P 在线</span>
        </div>
        ${
          pending[0]
            ? `<div class="hitl-card">
                <div class="row-between"><span class="pill-xs warn">${ic("shieldWarn", "xs")}高危确认</span><span class="mono muted-sub">${pending[0].tool}</span></div>
                <div style="font-size:12px;font-weight:500">${pending[0].summary}</div>
                <div class="row">
                  <button type="button" class="btn btn-md danger-soft" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                  <button type="button" class="btn btn-md primary" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">放行</button>
                </div>
              </div>`
            : `<div class="card"><span class="pill-xs success">全部审批已处理</span></div>`
        }
        ${st.agentMessages
          .map(
            (m) =>
              `<div class="card col" style="gap:4px"><div style="font-size:12px;font-weight:600">${m.from}</div><div style="font-size:11.5px;color:var(--fg-2)">${m.text}</div></div>`,
          )
          .join("")}
      `;
    } else if (v1.mobTab === "settings") {
      body = AP.renderRoleSettings(true);
    } else if (v1.mobTab === "workspace") {
      body = `
        <div class="row-between"><div style="font-size:16px;font-weight:600">隧道工作区</div><span class="pill-xs success">低功耗 PTY</span></div>
        <div class="card surface-always-dark mono" style="font-size:10.5px;line-height:1.5">
          ${st.ptyLines.map((l) => `<div>${l.text}</div>`).join("")}
        </div>
        <div class="card col" style="gap:6px">
          <div style="font-size:12.5px;font-weight:600">端口转发</div>
          ${st.portForwards.map((p) => `<div class="row-between" style="font-size:11.5px"><span>${p.name}</span><span class="mono muted-sub">${p.remote}</span></div>`).join("")}
        </div>
      `;
    } else {
      body = `
        <div class="row-between">
          <div class="row" style="gap:8px">${AP.brandLogo(24)}<div><div style="font-size:16px;font-weight:600;line-height:1.2">AetherDesk</div><div class="muted-sub">Spatial Bento · 移动主控</div></div></div>
          <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("scan", "sm")}扫码</button>
        </div>
        <div class="card hero col" style="gap:10px">
          <div class="row-between">
            <div><div style="font-size:14px;font-weight:600">${host.label}</div><div class="mono muted-sub" style="font-size:11px">${host.pathMode} · ${host.rttMs} ms</div></div>
            <span class="pill-xs success">${ic("shieldCheck", "xs")}E2EE</span>
          </div>
          <div class="surface-always-dark" style="height:108px;border-radius:12px;padding:10px;display:flex;flex-direction:column;justify-content:space-between;background:linear-gradient(135deg,#0D1C34,#1A365D)">
            <span class="mono" style="font-size:10.5px;color:#93C5FD">${host.displays[0]}</span>
            <span class="mono" style="font-size:10.5px;color:#34D399">${host.fps} fps · ${host.codec}</span>
          </div>
          <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="v1-mob-scene" data-val="remote">
            ${ic("plugCharging", "lg")}立即连接远控（48dp）
          </button>
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          <div class="card col" style="gap:6px">
            <div class="row-between"><span style="font-size:12.5px;font-weight:600">${ic("broadcast", "sm")} 本机被控</span><button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button></div>
            <div class="muted-sub">${st.hostListening ? "MediaProjection 就绪" : "已关闭"}</div>
          </div>
          <button type="button" class="card col" style="gap:6px;text-align:left;cursor:pointer" data-action="v1-mob-tab" data-val="agents">
            <div class="row-between"><span style="font-size:12.5px;font-weight:600">${ic("robot", "sm")} Agent</span><span class="pill-xs ${pending.length ? "warn" : "ai"}">${pending.length ? pending.length + " 审" : "3 活跃"}</span></div>
            <div class="muted-sub">跨端 A2A 协同流</div>
          </button>
        </div>
      `;
    }

    const mobTabs = [
      { id: "home", icon: "grid", label: "设备" },
      { id: "workspace", icon: "terminal", label: "隧道" },
      { id: "agents", icon: "robot", label: "Agent" },
      { id: "settings", icon: "settings", label: "设置" },
    ];

    return `
      <div class="phone-frame" data-edition="v1">
        <div class="phone-screen">
          ${AP.renderPhoneStatus()}
          <div class="phone-body">${body}</div>
          ${
            v1.mobScene === "remote"
              ? ""
              : `<nav aria-label="V1 移动胶囊导航" style="margin:0 12px 6px;padding:6px 8px;border-radius:999px;background:var(--surface);backdrop-filter:blur(20px);border:1px solid var(--border);display:grid;grid-template-columns:repeat(4,1fr);gap:4px">
                  ${mobTabs
                    .map(
                      (t) => `
                        <button type="button" class="btn ghost" style="height:40px;flex-direction:column;gap:2px;border-radius:999px;font-size:10.5px;background:${v1.mobTab === t.id ? "var(--ad-accent-soft)" : "transparent"};color:${v1.mobTab === t.id ? "var(--accent-cyan)" : "var(--muted)"}" data-action="v1-mob-tab" data-val="${t.id}">
                          ${ic(t.icon, "dock")}<span>${t.label}</span>
                        </button>
                      `,
                    )
                    .join("")}
                </nav>`
          }
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("v1")}
        </div>
      </div>
    `;
  }

  AP.renderV1 = { pc: renderV1Pc, mobile: renderV1Mobile };
})();
