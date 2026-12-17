/* V5 · Multi-Session Spatial Tabs (空间多会话舱 · 并发重度操控版)
 * PC: Chrome/Arc-style Multi-Session Tabs merged into 36px frameless chrome + 44px slim rail + One-Click Split View
 * Mobile: Stacked Live Session Card Switcher + Bottom Floating Capsule Address/Session Switcher Bar (1-handed swipe/tap)
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderV5Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const v5 = st.v5;
    const macHost = st.hosts[0];
    const labHost = st.hosts[1];
    const effMac = AP.getEffectiveSettings(macHost);
    const pending = st.approvals.filter((a) => a.status === "pending");

    const sessionTabs = [
      { id: "overview", icon: "grid", label: "总览" },
      { id: "sess-mac", icon: "monitor", label: "MacBook · 屏1", dot: "online" },
      { id: "sess-4090-pty", icon: "terminal", label: "Lab-4090 PTY", dot: "online" },
      { id: "sess-a2a", icon: "robot", label: "A2A 集群", dot: pending.length ? "warn" : "online" },
    ];

    const chromeCenter = `
      <div class="row" style="gap:3px;overflow-x:auto;justify-content:flex-start;width:100%">
        ${sessionTabs
          .map(
            (t) => `
              <button type="button" data-action="v5-tab" data-val="${t.id}"
                style="height:28px;padding:0 10px;border-radius:8px 8px 0 0;margin-top:8px;border:1px solid ${v5.activeSessionTab === t.id ? "var(--ed-border)" : "transparent"};border-bottom:0;background:${v5.activeSessionTab === t.id ? "var(--bg)" : "transparent"};color:${v5.activeSessionTab === t.id ? "var(--fg)" : "var(--muted)"};font-size:11.5px;font-weight:500;display:inline-flex;align-items:center;gap:6px;cursor:pointer;white-space:nowrap">
                ${t.dot ? `<span class="status-dot ${t.dot}"></span>` : ""}
                ${ic(t.icon, "xs")}
                <span>${t.label}</span>
              </button>
            `,
          )
          .join("")}
        <button type="button" class="btn btn-sm ghost" style="height:24px;padding:0 6px;margin-top:4px" data-action="open-dialog" data-dialog="pair" title="新建会话 / 扫码添加设备">${ic("plus", "xs")}</button>
      </div>
    `;

    const chromeRight = `
      <button type="button" class="btn btn-sm ${v5.splitMode ? "active-seg" : "ghost"}" style="height:24px;font-size:11px" data-action="v5-toggle-split" title="一键开关并排分屏协作">
        ${ic("split", "xs")}${v5.splitMode ? "分屏开" : "单屏"}
      </button>
    `;

    let stageBody = "";
    if (v5.activeSessionTab === "settings") {
      stageBody = `
        <div class="col" style="padding:16px;gap:12px;flex:1;overflow-y:auto">
          <h2 class="page-h1">会话舱全局与角色设置</h2>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else if (v5.activeSessionTab === "overview") {
      stageBody = `
        <div class="col" style="padding:14px;gap:12px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div>
              <h2 class="page-h1">并发会话总览舱</h2>
              <div class="muted-sub">同时挂起多台远控桌面、PTY 终端与 A2A 任务，每个会话标签独立持有单机覆写配置</div>
            </div>
            <button type="button" class="btn btn-md primary" data-action="v5-tab" data-val="sess-mac">${ic("split", "sm")}回到并排工作舱</button>
          </div>
          <div style="display:grid;grid-template-columns:repeat(2,1fr);gap:12px">
            ${st.hosts
              .map(
                (h) => `
                  <div class="card col" style="gap:10px">
                    <div class="row-between">
                      <span class="row"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-weight:600">${h.label}</span></span>
                      <span class="pill-xs mono ${AP.hasOverrides(h) ? "accent" : "neutral"}">${AP.hasOverrides(h) ? "独立标签覆写" : "被控默认"}</span>
                    </div>
                    <div class="mono muted-sub" style="font-size:11px">${h.os} · ${h.pathMode} · ${h.rttMs ?? "--"} ms · Agents: ${h.agents.join(", ")}</div>
                    <div class="row">
                      <button type="button" class="btn btn-sm primary" style="flex:1" data-action="v5-open-host" data-val="${h.id}">${ic("tabs", "xs")}在新会话标签打开</button>
                      <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}</button>
                    </div>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    } else if (v5.activeSessionTab === "sess-4090-pty") {
      stageBody = `
        <div class="col" style="padding:12px;gap:10px;flex:1">
          <div class="row-between">
            <span class="mono" style="font-size:12px;font-weight:600">${ic("terminal", "sm")} 会话 #2 · ${labHost.label} (无画面高速通道)</span>
            <div class="row">
              <button type="button" class="btn btn-sm" data-action="run-pty-cmd">${ic("play", "xs")}运行状态检测</button>
              <button type="button" class="btn btn-sm primary" data-action="v5-tab" data-val="sess-mac">${ic("split", "xs")}与 MacBook 分屏</button>
            </div>
          </div>
          <div style="display:grid;grid-template-columns:1.35fr 0.65fr;gap:10px;flex:1">
            <div class="card surface-always-dark mono col" style="gap:6px;font-size:11px">
              ${st.ptyLines.map((l) => `<div><span style="color:#64748B">${l.ts}</span> ${l.text}</div>`).join("")}
            </div>
            <div class="card col" style="gap:8px">
              <div style="font-weight:600;font-size:12.5px">已挂起端口与文件</div>
              ${st.portForwards.map((p) => `<div class="row-between" style="font-size:11px"><span>${p.name}</span><span class="mono muted-sub">${p.local.split(":")[1]}→</span></div>`).join("")}
              <div class="divider"></div>
              ${st.files.map((f) => `<div class="row-between" style="font-size:11px"><span>${f.name}</span><span class="mono muted-sub">${f.size}</span></div>`).join("")}
            </div>
          </div>
        </div>
      `;
    } else if (v5.activeSessionTab === "sess-a2a") {
      stageBody = `
        <div class="col" style="padding:14px;gap:12px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div><h2 class="page-h1">会话 #3 · A2A 多机集群任务舱</h2><div class="muted-sub">并行追踪跨机 Agent 执行流与高危工具零信任签字</div></div>
            <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("sparkle", "sm")}并发派发</button>
          </div>
          ${
            pending[0]
              ? `<div class="hitl-card ${pending[0].risk === "critical" ? "critical" : ""}">
                  <div class="row-between"><span class="pill-xs warn">${pending[0].agent} · ${pending[0].tool}</span><span class="mono muted-sub">${pending[0].hostLabel}</span></div>
                  <div style="font-size:12px">${pending[0].summary}</div>
                  <div class="row" style="justify-content:flex-end">
                    <button type="button" class="btn btn-sm danger-soft" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                    <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">允许一次</button>
                  </div>
                </div>`
              : ""
          }
          ${st.agentMessages.map((m) => `<div class="card"><div style="font-weight:600;font-size:12.5px">${m.from}</div><div style="font-size:12px;color:var(--fg-2);margin-top:4px">${m.text}</div></div>`).join("")}
        </div>
      `;
    } else {
      // Active Remote Session Tab — Optional Split View (Remote Canvas Left + Live Agent/PTY Right)
      stageBody = `
        <div style="display:grid;grid-template-columns:${v5.splitMode ? "1.35fr 0.65fr" : "1fr"};gap:10px;padding:10px;flex:1;min-height:0">
          <!-- Left Pane: Remote Session with Per-Tab Independent Overrides -->
          <div class="remote-stage" style="min-height:520px">
            <div class="row-between" style="padding:7px 10px;background:rgba(9,16,29,0.82);border-bottom:1px solid rgba(255,255,255,0.1)">
              <div class="row" style="gap:6px">
                ${macHost.displays
                  .map(
                    (d, idx) =>
                      `<button type="button" class="btn btn-sm ${st.activeDisplay === idx ? "active-seg" : "ghost"}" style="height:22px;font-size:11px;color:#F4F7FC" data-action="set-display" data-val="${idx}">${d.split("·")[0]}</button>`,
                  )
                  .join("")}
                <span class="pill-xs ${effMac.privacy ? "warn" : "success"}">${effMac.privacy ? "防窥开启" : "防窥关"}</span>
              </div>
              <div class="row" style="gap:5px">
                <button type="button" class="btn btn-sm ghost" style="height:22px;color:#F4F7FC" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}标签覆写</button>
                <button type="button" class="btn btn-sm ghost" style="height:22px;color:#FBBF24" data-action="v5-toggle-split">${ic("split", "xs")}${v5.splitMode ? "收起副屏" : "展开分屏"}</button>
              </div>
            </div>
            <div style="flex:1;padding:16px;display:flex;flex-direction:column;justify-content:center;gap:8px">
              <div style="font-size:13.5px;font-weight:600;color:#F4F7FC">${ic("monitor", "sm")} ${macHost.label} · 独立会话标签</div>
              <div style="font-size:11.5px;color:#CBD5E1;max-width:440px">
                此标签独立持有 <span class="mono" style="color:#38BDF8">PerHostViewerOverrides</span>（画质 ${effMac.quality} / 防窥 ${effMac.privacy ? "ON" : "OFF"}），切换到隔壁 Lab-4090 PTY 或 A2A 标签时当前会话后台保持 0 断连热挂起。
              </div>
            </div>
            ${AP.renderSafetyOrb()}
            ${AP.renderTelemetryHud(macHost, v5.splitMode)}
          </div>

          ${
            v5.splitMode
              ? `<div class="col" style="gap:10px;min-width:0">
                  <div class="card col" style="gap:8px">
                    <div class="row-between">
                      <span style="font-size:12.5px;font-weight:600">${ic("robot", "sm")} 伴随副屏 · Agent 审批</span>
                      <span class="pill-xs ${pending.length ? "warn" : "success"}">${pending.length} 待审</span>
                    </div>
                    ${
                      pending[0]
                        ? `<div style="font-size:11.5px;color:var(--fg-2)">${pending[0].summary}</div>
                           <div class="row">
                             <button type="button" class="btn btn-sm danger-soft" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                             <button type="button" class="btn btn-sm primary" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">放行</button>
                           </div>`
                        : `<div class="muted-sub">全部审批已完成</div>`
                    }
                  </div>
                  <div class="card surface-always-dark col mono" style="flex:1;gap:5px;font-size:10.5px">
                    <div class="row-between">
                      <span style="color:#F59E0B">${ic("terminal", "xs")} Lab-4090 PTY 副屏</span>
                      <button type="button" class="btn btn-sm ghost" style="height:20px;color:#CBD5E1" data-action="run-pty-cmd">${ic("play", "xs")}</button>
                    </div>
                    ${st.ptyLines.map((l) => `<div>${l.text}</div>`).join("")}
                  </div>
                </div>`
              : ""
          }
        </div>
      `;
    }

    return `
      <div class="pc-window" data-edition="v5">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        <div style="display:flex;flex:1;min-height:576px">
          <!-- 44px Ultra-Slim Space Rail -->
          <nav aria-label="V5 极细空间条" style="width:44px;border-inline-end:1px solid var(--ed-border);background:var(--ad-chrome-bg);padding:10px 0;display:flex;flex-direction:column;align-items:center;justify-content:space-between;flex-shrink:0">
            <div class="col" style="align-items:center;gap:6px">
              <button type="button" class="btn btn-sm ${v5.activeSessionTab === "overview" ? "active-seg" : "ghost"}" style="width:32px;height:32px;padding:0" data-action="v5-tab" data-val="overview" title="会话总览">${ic("grid", "md")}</button>
              <button type="button" class="btn btn-sm ${v5.activeSessionTab === "sess-mac" ? "active-seg" : "ghost"}" style="width:32px;height:32px;padding:0" data-action="v5-tab" data-val="sess-mac" title="MacBook 远控舱">${ic("monitor", "md")}</button>
              <button type="button" class="btn btn-sm ${v5.activeSessionTab === "sess-4090-pty" ? "active-seg" : "ghost"}" style="width:32px;height:32px;padding:0" data-action="v5-tab" data-val="sess-4090-pty" title="Lab-4090 PTY">${ic("terminal", "md")}</button>
              <button type="button" class="btn btn-sm ${v5.activeSessionTab === "sess-a2a" ? "active-seg" : "ghost"}" style="width:32px;height:32px;padding:0" data-action="v5-tab" data-val="sess-a2a" title="A2A 集群">${ic("robot", "md")}</button>
            </div>
            <div class="col" style="align-items:center;gap:6px">
              <button type="button" class="btn btn-sm ghost" style="width:32px;height:32px;padding:0" data-action="open-dialog" data-dialog="safety-orb" title="46pt 被控安全小浮窗">${ic("shieldCheck", "md")}</button>
              <button type="button" class="btn btn-sm ${v5.activeSessionTab === "settings" ? "active-seg" : "ghost"}" style="width:32px;height:32px;padding:0" data-action="v5-tab" data-val="settings" title="角色分层设置">${ic("settings", "md")}</button>
            </div>
          </nav>
          <main style="flex:1;min-width:0;display:flex;flex-direction:column">${stageBody}</main>
        </div>
      </div>
    `;
  }

  function renderV5Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const v5 = st.v5;
    const macHost = st.hosts[0];
    const pending = st.approvals.filter((a) => a.status === "pending");

    const cards = [
      { id: 0, tag: "远控会话 #1", title: "MacBook Pro M4 · 屏1", icon: "monitor", tone: "success" },
      { id: 1, tag: "隧道会话 #2", title: "Lab-4090 PTY & 端口", icon: "terminal", tone: "accent" },
      { id: 2, tag: "Agent 舱 #3", title: "A2A 审批与协同流", icon: "robot", tone: pending.length ? "warn" : "ai" },
      { id: 3, tag: "角色与主机", title: "设备总览 & 角色设置", icon: "settings", tone: "neutral" },
    ];
    const current = cards[v5.mobCardIdx] || cards[0];

    let body = "";
    if (v5.mobStackOpen) {
      // Arc / Safari style Live Session Card Stack Switcher
      body = `
        <div class="row-between">
          <div><div style="font-size:15px;font-weight:600">运行中的会话舱 (${cards.length})</div><div class="muted-sub">点选任意卡片毫秒切换 · 后台会话保持热连接</div></div>
          <button type="button" class="btn btn-sm" data-action="v5-mob-stack" data-val="false">完成</button>
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
          ${cards
            .map(
              (c) => `
                <button type="button" data-action="v5-mob-card" data-val="${c.id}"
                  class="card col" style="text-align:left;cursor:pointer;min-height:132px;justify-content:space-between;border-color:${c.id === v5.mobCardIdx ? "var(--ed-accent)" : "var(--ed-border)"};background:${c.id === v5.mobCardIdx ? "var(--ed-accent-soft)" : "var(--ed-surface)"}">
                  <div class="row-between">
                    <span class="pill-xs ${c.tone}">${ic(c.icon, "xs")}${c.tag}</span>
                  </div>
                  <div>
                    <div style="font-size:12.5px;font-weight:600">${c.title}</div>
                    <div class="muted-sub" style="margin-top:3px">${c.id === v5.mobCardIdx ? "当前活跃会话" : "后台热挂起"}</div>
                  </div>
                </button>
              `,
            )
            .join("")}
        </div>
        <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="open-dialog" data-dialog="pair">${ic("plus", "lg")}扫码新建设备会话</button>
      `;
    } else if (v5.mobCardIdx === 0) {
      body = `
        <div class="remote-stage" style="flex:1;min-height:420px">
          <div class="row-between" style="padding:7px 10px;background:rgba(9,16,29,0.8)">
            <span class="mono" style="font-size:11px;color:#38BDF8">MacBook · ${macHost.rttMs}ms</span>
            <button type="button" class="btn btn-sm ghost" style="height:22px;color:#F4F7FC" data-action="open-mobile-sheet" data-val="control-center">${ic("sliders", "xs")}覆写</button>
          </div>
          <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:16px;text-align:center;font-size:11.5px;color:#CBD5E1">
            单手拇指操作底部胶囊左右箭头，无需退出远控即可秒切到 Lab-4090 PTY 或审批 Agent！
          </div>
          ${AP.renderTelemetryHud(macHost, true)}
        </div>
      `;
    } else if (v5.mobCardIdx === 1) {
      body = `
        <div class="row-between"><span style="font-size:14px;font-weight:600">Lab-4090 无画面 PTY</span><span class="pill-xs success">热挂起</span></div>
        <div class="card surface-always-dark mono col" style="gap:5px;font-size:10.5px;flex:1">
          ${st.ptyLines.map((l) => `<div>${l.text}</div>`).join("")}
        </div>
        <button type="button" class="btn btn-mobile-lg" style="width:100%" data-action="run-pty-cmd">${ic("play", "md")}执行远程健康探针</button>
      `;
    } else if (v5.mobCardIdx === 2) {
      body = `
        <div class="row-between"><span style="font-size:14px;font-weight:600">A2A 集群审批舱</span><span class="pill-xs ${pending.length ? "warn" : "success"}">${pending.length} 待审</span></div>
        ${
          pending[0]
            ? `<div class="hitl-card">
                <div style="font-size:12.5px;font-weight:600">${pending[0].agent} · ${pending[0].tool}</div>
                <div style="font-size:11.5px;color:var(--fg-2)">${pending[0].summary}</div>
                <div class="row">
                  <button type="button" class="btn btn-md danger-soft" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                  <button type="button" class="btn btn-md primary" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">放行</button>
                </div>
              </div>`
            : `<div class="card"><span class="pill-xs success">审批已全部清零</span></div>`
        }
        ${st.agentMessages.map((m) => `<div class="card"><div style="font-size:12px;font-weight:600">${m.from}</div><div style="font-size:11.5px;color:var(--fg-2);margin-top:3px">${m.text}</div></div>`).join("")}
      `;
    } else {
      body = AP.renderRoleSettings(true);
    }

    return `
      <div class="phone-frame" data-edition="v5">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("Tabs")}
          <div class="phone-body">${body}</div>
          <!-- Bottom Floating Capsule Session Switcher Pill (1-Handed Ergonomics) -->
          <div style="margin:0 10px 6px;padding:5px 8px;border-radius:999px;background:var(--ad-chrome-bg);backdrop-filter:blur(20px);border:1px solid var(--ed-border);display:flex;align-items:center;justify-content:space-between;gap:6px">
            <button type="button" class="btn btn-sm ghost" style="width:32px;height:32px;padding:0;border-radius:50%" data-action="v5-mob-step" data-val="-1" aria-label="上一个会话">${ic("arrowLeft", "sm")}</button>
            <button type="button" class="btn btn-sm ghost" style="flex:1;height:32px;justify-content:center;font-size:12px;color:var(--fg)" data-action="v5-mob-stack" data-val="${!v5.mobStackOpen}">
              ${ic(current.icon, "sm")}<span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${current.title}</span>
            </button>
            <button type="button" class="btn btn-sm ghost" style="width:32px;height:32px;padding:0;border-radius:50%" data-action="v5-mob-step" data-val="1" aria-label="下一个会话">${ic("arrowRight", "sm")}</button>
            <button type="button" class="btn btn-sm active-seg" style="width:32px;height:32px;padding:0;border-radius:50%" data-action="v5-mob-stack" data-val="${!v5.mobStackOpen}" aria-label="展开会话卡片栈" title="会话卡片栈">${ic("stack", "sm")}</button>
          </div>
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("v5")}
        </div>
      </div>
    `;
  }

  AP.renderV5 = { pc: renderV5Pc, mobile: renderV5Mobile };
})();
