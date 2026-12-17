/* F1 · Spatial Workbench（设备工作台心智 · 空间通透全能版）
 * Mental Model: "打开软件第一眼就看我最常用设备的实时预览与专属配置，一步全屏沉浸远控。"
 * PC:
 *   - Top 36px chrome with centered Ctrl+K global search
 *   - Left 56px Floating Pill Dock (工作台 / 路由拓扑 / Agent / 设置)
 *   - Center: Large Live Unconnected Preview Hero Card + Clean Device List + Local Host Status Strip
 *   - Right: Persistent 3-Tab Device Inspector (覆写 / 遥测 / Agent)
 *   - On Connect -> FULL-WINDOW IMMERSIVE REMOTE (hides Dock/List/Inspector, top 36px screen tabs or micro dot)
 * Mobile:
 *   - Top Symmetric Segmented Switch (连接远端 <-> 允许本机被控) + Scan + Active Session Pod Banner
 *   - Large Live Preview Hero Card (48dp Connect CTA) + Compact All-Nodes Quick List
 *   - Low-freq tools converged into "更多工具" BottomSheet
 *   - Floating Glass 4-Tab Pill Nav: 连接 / Agent / 会话舱 / 原生设置
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderF1Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const f1 = st.f1;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const pending = st.approvals.filter((a) => a.status === "pending");

    // Full-window app-wide immersive remote takeover!
    if (f1.pcRemote) {
      return AP.renderPcImmersiveRemote({
        edition: "f1",
        backLabel: "返回工作台",
        exitAction: "f1-pc-remote",
        allowHostTabs: false,
      });
    }

    const chromeCenter = `
      <button type="button" class="btn btn-sm ghost" style="height:24px;width:min(380px,100%);justify-content:space-between;padding:0 10px;border:1px solid var(--border);background:var(--surface)" data-action="open-dialog" data-dialog="command">
        <span class="row" style="gap:6px">${ic("search", "xs")}<span style="color:var(--muted);font-size:11.5px">全局搜索设备、路由拓扑、Agent 或命令...</span></span>
        <span class="mono" style="font-size:10px;color:var(--muted)">Ctrl+K</span>
      </button>
    `;

    const chromeRight = `
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="扫码 / 共享配对链接">${ic("qr", "sm")}</button>
    `;

    let centerBody = "";
    if (f1.pcTab === "topology") {
      centerBody = `
        <div class="col" style="gap:12px;flex:1">
          <div class="row-between">
            <div>
              <h2 class="page-h1">跨网路由拓扑</h2>
              <div class="muted-sub">点击画布任意节点，右侧 Inspector 实时切换该设备的「覆写 · 遥测 · Agent」</div>
            </div>
            <button type="button" class="btn btn-md primary" data-action="f1-pc-remote" data-val="true">${ic("monitor", "sm")}全屏远控当前节点</button>
          </div>
          ${AP.renderPcTopologyGraph({ minHeight: 370 })}
          <div class="card row-between" style="padding:10px 14px">
            <span class="row" style="gap:8px">${ic(host.icon, "md")}<strong>${host.label}</strong><span class="mono muted-sub">${host.pathMode} · ${host.rttMs ?? "--"} ms</span></span>
            <button type="button" class="btn btn-sm" data-action="f1-pc-tab" data-val="workbench">回到预览工作台</button>
          </div>
        </div>
      `;
    } else if (f1.pcTab === "agents") {
      centerBody = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div>
              <h2 class="page-h1">AI Agent 协同枢纽</h2>
              <div class="muted-sub">跨设备 A2A 桥接网关与零信任 HITL 高危工具审批</div>
            </div>
            <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("sparkle", "sm")}派发协同任务</button>
          </div>
          ${
            pending[0]
              ? `<div class="hitl-card ${pending[0].risk === "critical" ? "critical" : ""}">
                  <div class="row-between">
                    <span class="pill-xs ${pending[0].risk === "critical" ? "danger" : "warn"}">${ic("shieldWarn", "xs")}高危确认 · ${pending[0].tool}</span>
                    <span style="font-size:12px;font-weight:600">${pending[0].agent} @ ${pending[0].hostLabel.split(" ")[0]}</span>
                  </div>
                  <div style="font-size:12px;color:var(--fg-2)">${pending[0].summary}</div>
                  <div class="mono" style="font-size:10.5px;padding:6px 8px;border-radius:8px;background:rgba(0,0,0,0.2)">${pending[0].command}</div>
                  <div class="row" style="justify-content:flex-end">
                    <button type="button" class="btn btn-sm danger-soft" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                    <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">仅本次放行</button>
                  </div>
                </div>`
              : `<div class="card"><span class="pill-xs success">${ic("checkCircle", "xs")}零待办高危审批</span></div>`
          }
          <div class="col" style="gap:8px">
            ${st.agentMessages
              .map(
                (m) => `
                  <div class="card col" style="gap:4px">
                    <div class="row-between"><span style="font-weight:600;font-size:12.5px">${ic("robot", "sm")} ${m.from}</span><span class="pill-xs ${m.state === "completed" ? "success" : "ai"}">${m.time}</span></div>
                    <div style="font-size:12px;color:var(--fg-2)">${m.text}</div>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    } else if (f1.pcTab === "settings") {
      centerBody = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <div>
            <h2 class="page-h1">角色分层设置</h2>
            <div class="muted-sub">控制端 · 被控端 · 应用常规 · 诊断审计严格隔离</div>
          </div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      // Main Device Workbench: Live Unconnected Preview + Clean Device List + Local Host Status
      centerBody = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <!-- Live Unconnected Preview Hero Card -->
          <div class="card hero col" style="gap:12px">
            <div class="row-between">
              <div class="row" style="gap:8px">
                <span class="status-dot ${host.online ? "online" : "offline"}"></span>
                <div>
                  <div style="font-size:15px;font-weight:600">${host.label}</div>
                  <div class="mono muted-sub" style="font-size:11px">${host.os} · ${host.displays.length} 块屏幕 · ${host.codec}</div>
                </div>
              </div>
              <span class="pill-xs success mono">${host.pathMode} · ${host.rttMs ?? "--"} ms</span>
            </div>

            <!-- Live Preview Window before entering full-screen remote -->
            <div class="surface-always-dark" style="min-height:178px;border-radius:12px;border:1px solid rgba(255,255,255,0.14);padding:12px 14px;display:flex;flex-direction:column;justify-content:space-between;background:radial-gradient(circle at 74% 24%, rgba(56,189,248,0.24), transparent 48%), linear-gradient(145deg,#0B182E,#152F52 58%,#0F1F38)">
              <div class="row-between">
                <span class="pill-xs" style="background:rgba(10,14,22,0.72);border-color:rgba(255,255,255,0.16);color:#F4F7FC">${ic("eye", "xs")}未连接实时画面预览 · ${host.displays[st.activeDisplay] || host.displays[0]}</span>
                <span class="pill-xs ${eff.privacy ? "warn" : "neutral"}" style="background:rgba(10,14,22,0.72);color:${eff.privacy ? "#FBBF24" : "#93C5FD"}">${eff.privacy ? "预设防窥黑屏" : hasOv ? "单机覆写已配置" : "沿用被控默认"}</span>
              </div>
              <div style="display:grid;grid-template-columns:1.2fr 0.8fr;gap:10px;margin-block:8px">
                <div style="padding:8px 10px;border-radius:8px;background:rgba(15,23,42,0.68);border:1px solid rgba(255,255,255,0.1);font-size:10.5px;color:#CBD5E1">
                  <div class="mono" style="color:#38BDF8">IDE · aether-desk</div>
                  <div class="mono" style="color:#86EFAC;margin-top:3px">PASS verify:tokens · 60fps ready</div>
                </div>
                <div style="padding:8px 10px;border-radius:8px;background:rgba(15,23,42,0.68);border:1px solid rgba(255,255,255,0.1);font-size:10.5px;color:#CBD5E1">
                  <div class="mono" style="color:#A5B4FC">${host.agents[0] || "Agent Ready"}</div>
                  <div style="margin-top:3px;color:#94A3B8">A2A P2P 待命</div>
                </div>
              </div>
              <div class="row-between">
                <span class="muted-sub" style="color:rgba(203,213,225,0.78)">点击下方按钮后整窗进入全屏沉浸远控，并通过顶栏直接切屏</span>
                <span class="mono" style="font-size:11px;color:#34D399">${host.fps} fps · ${AP.fmtBitrate(host.bitrateKbps)}</span>
              </div>
            </div>

            <div class="row">
              <button type="button" class="btn btn-lg primary" style="flex:1" data-action="f1-pc-remote" data-val="true">${ic("plugCharging", "lg")}进入全屏沉浸远控</button>
              <button type="button" class="btn btn-lg" data-action="open-dialog" data-dialog="pair" title="添加或扫码配对设备">${ic("plus", "md")}添加设备</button>
            </div>
          </div>

          <!-- Clean Device List + Local Host Status -->
          <div style="display:grid;grid-template-columns:1.35fr 0.65fr;gap:12px">
            <div class="card col" style="gap:6px;padding:10px 12px">
              <div class="row-between" style="padding-inline:2px">
                <span style="font-size:12px;font-weight:600">全部设备（点击切换预览与右侧配置）</span>
                <span class="mono muted-sub" style="font-size:10.5px">3/4 在线</span>
              </div>
              ${st.hosts
                .map(
                  (h) => `
                    <button type="button" class="row-between" style="width:100%;padding:7px 9px;border-radius:9px;border:1px solid ${h.id === host.id ? "var(--ed-accent-border)" : "transparent"};background:${h.id === host.id ? "var(--ed-accent-soft)" : "transparent"};cursor:pointer;text-align:left" data-action="select-host" data-val="${h.id}">
                      <span class="row" style="gap:8px;min-width:0">
                        <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                        ${ic(h.icon, "sm")}
                        <span style="font-size:12px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label}</span>
                      </span>
                      <span class="mono muted-sub" style="font-size:10.5px">${h.online ? h.rttMs + " ms" : "待机"}</span>
                    </button>
                  `,
                )
                .join("")}
            </div>

            <div class="card col" style="justify-content:space-between;gap:8px">
              <div class="row-between">
                <span style="font-size:12.5px;font-weight:600">${ic("broadcast", "sm")} 本机被控</span>
                <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
              </div>
              <div class="muted-sub">${st.hostListening ? "零信任监听中 · 2 台白名单" : "已关闭被控接入"}</div>
              <button type="button" class="btn btn-sm" style="width:100%" data-action="open-dialog" data-dialog="safety-orb">${ic("shieldCheck", "xs")}46pt 安全小浮窗</button>
            </div>
          </div>
        </div>
      `;
    }

    const dockItems = [
      { id: "workbench", icon: "grid", label: "设备工作台" },
      { id: "topology", icon: "graph", label: "路由拓扑" },
      { id: "agents", icon: "robot", label: "Agent 枢纽", badge: pending.length },
      { id: "settings", icon: "settings", label: "角色设置" },
    ];

    return `
      <div class="pc-window" data-edition="f1">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        <div style="display:flex;flex:1;min-height:584px">
          <div style="padding:12px 0 12px 12px;display:flex;align-items:center">
            <nav aria-label="F1 悬浮药丸导航" style="width:52px;border-radius:999px;padding:10px 0;background:var(--surface);backdrop-filter:blur(20px);border:1px solid var(--border);box-shadow:var(--elev-raised);display:flex;flex-direction:column;align-items:center;gap:8px">
              ${dockItems
                .map(
                  (d) => `
                    <button type="button" title="${d.label}" aria-label="${d.label}"
                      style="position:relative;width:36px;height:36px;border-radius:50%;border:0;cursor:pointer;display:flex;align-items:center;justify-content:center;background:${f1.pcTab === d.id ? "var(--ad-accent-grad)" : "transparent"};color:${f1.pcTab === d.id ? "#FFF" : "var(--muted)"}"
                      data-action="f1-pc-tab" data-val="${d.id}">
                      ${ic(d.icon, "dock")}
                      ${d.badge ? `<span style="position:absolute;top:2px;right:2px;width:8px;height:8px;border-radius:50%;background:var(--warn)"></span>` : ""}
                    </button>
                  `,
                )
                .join("")}
            </nav>
          </div>
          <main style="flex:1;min-width:0;padding:14px;display:flex;flex-direction:column">${centerBody}</main>
          ${AP.renderPcDeviceInspector({ width: 256 })}
        </div>
      </div>
    `;
  }

  function renderF1Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const f1 = st.f1;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (f1.mobRemote) {
      body = AP.renderMobileImmersiveRemote("f1-mob-remote");
    } else if (f1.mobTab === "agents") {
      body = AP.renderMobileAgentHub();
    } else if (f1.mobTab === "sessions") {
      body = AP.renderMobileSessionPods("f1-mob-connect");
    } else if (f1.mobTab === "settings") {
      body = AP.renderMobileNativeSettings();
    } else {
      // Connect Tab: Symmetric Connect vs Host Segmented Switch + Active Session Capsule + Preview Hero + All Nodes
      body = `
        <div class="row-between">
          <div class="row" style="gap:7px">${AP.brandLogo(22)}<span style="font-size:15.5px;font-weight:600">AetherDesk</span></div>
          <div class="row" style="gap:4px">
            <button type="button" class="btn btn-sm ghost" style="padding:0 7px" data-action="open-mobile-sheet" data-val="more-tools" title="更多低频工具">${ic("dots", "md")}</button>
            <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("scan", "sm")}扫码</button>
          </div>
        </div>

        <!-- Symmetric Core Operation: Connect Other vs Allow Host -->
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:4px;padding:3px;border-radius:11px;background:var(--surface-warm);border:1px solid var(--border-soft)">
          <button type="button" class="btn btn-sm ${f1.mobRole === "connect" ? "active-seg" : "ghost"}" style="height:32px" data-action="f1-mob-role" data-val="connect">${ic("monitor", "xs")}连接远端</button>
          <button type="button" class="btn btn-sm ${f1.mobRole === "host" ? "active-seg" : "ghost"}" style="height:32px" data-action="f1-mob-role" data-val="host">${ic("broadcast", "xs")}本机被控</button>
        </div>

        <!-- Active Session Pod Capsule (Quick jump without reconnecting) -->
        <button type="button" class="row-between" style="padding:8px 11px;border-radius:11px;border:1px solid rgba(52,211,153,0.34);background:var(--success-soft);cursor:pointer;text-align:left" data-action="f1-mob-tab" data-val="sessions">
          <span class="row" style="gap:7px"><span class="status-dot online"></span><span style="font-size:11.5px;font-weight:500">运行中会话舱：MacBook 远控 + 1 Agent</span></span>
          <span class="row" style="gap:2px;font-size:11px;color:var(--success)">切回${ic("caretRight", "xs")}</span>
        </button>

        ${
          f1.mobRole === "host"
            ? `<div class="card hero col" style="gap:12px">
                <div class="row-between">
                  <div><div style="font-size:14.5px;font-weight:600">允许本机被远程控制</div><div class="muted-sub">原生 ${st.mobileOs === "ios" ? "ReplayKit" : "MediaProjection"} 隔离 · 46pt 本机安全浮窗</div></div>
                  <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
                </div>
                <div class="divider"></div>
                <div class="row-between"><span class="muted-sub">本机共享配对 ID</span><span class="mono" style="font-size:11.5px">aeth_51e9…190f</span></div>
                <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="open-dialog" data-dialog="pair">${ic("qr", "lg")}展示本机被控二维码</button>
              </div>`
            : `<div class="card hero col" style="gap:10px;padding:14px">
                <div class="row-between">
                  <div><div style="font-size:14px;font-weight:600">${host.label}</div><div class="mono muted-sub" style="font-size:10.5px">${host.pathMode} · ${host.rttMs} ms · ${host.codec}</div></div>
                  <span class="pill-xs success">预览就绪</span>
                </div>
                <div class="surface-always-dark" style="height:106px;border-radius:11px;padding:10px;display:flex;flex-direction:column;justify-content:space-between;background:linear-gradient(135deg,#0D1C34,#1A365D)">
                  <span class="mono" style="font-size:10.5px;color:#93C5FD">${host.displays[0]}</span>
                  <span class="mono" style="font-size:10.5px;color:#34D399">实时画面缩略预览 · ${host.fps}fps</span>
                </div>
                <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="f1-mob-connect" data-val="${host.id}">${ic("plugCharging", "lg")}立即连接桌面（48dp）</button>
              </div>

              <div class="col" style="gap:6px">
                <div class="row-between" style="padding-inline:4px"><span class="mob-set-group-lbl" style="padding:0">全部可连接节点</span><span class="mono muted-sub" style="font-size:10.5px">点节点切换预览</span></div>
                <div class="mob-set-group">
                  ${st.hosts
                    .map(
                      (h) => `
                        <div class="mob-set-row" style="min-height:46px;padding:8px 11px">
                          <button type="button" class="row" style="border:0;background:transparent;cursor:pointer;flex:1;min-width:0;text-align:left;gap:8px" data-action="select-host" data-val="${h.id}">
                            <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                            <div style="min-width:0">
                              <div style="font-size:12.5px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label}</div>
                              <div class="mono muted-sub" style="font-size:10px">${h.online ? h.rttMs + "ms · " + h.agents.length + " Agent" : "离线待机"}</div>
                            </div>
                          </button>
                          <button type="button" class="btn btn-sm ${h.online ? "primary" : ""}" style="height:30px" data-action="f1-mob-connect" data-val="${h.id}">连接</button>
                        </div>
                      `,
                    )
                    .join("")}
                </div>
              </div>`
        }
      `;
    }

    const tabs = [
      { id: "connect", icon: "monitor", label: "连接" },
      { id: "agents", icon: "robot", label: "Agent", dot: pending.length > 0 },
      { id: "sessions", icon: "stack", label: "会话舱" },
      { id: "settings", icon: "settings", label: "设置" },
    ];

    return `
      <div class="phone-frame" data-edition="f1">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("F1")}
          <div class="phone-body">${body}</div>
          ${
            f1.mobRemote
              ? ""
              : `<nav aria-label="F1 移动悬浮底栏" style="margin:0 12px 6px;padding:5px 8px;border-radius:999px;background:var(--surface);backdrop-filter:blur(20px);border:1px solid var(--border);display:grid;grid-template-columns:repeat(4,1fr);gap:4px">
                  ${tabs
                    .map(
                      (t) => `
                        <button type="button" class="btn ghost" style="position:relative;height:40px;flex-direction:column;gap:2px;border-radius:999px;font-size:10.5px;background:${f1.mobTab === t.id ? "var(--ad-accent-soft)" : "transparent"};color:${f1.mobTab === t.id ? "var(--accent-cyan)" : "var(--muted)"}" data-action="f1-mob-tab" data-val="${t.id}">
                          ${ic(t.icon, "dock")}<span>${t.label}</span>
                          ${t.dot ? `<span style="position:absolute;top:5px;right:18px;width:6px;height:6px;border-radius:50%;background:var(--warn)"></span>` : ""}
                        </button>
                      `,
                    )
                    .join("")}
                </nav>`
          }
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("f1")}
        </div>
      </div>
    `;
  }

  AP.renderF1 = { pc: renderF1Pc, mobile: renderF1Mobile };
})();
