/* F3 · Mesh Topology Command（全局多机 AI 协控心智 · 拓扑主控进阶版）
 * Mental Model: "我同时管多台设备和多个 Agent，我想首屏直接纵览整张路由拓扑，点节点联动画面预览与三项配置，一键全屏接管且顶栏可切屏+切主机！"
 * PC:
 *   - No permanent left sidebar -> 100% horizontal space for Topology + Preview + Right 3-Tab Inspector!
 *   - Top 36px chrome: Centered Ctrl+K global command search + Compact 4-View Segment (拓扑与预览 / 设备列表 / Agent / 设置)
 *   - Default View: Top-Left Interactive Routing Topology Graph + Bottom-Left Selected Node Live Preview Bar & Instant Remote CTA + Right 268px 3-Tab Inspector
 *   - On Connect -> 100% app-wide immersive remote with BOTH Screen Tabs AND Multi-Host Quick Switch in the top chrome!
 * Mobile:
 *   - Top Physical Symmetric Dual Action Cards (连接远端 vs 允许本机被控 — 0 extra tap to switch!)
 *   - Horizontal Swipeable Live Preview Node Cards + Clean All-Nodes List
 *   - 4-Tab Bottom Bar: 总览 / Agent / 会话舱 / 原生设置
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderF3Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const f3 = st.f3;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    if (f3.pcRemote) {
      return AP.renderPcImmersiveRemote({
        edition: "f3",
        backLabel: "返回拓扑",
        exitAction: "f3-pc-remote",
        allowHostTabs: true,
      });
    }

    const chromeLeft = `
      <div class="row" style="gap:3px;margin-inline-start:6px">
        ${[
          ["topology", "graph", "拓扑"],
          ["devices", "grid", "设备"],
          ["agents", "robot", pending.length ? `Agent(${pending.length})` : "Agent"],
          ["settings", "settings", "设置"],
        ]
          .map(
            ([id, icon, lbl]) =>
              `<button type="button" class="btn btn-sm ${f3.pcTab === id ? "active-seg" : "ghost"}" style="height:24px;padding:0 8px;font-size:11.5px" data-action="f3-pc-tab" data-val="${id}">${ic(icon, "xs")}${lbl}</button>`,
          )
          .join("")}
      </div>
    `;

    const chromeCenter = `
      <button type="button" class="btn btn-sm ghost" style="height:24px;width:min(320px,100%);justify-content:space-between;padding:0 9px;border:1px solid var(--ed-border);background:var(--ed-surface)" data-action="open-dialog" data-dialog="command">
        <span class="row" style="gap:6px">${ic("command", "xs")}<span style="color:var(--muted);font-size:11px">全局搜索节点、命令或 Agent...</span></span>
        <span class="mono" style="font-size:10px;color:var(--muted)">Ctrl+K</span>
      </button>
    `;

    const chromeRight = `
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="扫码加入网络">${ic("qr", "sm")}</button>
    `;

    let leftMain = "";
    if (f3.pcTab === "devices") {
      leftMain = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div><h2 class="page-h1">全部互联节点</h2><div class="muted-sub">点击节点在右侧三项 Inspector 查看覆写、遥测与 Agent，点击直连全屏接管</div></div>
            <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="pair">${ic("plus", "sm")}加入新节点</button>
          </div>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
            ${st.hosts
              .map(
                (h) => `
                  <div class="card col" style="gap:10px;border-color:${h.id === host.id ? "var(--ed-accent)" : "var(--ed-border)"}">
                    <div class="row-between">
                      <button type="button" class="row" style="border:0;background:transparent;cursor:pointer;gap:7px;text-align:left" data-action="select-host" data-val="${h.id}">
                        <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                        <span style="font-size:13px;font-weight:600">${h.label}</span>
                      </button>
                      <span class="mono" style="font-size:11px;color:${h.online ? "var(--success)" : "var(--meta)"}">${h.online ? h.rttMs + "ms" : "待机"}</span>
                    </div>
                    <div class="mono muted-sub" style="font-size:10.5px">${h.os} · ${h.agents.join(" / ")}</div>
                    <button type="button" class="btn btn-md primary" style="width:100%" data-action="f3-pc-connect" data-val="${h.id}">${ic("monitor", "sm")}沉浸远控</button>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    } else if (f3.pcTab === "agents") {
      leftMain = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div><h2 class="page-h1">多机 Agent 编排与零信任审批</h2><div class="muted-sub">跨公网 / 局域网协同所有在线节点的 Codex / Claude / Antigravity</div></div>
            <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("send", "sm")}广播任务</button>
          </div>
          ${pending
            .map(
              (ap) => `
                <div class="hitl-card ${ap.risk === "critical" ? "critical" : ""}">
                  <div class="row-between"><span class="pill-xs ${ap.risk === "critical" ? "danger" : "warn"}">${ap.risk.toUpperCase()} · ${ap.tool}</span><span style="font-size:12px;font-weight:600">${ap.agent} @ ${ap.hostLabel.split(" ")[0]}</span></div>
                  <div style="font-size:12px;color:var(--fg-2)">${ap.summary}</div>
                  <div class="mono" style="font-size:10.5px;padding:6px 8px;border-radius:8px;background:rgba(0,0,0,0.2)">${ap.command}</div>
                  <div class="row" style="justify-content:flex-end">
                    <button type="button" class="btn btn-sm danger-soft" data-action="resolve-approval" data-id="${ap.id}" data-decision="rejected">拒绝</button>
                    <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${ap.id}" data-decision="approved">放行一次</button>
                  </div>
                </div>
              `,
            )
            .join("")}
          ${st.agentMessages.map((m) => `<div class="card"><div style="font-weight:600;font-size:12.5px">${m.from}</div><div style="font-size:12px;color:var(--fg-2);margin-top:4px">${m.text}</div></div>`).join("")}
        </div>
      `;
    } else if (f3.pcTab === "settings") {
      leftMain = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <h2 class="page-h1">零信任网关与角色设置</h2>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      // Default Topology-First + Live Preview Dock below
      leftMain = `
        <div class="col" style="gap:12px;flex:1">
          <div class="row-between">
            <div>
              <h2 class="page-h1">万物互联路由拓扑</h2>
              <div class="muted-sub">点选任意节点 → 下方即时画面预览 + 右侧「覆写 / 遥测 / Agent」联动，一键全屏接管</div>
            </div>
            <div class="row" style="gap:6px">
              <span class="pill-xs ${st.hostListening ? "success" : "warn"}">${ic("broadcast", "xs")}本机被控${st.hostListening ? "开启" : "已停"}</span>
              <button type="button" class="btn btn-sm" data-action="toggle-host">${st.hostListening ? "停用被控" : "开启被控"}</button>
            </div>
          </div>

          ${AP.renderPcTopologyGraph({ minHeight: 320 })}

          <!-- Bottom Live Preview Dock for Selected Topology Node -->
          <div class="card hero" style="display:grid;grid-template-columns:220px minmax(0,1fr);gap:14px;padding:12px 14px;align-items:center">
            <div class="surface-always-dark" style="height:112px;border-radius:10px;padding:9px 10px;display:flex;flex-direction:column;justify-content:space-between;background:radial-gradient(circle at 74% 22%, rgba(56,189,248,0.28), transparent 48%), linear-gradient(140deg,#0B162B,#172E52)">
              <span class="mono" style="font-size:10px;color:#93C5FD">${ic("eye", "xs")} 未连接实时预览</span>
              <span class="mono" style="font-size:10px;color:#34D399">${host.codec} · ${host.fps}fps · ${host.rttMs ?? "--"}ms</span>
            </div>
            <div class="col" style="gap:8px;min-width:0">
              <div class="row-between">
                <div style="min-width:0">
                  <div style="font-size:14.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${host.label}</div>
                  <div class="mono muted-sub" style="font-size:11px">${host.os} · ${host.displays.length} 屏 · Agents: ${host.agents.join(", ")}</div>
                </div>
              </div>
              <div class="row">
                <button type="button" class="btn btn-md primary" style="flex:1" data-action="f3-pc-remote" data-val="true">${ic("monitor", "sm")}全屏沉浸远控（支持顶栏切屏/切机）</button>
                <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="safety-orb" title="演示被控安全小浮窗">${ic("shieldCheck", "sm")}</button>
              </div>
            </div>
          </div>
        </div>
      `;
    }

    return `
      <div class="pc-window" data-edition="f3">
        ${AP.renderPcChrome({ left: chromeLeft, center: chromeCenter, right: chromeRight })}
        <div style="display:flex;flex:1;min-height:584px">
          <main style="flex:1;min-width:0;padding:14px;display:flex;flex-direction:column">${leftMain}</main>
          ${AP.renderPcDeviceInspector({ width: 268 })}
        </div>
      </div>
    `;
  }

  function renderF3Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const f3 = st.f3;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (f3.mobRemote) {
      body = AP.renderMobileImmersiveRemote("f3-mob-remote");
    } else if (f3.mobTab === "agents") {
      body = AP.renderMobileAgentHub();
    } else if (f3.mobTab === "sessions") {
      body = AP.renderMobileSessionPods("f3-mob-connect");
    } else if (f3.mobTab === "settings") {
      body = AP.renderMobileNativeSettings();
    } else {
      // Physical Symmetric Dual Action Cards on top + Horizontal Live Preview Carousel + All Nodes
      body = `
        <div class="row-between">
          <div class="row" style="gap:7px">${AP.brandLogo(22)}<span style="font-size:15.5px;font-weight:600">Aether Mesh</span></div>
          <div class="row" style="gap:4px">
            <button type="button" class="btn btn-sm ghost" style="padding:0 7px" data-action="open-mobile-sheet" data-val="more-tools" title="更多高级工具">${ic("dots", "md")}</button>
            <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("scan", "sm")}扫码</button>
          </div>
        </div>

        <!-- Physical Symmetric Dual Cards: Connect Other vs Allow Host (Zero Toggle Friction) -->
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          <button type="button" class="card col" style="text-align:left;cursor:pointer;gap:6px;padding:12px;border-color:var(--ed-accent-border);background:var(--ed-accent-soft)" data-action="f3-mob-connect" data-val="${host.id}">
            <div class="row-between">${ic("plugCharging", "card")}<span class="pill-xs accent">3 在线</span></div>
            <div style="font-size:13.5px;font-weight:600">连接远端</div>
            <div class="muted-sub">直连 ${host.label.split(" ")[0]}</div>
          </button>

          <div class="card col" style="gap:6px;padding:12px">
            <div class="row-between">${ic("broadcast", "card")}<button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button></div>
            <div style="font-size:13.5px;font-weight:600">本机被控</div>
            <div class="muted-sub">${st.hostListening ? "监听中 · 46pt 保护" : "已停用被控"}</div>
          </div>
        </div>

        <!-- Horizontal Swipeable Live Preview Node Cards -->
        <div class="col" style="gap:6px">
          <div class="row-between" style="padding-inline:2px"><span class="mob-set-group-lbl" style="padding:0">在线画面预览（左右滑动切换）</span><span class="mono muted-sub" style="font-size:10px">Zero-Copy</span></div>
          <div class="scroll-x" style="padding-bottom:2px">
            ${st.hosts
              .filter((h) => h.online)
              .map(
                (h) => `
                  <div class="card col" style="flex:none;width:236px;gap:8px;padding:11px;border-color:${h.id === host.id ? "var(--ed-accent)" : "var(--ed-border)"}">
                    <div class="row-between">
                      <span style="font-size:12.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label.split(" ")[0]}</span>
                      <span class="mono" style="font-size:10.5px;color:var(--success)">${h.rttMs}ms</span>
                    </div>
                    <div class="surface-always-dark" style="height:82px;border-radius:9px;padding:8px;display:flex;flex-direction:column;justify-content:space-between;background:linear-gradient(135deg,#0B162B,#182F54)">
                      <span class="mono" style="font-size:9.5px;color:#93C5FD">${h.displays[0]}</span>
                      <span class="mono" style="font-size:9.5px;color:#A5B4FC">${h.agents.join(" · ")}</span>
                    </div>
                    <button type="button" class="btn btn-sm primary" style="height:34px;width:100%" data-action="f3-mob-connect" data-val="${h.id}">${ic("monitor", "xs")}立即远控</button>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>

        <!-- Compact All Connectable Nodes -->
        <div class="col" style="gap:6px">
          <span class="mob-set-group-lbl">全部节点列表</span>
          <div class="mob-set-group">
            ${st.hosts
              .map(
                (h) => `
                  <div class="mob-set-row" style="min-height:44px;padding:7px 11px">
                    <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                    <span class="mob-set-text"><span class="mob-set-title" style="font-size:12.5px">${h.label}</span><span class="mob-set-sub">${h.os}</span></span>
                    <button type="button" class="btn btn-sm" style="height:28px" data-action="f3-mob-connect" data-val="${h.id}">连接</button>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    }

    const tabs = [
      { id: "home", icon: "graph", label: "总览" },
      { id: "agents", icon: "robot", label: "Agent", dot: pending.length > 0 },
      { id: "sessions", icon: "stack", label: "会话舱" },
      { id: "settings", icon: "settings", label: "设置" },
    ];

    return `
      <div class="phone-frame" data-edition="f3">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("F3")}
          <div class="phone-body">${body}</div>
          ${
            f3.mobRemote
              ? ""
              : `<nav aria-label="F3 移动导航栏" style="border-top:1px solid var(--ed-border);background:var(--ad-chrome-bg);padding:6px 8px 2px;display:grid;grid-template-columns:repeat(4,1fr)">
                  ${tabs
                    .map(
                      (t) => `
                        <button type="button" class="btn ghost" style="position:relative;height:42px;flex-direction:column;gap:2px;font-size:10.5px;color:${f3.mobTab === t.id ? "var(--ed-accent)" : "var(--muted)"}" data-action="f3-mob-tab" data-val="${t.id}">
                          ${ic(t.icon, "dock")}<span>${t.label}</span>
                          ${t.dot ? `<span style="position:absolute;top:5px;right:18px;width:6px;height:6px;border-radius:50%;background:var(--warn)"></span>` : ""}
                        </button>
                      `,
                    )
                    .join("")}
                </nav>`
          }
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("f3")}
        </div>
      </div>
    `;
  }

  AP.renderF3 = { pc: renderF3Pc, mobile: renderF3Mobile };
})();
