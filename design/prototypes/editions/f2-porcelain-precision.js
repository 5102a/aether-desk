/* F2 · Porcelain Precision Studio（低干扰极简器物心智 · 静谧专注版）
 * Mental Model: "界面要干净克制：我只想清晰区分连别人和被连接；设备详情按需展开；进远控就彻底忘掉远控软件本身。"
 * PC (Default Porcelain Light, full Dark support):
 *   - Top 36px clean chrome with centered global search + right toggle button for collapsible Inspector
 *   - Left 192px quiet text sidebar (工作台 / 节点拓扑 / Agent 协作 / 设置 + clean bottom Host toggle)
 *   - Center generous-whitespace editorial preview card + grouped online/standby device rows
 *   - Right collapsible 244px 3-Tab Inspector (覆写 / 遥测 / Agent)
 *   - On Connect -> 100% app-wide immersive remote, one-click collapse into minimal floating top dot (99% canvas)
 * Mobile:
 *   - Ultra-calm 3-Tab bottom bar (工作台 / Agent / 原生设置)
 *   - Top-right "会话舱 (2)" badge capsule opens running session stack sheet
 *   - Symmetric "连接对方 / 本机被控" segmented control + preview card + native hairline list
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderF2Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const f2 = st.f2;
    const host = AP.getSelectedHost();
    const hasOv = AP.hasOverrides(host);
    const pending = st.approvals.filter((a) => a.status === "pending");

    if (f2.pcRemote) {
      return AP.renderPcImmersiveRemote({
        edition: "f2",
        backLabel: "返回",
        exitAction: "f2-pc-remote",
        allowHostTabs: false,
      });
    }

    const chromeCenter = `
      <button type="button" class="btn btn-sm ghost" style="height:24px;width:min(340px,100%);justify-content:space-between;padding:0 10px;border:1px solid var(--ed-border);background:var(--ed-surface)" data-action="open-dialog" data-dialog="command">
        <span class="row" style="gap:6px">${ic("search", "xs")}<span style="color:var(--muted);font-size:11.5px">搜索设备或命令</span></span>
        <span class="mono" style="font-size:10px;color:var(--muted)">Ctrl+K</span>
      </button>
    `;

    const chromeRight = `
      <button type="button" class="btn btn-sm ${f2.inspectorOpen ? "active-seg" : "ghost"}" style="height:24px;padding:0 8px;font-size:11px" data-action="f2-toggle-inspector" title="展开或收起右侧设备配置栏">
        ${ic("sidebar", "xs")}${f2.inspectorOpen ? "收起配置" : "展开配置"}
      </button>
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="扫码配对">${ic("qr", "sm")}</button>
    `;

    let mainBody = "";
    if (f2.pcTab === "topology") {
      mainBody = `
        <div class="col" style="gap:14px;flex:1">
          <div class="row-between">
            <div><h2 class="page-h1">节点路由拓扑</h2><div class="muted-sub">清晰检视每台受信任设备之间的 E2EE P2P 连接与 Agent 归属</div></div>
            <button type="button" class="btn btn-md primary" data-action="f2-pc-remote" data-val="true">${ic("play", "sm")}沉浸远控</button>
          </div>
          ${AP.renderPcTopologyGraph({ minHeight: 400 })}
        </div>
      `;
    } else if (f2.pcTab === "agents") {
      mainBody = `
        <div class="col" style="gap:16px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div><h2 class="page-h1">Agent 协作</h2><div class="muted-sub">静谧低打扰：仅在高危操作需人工确认时突出提示</div></div>
            <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("sparkle", "sm")}新任务</button>
          </div>
          ${
            pending[0]
              ? `<div class="hitl-card">
                  <div class="row-between"><span style="font-weight:600">${pending[0].agent} · ${pending[0].tool}</span><span class="pill-xs warn">待人工签字</span></div>
                  <div style="font-size:12px;color:var(--fg-2)">${pending[0].summary}</div>
                  <div class="row" style="justify-content:flex-end">
                    <button type="button" class="btn btn-sm" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                    <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">确认放行</button>
                  </div>
                </div>`
              : `<div class="card"><span class="muted-sub">当前无待确认高危请求。</span></div>`
          }
          <div class="card" style="padding:0;overflow:hidden">
            ${st.agentMessages
              .map(
                (m, i) => `
                  <div style="padding:13px 16px;${i > 0 ? "border-top:1px solid var(--border-soft);" : ""}">
                    <div class="row-between"><span style="font-weight:600;font-size:12.5px">${m.from}</span><span class="mono muted-sub" style="font-size:10.5px">${m.time}</span></div>
                    <div style="font-size:12px;color:var(--fg-2);margin-top:4px">${m.text}</div>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    } else if (f2.pcTab === "settings") {
      mainBody = `
        <div class="col" style="gap:14px;flex:1;overflow-y:auto">
          <div><h2 class="page-h1">偏好与角色隔离</h2><div class="muted-sub">控制端 / 被控端 / 应用 / 诊断清晰分区</div></div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      const online = st.hosts.filter((h) => h.online);
      const offline = st.hosts.filter((h) => !h.online);
      mainBody = `
        <div class="col" style="gap:16px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div><h2 class="page-h1">工作台</h2><div class="muted-sub">整洁聚焦 · 选中设备后在右侧按需审阅「覆写 · 遥测 · Agent」</div></div>
            <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="pair">${ic("plus", "sm")}添加设备</button>
          </div>

          <!-- Editorial Unconnected Preview Card -->
          <div class="card hero col" style="gap:12px">
            <div class="row-between">
              <div>
                <div style="font-size:15px;font-weight:600">${host.label}</div>
                <div class="muted-sub">${host.os} · ${host.pathMode} · <span class="mono">${host.rttMs ?? "--"} ms</span></div>
              </div>
              <span class="pill-xs ${hasOv ? "accent" : "neutral"}">${hasOv ? "单机覆写" : "沿用被控默认"}</span>
            </div>

            <div class="surface-always-dark" style="height:142px;border-radius:11px;padding:12px;display:flex;flex-direction:column;justify-content:space-between;background:linear-gradient(140deg,#0E182B,#192E4E)">
              <div class="row-between">
                <span class="mono" style="font-size:11px;color:#93C5FD">${ic("eye", "xs")} 画面预览 · ${host.displays[st.activeDisplay] || host.displays[0]}</span>
                <span class="mono" style="font-size:11px;color:#34D399">${host.fps} fps · ${host.codec}</span>
              </div>
              <div class="row-between">
                <span style="font-size:11px;color:rgba(244,247,252,0.78)">进入远控后自动全屏隐藏侧栏与配置面板，支持极简微点返回</span>
                <button type="button" class="btn btn-md primary" data-action="f2-pc-remote" data-val="true">${ic("play", "sm")}全屏远控</button>
              </div>
            </div>
          </div>

          <!-- Grouped Hairline Online & Standby Lists -->
          <div class="col" style="gap:6px">
            <span class="muted-sub" style="font-weight:500;padding-inline:4px">在线可连接 (${online.length})</span>
            <div class="card" style="padding:0;overflow:hidden">
              ${online
                .map(
                  (h, i) => `
                    <div class="row-between" style="padding:10px 14px;${i > 0 ? "border-top:1px solid var(--border-soft);" : ""}background:${h.id === host.id ? "var(--ed-accent-soft)" : "transparent"}">
                      <button type="button" class="row" style="border:0;background:transparent;cursor:pointer;flex:1;text-align:left;gap:9px" data-action="select-host" data-val="${h.id}">
                        <span class="status-dot online"></span>
                        <div><div style="font-size:12.5px;font-weight:500">${h.label}</div><div class="muted-sub">${h.os} · ${h.agents.length} Agent</div></div>
                      </button>
                      <div class="row" style="gap:8px">
                        <span class="mono muted-sub" style="font-size:11px">${h.rttMs} ms</span>
                        <button type="button" class="btn btn-sm" data-action="f2-pc-connect" data-val="${h.id}">连接</button>
                      </div>
                    </div>
                  `,
                )
                .join("")}
            </div>
          </div>

          ${
            offline.length
              ? `<div class="col" style="gap:6px">
                  <span class="muted-sub" style="font-weight:500;padding-inline:4px">待机设备 (${offline.length})</span>
                  <div class="card" style="padding:10px 14px">
                    ${offline.map((h) => `<div class="row-between"><span class="row" style="gap:8px"><span class="status-dot offline"></span><span style="font-size:12.5px">${h.label}</span></span><span class="muted-sub">待机</span></div>`).join("")}
                  </div>
                </div>`
              : ""
          }
        </div>
      `;
    }

    const nav = [
      { id: "workbench", icon: "house", label: "工作台" },
      { id: "topology", icon: "graph", label: "节点拓扑" },
      { id: "agents", icon: "robot", label: "Agent 协作", count: pending.length },
      { id: "settings", icon: "settings", label: "角色偏好" },
    ];

    return `
      <div class="pc-window" data-edition="f2">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        <div style="display:flex;flex:1;min-height:584px">
          <aside style="width:190px;flex-shrink:0;border-inline-end:1px solid var(--ed-border);padding:14px 10px;display:flex;flex-direction:column;justify-content:space-between;background:var(--ad-chrome-bg)">
            <div class="col" style="gap:4px">
              ${nav
                .map(
                  (n) => `
                    <button type="button" class="btn btn-md ${f2.pcTab === n.id ? "active-seg" : "ghost"}" style="justify-content:space-between;padding:0 11px" data-action="f2-pc-tab" data-val="${n.id}">
                      <span class="row" style="gap:8px">${ic(n.icon, "md")}${n.label}</span>
                      ${n.count ? `<span class="pill-xs warn">${n.count}</span>` : ""}
                    </button>
                  `,
                )
                .join("")}
            </div>
            <div class="card col" style="gap:7px;padding:10px 11px">
              <div class="row-between"><span style="font-size:12px;font-weight:500">本机被控</span><button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button></div>
              <button type="button" class="btn btn-sm ghost" style="justify-content:flex-start;padding:0;height:20px;font-size:11px" data-action="open-dialog" data-dialog="safety-orb">${ic("shieldCheck", "xs")}46pt 安全浮窗保护中</button>
            </div>
          </aside>
          <main style="flex:1;min-width:0;padding:18px 22px;display:flex;flex-direction:column">${mainBody}</main>
          ${f2.inspectorOpen ? AP.renderPcDeviceInspector({ width: 246, collapsible: true }) : ""}
        </div>
      </div>
    `;
  }

  function renderF2Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const f2 = st.f2;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (f2.mobRemote) {
      body = AP.renderMobileImmersiveRemote("f2-mob-remote");
    } else if (f2.mobTab === "agents") {
      body = AP.renderMobileAgentHub();
    } else if (f2.mobTab === "settings") {
      body = `
        <h2 class="page-h1" style="font-size:20px;margin-top:2px">设置</h2>
        ${AP.renderMobileNativeSettings()}
      `;
    } else {
      body = `
        <div class="row-between" style="margin-top:2px">
          <h2 class="page-h1" style="font-size:20px">工作台</h2>
          <div class="row" style="gap:6px">
            <!-- Running Session Pod Pill Badge (unobtrusive yet 1-tap away) -->
            <button type="button" class="btn btn-sm active-seg" style="border-radius:999px;padding:0 9px" data-action="open-mobile-sheet" data-val="sessions">
              ${ic("stack", "xs")}会话舱 (2)
            </button>
            <button type="button" class="btn btn-sm" style="width:28px;padding:0" data-action="open-dialog" data-dialog="pair" aria-label="扫码配对">${ic("scan", "sm")}</button>
          </div>
        </div>

        <!-- Clean Symmetric Dual Core: Connect Other vs Allow Host -->
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:4px;padding:3px;border-radius:10px;background:var(--surface-warm);border:1px solid var(--border-soft)">
          <button type="button" class="btn btn-sm ${f2.mobRole === "connect" ? "active-seg" : "ghost"}" style="height:32px" data-action="f2-mob-role" data-val="connect">连接对方</button>
          <button type="button" class="btn btn-sm ${f2.mobRole === "host" ? "active-seg" : "ghost"}" style="height:32px" data-action="f2-mob-role" data-val="host">本机被控</button>
        </div>

        ${
          f2.mobRole === "host"
            ? `<div class="card hero col" style="gap:12px">
                <div class="row-between">
                  <div><div style="font-size:14.5px;font-weight:600">允许此设备被连接</div><div class="muted-sub">仅白名单公钥可接入 · 随时一键断开</div></div>
                  <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
                </div>
                <div class="divider"></div>
                <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="open-dialog" data-dialog="pair">${ic("qr", "lg")}展示本机配对二维码</button>
              </div>`
            : `<div class="card hero col" style="gap:10px;padding:14px">
                <div class="row-between">
                  <div><div style="font-size:14px;font-weight:600">${host.label}</div><div class="muted-sub">${host.os} · <span class="mono">${host.rttMs} ms</span></div></div>
                  <span class="status-dot online"></span>
                </div>
                <div class="surface-always-dark" style="height:98px;border-radius:10px;padding:10px;display:flex;flex-direction:column;justify-content:space-between;background:linear-gradient(140deg,#0E182B,#192E4E)">
                  <span class="mono" style="font-size:10.5px;color:#93C5FD">${host.displays[0]}</span>
                  <span class="mono" style="font-size:10.5px;color:#34D399">实时画面预览 · ${host.codec}</span>
                </div>
                <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="f2-mob-connect" data-val="${host.id}">${ic("play", "lg")}进入全屏远控</button>
              </div>

              <div class="mob-set-group">
                ${st.hosts
                  .map(
                    (h) => `
                      <div class="mob-set-row" style="min-height:46px;padding:8px 12px">
                        <button type="button" class="row" style="border:0;background:transparent;cursor:pointer;flex:1;min-width:0;text-align:left;gap:8px" data-action="select-host" data-val="${h.id}">
                          <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                          <span style="font-size:13px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label}</span>
                        </button>
                        <button type="button" class="btn btn-sm" style="height:28px" data-action="f2-mob-connect" data-val="${h.id}">连接</button>
                      </div>
                    `,
                  )
                  .join("")}
              </div>

              <!-- Converged low-frequency tools entry -->
              <button type="button" class="mob-set-group mob-set-row" style="min-height:44px" data-action="open-mobile-sheet" data-val="more-tools">
                <span class="mob-set-icon">${ic("terminal", "sm")}</span>
                <span class="mob-set-text"><span class="mob-set-title">更多工具</span><span class="mob-set-sub">PTY 终端 · 端口转发 · 远程文件</span></span>
                <span class="mob-set-right">${ic("caretRight", "sm")}</span>
              </button>`
        }
      `;
    }

    const tabs = [
      { id: "workbench", icon: "house", label: "工作台" },
      { id: "agents", icon: "robot", label: "Agent", dot: pending.length > 0 },
      { id: "settings", icon: "settings", label: "设置" },
    ];

    return `
      <div class="phone-frame" data-edition="f2">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("F2")}
          <div class="phone-body" style="gap:11px">${body}</div>
          ${
            f2.mobRemote
              ? ""
              : `<nav aria-label="F2 极简三栏底栏" style="border-top:1px solid var(--ed-border);background:var(--ad-chrome-bg);padding:6px 10px 2px;display:grid;grid-template-columns:repeat(3,1fr)">
                  ${tabs
                    .map(
                      (t) => `
                        <button type="button" class="btn ghost" style="position:relative;height:42px;flex-direction:column;gap:2px;font-size:10.5px;color:${f2.mobTab === t.id ? "var(--ed-accent)" : "var(--muted)"}" data-action="f2-mob-tab" data-val="${t.id}">
                          ${ic(t.icon, "dock")}<span>${t.label}</span>
                          ${t.dot ? `<span style="position:absolute;top:5px;right:28px;width:6px;height:6px;border-radius:50%;background:var(--warn)"></span>` : ""}
                        </button>
                      `,
                    )
                    .join("")}
                </nav>`
          }
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("f2")}
        </div>
      </div>
    `;
  }

  AP.renderF2 = { pc: renderF2Pc, mobile: renderF2Mobile };
})();
