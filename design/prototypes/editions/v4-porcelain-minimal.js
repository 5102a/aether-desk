/* V4 · Porcelain Studio Minimal (瓷白极简器物 · 静谧专注版)
 * Default Porcelain Light aesthetic (also fully dark-adaptive): hairline borders, generous whitespace, zero neon clutter
 * PC: Quiet 208px Sidebar + Editorial Single-Axis Stream + Progressive Disclosure + 98% Distraction-Free Remote Canvas
 * Mobile: Native Large-Title Grouped Cards + Calm 3-Tab Bottom Bar + Clean Role Segmented Switch
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderV4Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const v4 = st.v4;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const pending = st.approvals.filter((a) => a.status === "pending");

    const chromeRight = `
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="command" title="全局搜索 Ctrl+K">${ic("search", "sm")}</button>
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="扫码配对">${ic("qr", "sm")}</button>
    `;

    if (v4.pcTab === "remote") {
      // 98% Distraction-free Pure Canvas with Ultra-Slim Auto-Hide Pill
      return `
        <div class="pc-window" data-edition="v4">
          ${AP.renderPcChrome({
            center: `<span class="muted-sub">${host.label} · 静谧全画幅远控（零干扰模式）</span>`,
            right: `<button type="button" class="btn btn-sm" style="height:24px" data-action="v4-pc-tab" data-val="devices">${ic("arrowLeft", "xs")}返回工作台</button>`,
          })}
          <div class="remote-stage" style="flex:1;margin:8px;min-height:560px;border-radius:12px">
            <div class="dyn-island" style="height:28px;font-size:11.5px;padding:0 10px;opacity:0.92">
              <span class="status-dot online"></span>
              <span>${host.displays[st.activeDisplay] || host.displays[0]}</span>
              <span class="mono" style="color:#94A3B8">·</span>
              <button type="button" class="btn ghost" style="height:20px;padding:0 5px;color:#F4F7FC;font-size:11px" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}选项</button>
              <button type="button" class="btn ghost" style="height:20px;padding:0 5px;color:#FB7185;font-size:11px" data-action="v4-pc-tab" data-val="devices">${ic("power", "xs")}结束</button>
            </div>
            <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:48px 24px">
              <div style="max-width:460px;text-align:center;display:flex;flex-direction:column;align-items:center;gap:8px">
                <span class="pill-xs" style="background:rgba(255,255,255,0.08);border-color:rgba(255,255,255,0.16);color:#F4F7FC">${ic("eye", "xs")}98% 画面占比 · 顶岛静止自动隐去</span>
                <div style="font-size:14px;font-weight:500;color:#F4F7FC">${host.label}</div>
                <div style="font-size:12px;color:#94A3B8">仅保留微米级状态胶囊与强制暗色右下角遥测卡；所有复杂参数（${eff.quality} / 防窥${eff.privacy ? "开" : "关"}）通过渐进式弹窗按需呼出。</div>
              </div>
            </div>
            ${AP.renderSafetyOrb()}
            ${AP.renderTelemetryHud(host, false)}
          </div>
        </div>
      `;
    }

    let content = "";
    if (v4.pcTab === "agents") {
      content = `
        <div class="col" style="gap:16px;max-width:680px">
          <div class="row-between">
            <div>
              <h2 class="page-h1">协作者与审批</h2>
              <div class="muted-sub">低打扰呈现：仅在需要人工签字时浮出零信任审批卡片</div>
            </div>
            <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("sparkle", "sm")}新协作</button>
          </div>
          ${
            pending[0]
              ? `<div class="hitl-card">
                  <div class="row-between"><span style="font-weight:600">${pending[0].agent} 请求执行 ${pending[0].tool}</span><span class="pill-xs warn">${pending[0].risk}</span></div>
                  <div style="font-size:12.5px;color:var(--fg-2)">${pending[0].summary}</div>
                  <div class="row" style="justify-content:flex-end">
                    <button type="button" class="btn btn-sm" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">忽略拒绝</button>
                    <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">确认放行</button>
                  </div>
                </div>`
              : `<div class="card"><span class="muted-sub">目前没有需要你审批的 Agent 高危请求。</span></div>`
          }
          <div class="card col" style="padding:0;overflow:hidden">
            ${st.agentMessages
              .map(
                (m, idx) => `
                  <div style="padding:14px 16px;${idx > 0 ? "border-top:1px solid var(--border-soft);" : ""}">
                    <div class="row-between">
                      <span style="font-weight:600;font-size:13px">${m.from}</span>
                      <span class="mono muted-sub" style="font-size:11px">${m.time}</span>
                    </div>
                    <div style="font-size:12.5px;color:var(--fg-2);margin-top:4px">${m.text}</div>
                  </div>
                `,
              )
              .join("")}
          </div>
        </div>
      `;
    } else if (v4.pcTab === "settings") {
      content = `
        <div class="col" style="gap:16px;max-width:680px">
          <div>
            <h2 class="page-h1">偏好与角色隔离</h2>
            <div class="muted-sub">清晰划分控制端、被控端、应用与诊断四层，避免误改远端主机默认配置</div>
          </div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      content = `
        <div class="col" style="gap:18px;max-width:720px">
          <div class="row-between">
            <div>
              <h2 class="page-h1">你的工作台</h2>
              <div class="muted-sub">安静、克制、只展示此刻最重要的一步操作</div>
            </div>
            <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="pair">${ic("plus", "sm")}添加设备</button>
          </div>

          <!-- Primary Focus Card (Clean Editorial Hairline Style) -->
          <div class="card hero col" style="gap:14px">
            <div class="row-between">
              <div class="row" style="gap:12px">
                <div style="width:42px;height:42px;border-radius:12px;background:var(--ed-accent-soft);color:var(--ed-accent);display:flex;align-items:center;justify-content:center">
                  ${ic(host.icon, "xl")}
                </div>
                <div>
                  <div style="font-size:15px;font-weight:600">${host.label}</div>
                  <div class="muted-sub">${host.os} · ${host.pathMode} · <span class="mono">${host.rttMs} ms</span></div>
                </div>
              </div>
              <span class="pill-xs ${hasOv ? "accent" : "neutral"}">${hasOv ? "单机覆写已启用" : "沿用被控默认"}</span>
            </div>
            <div class="divider"></div>
            <div class="row-between" style="flex-wrap:wrap;gap:10px">
              <div class="row" style="gap:14px;font-size:12px;color:var(--muted)">
                <span>${ic("monitor", "sm")} ${host.displays.length} 屏幕</span>
                <span>${ic("robot", "sm")} ${host.agents.length} 个 Agent 就绪</span>
                <span>${ic("shieldCheck", "sm")} 端到端加密</span>
              </div>
              <div class="row">
                <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "sm")}参数</button>
                <button type="button" class="btn btn-md primary" data-action="v4-pc-tab" data-val="remote">${ic("play", "sm")}进入远控</button>
              </div>
            </div>
          </div>

          <!-- Grouped Hairline Device List (Progressive Disclosure) -->
          <div class="col" style="gap:8px">
            <div class="muted-sub" style="font-weight:500;padding-inline:4px">全部受信任设备</div>
            <div class="card" style="padding:0;overflow:hidden">
              ${st.hosts
                .map(
                  (h, idx) => `
                    <div class="row-between" style="padding:12px 16px;${idx > 0 ? "border-top:1px solid var(--border-soft);" : ""}background:${h.id === host.id ? "var(--ed-accent-soft)" : "transparent"}">
                      <button type="button" class="row" style="border:0;background:transparent;cursor:pointer;text-align:left;gap:10px;flex:1" data-action="select-host" data-val="${h.id}">
                        <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                        <div>
                          <div style="font-size:13px;font-weight:500">${h.label}</div>
                          <div class="muted-sub">${h.os}</div>
                        </div>
                      </button>
                      <div class="row" style="gap:8px">
                        <span class="mono muted-sub" style="font-size:11.5px">${h.online ? h.rttMs + " ms" : "待机"}</span>
                        <button type="button" class="btn btn-sm" data-action="v4-connect-host" data-val="${h.id}">连接</button>
                      </div>
                    </div>
                  `,
                )
                .join("")}
            </div>
          </div>
        </div>
      `;
    }

    const navItems = [
      { id: "devices", icon: "house", label: "工作台" },
      { id: "remote", icon: "monitor", label: "纯净远控" },
      { id: "agents", icon: "robot", label: "协作者", count: pending.length },
      { id: "settings", icon: "settings", label: "角色偏好" },
    ];

    return `
      <div class="pc-window" data-edition="v4">
        ${AP.renderPcChrome({ right: chromeRight })}
        <div style="display:grid;grid-template-columns:208px minmax(0,1fr);flex:1;min-height:576px">
          <aside style="border-inline-end:1px solid var(--ed-border);padding:14px 10px;display:flex;flex-direction:column;justify-content:space-between;background:var(--ad-chrome-bg)">
            <div class="col" style="gap:4px">
              ${navItems
                .map(
                  (n) => `
                    <button type="button" class="btn btn-md ${v4.pcTab === n.id ? "active-seg" : "ghost"}" style="justify-content:space-between;padding:0 12px" data-action="v4-pc-tab" data-val="${n.id}">
                      <span class="row" style="gap:8px">${ic(n.icon, "md")}${n.label}</span>
                      ${n.count ? `<span class="pill-xs warn">${n.count}</span>` : ""}
                    </button>
                  `,
                )
                .join("")}
            </div>
            <div class="card col" style="gap:6px;padding:10px 12px">
              <div class="row-between">
                <span style="font-size:12px;font-weight:500">本机被控</span>
                <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
              </div>
              <button type="button" class="btn btn-sm ghost" style="justify-content:flex-start;padding:0;height:22px;font-size:11px" data-action="open-dialog" data-dialog="safety-orb">
                ${ic("shieldCheck", "xs")}46pt 安全小浮窗已保护
              </button>
            </div>
          </aside>
          <main style="padding:24px 28px;overflow-y:auto">${content}</main>
        </div>
      </div>
    `;
  }

  function renderV4Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const v4 = st.v4;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (v4.mobTab === "agents") {
      body = `
        <h2 class="page-h1" style="font-size:20px;margin-top:4px">协作者</h2>
        ${
          pending[0]
            ? `<div class="hitl-card">
                <div style="font-size:13px;font-weight:600">${pending[0].agent} 等待确认</div>
                <div style="font-size:12px;color:var(--fg-2)">${pending[0].summary}</div>
                <div class="row">
                  <button type="button" class="btn btn-md" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                  <button type="button" class="btn btn-md primary" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">允许</button>
                </div>
              </div>`
            : `<div class="card"><span class="muted-sub">暂无待审批请求</span></div>`
        }
        <div class="card" style="padding:0;overflow:hidden">
          ${st.agentMessages
            .map(
              (m, i) => `
                <div style="padding:12px 14px;${i > 0 ? "border-top:1px solid var(--border-soft);" : ""}">
                  <div style="font-size:12.5px;font-weight:600">${m.from}</div>
                  <div style="font-size:12px;color:var(--fg-2);margin-top:3px">${m.text}</div>
                </div>
              `,
            )
            .join("")}
        </div>
      `;
    } else if (v4.mobTab === "settings") {
      body = `
        <h2 class="page-h1" style="font-size:20px;margin-top:4px">偏好设置</h2>
        ${AP.renderRoleSettings(true)}
      `;
    } else {
      body = `
        <div class="row-between" style="margin-top:4px">
          <h2 class="page-h1" style="font-size:20px">工作台</h2>
          <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("scan", "sm")}扫码</button>
        </div>

        <!-- Clean Segmented Control: Control Other vs Be Controlled -->
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:4px;padding:3px;border-radius:10px;background:var(--surface-warm);border:1px solid var(--border-soft)">
          <button type="button" class="btn btn-sm ${v4.mobRoleSeg === "viewer" ? "active-seg" : "ghost"}" data-action="v4-mob-seg" data-val="viewer">连接远端设备</button>
          <button type="button" class="btn btn-sm ${v4.mobRoleSeg === "host" ? "active-seg" : "ghost"}" data-action="v4-mob-seg" data-val="host">允许本机被控</button>
        </div>

        ${
          v4.mobRoleSeg === "host"
            ? `<div class="card col" style="gap:12px">
                <div class="row-between">
                  <div><div style="font-size:14px;font-weight:600">移动被控服务</div><div class="muted-sub">原生 MediaProjection / 无障碍隔离</div></div>
                  <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
                </div>
                <div class="divider"></div>
                <button type="button" class="btn btn-mobile-lg" style="width:100%" data-action="open-dialog" data-dialog="pair">${ic("qr", "md")}展示本机配对二维码</button>
              </div>`
            : `<div class="card hero col" style="gap:12px">
                <div class="row-between">
                  <div><div style="font-size:14px;font-weight:600">${host.label}</div><div class="muted-sub">${host.os} · <span class="mono">${host.rttMs} ms</span></div></div>
                  <span class="status-dot online"></span>
                </div>
                <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="open-mobile-sheet" data-val="control-center">
                  ${ic("play", "lg")}开始静谧远控
                </button>
              </div>
              <div class="card" style="padding:0;overflow:hidden">
                ${st.hosts
                  .slice(1)
                  .map(
                    (h, i) => `
                      <button type="button" class="row-between" style="width:100%;padding:12px 14px;border:0;${i > 0 ? "border-top:1px solid var(--border-soft);" : ""}background:transparent;cursor:pointer;text-align:left" data-action="select-host" data-val="${h.id}">
                        <span class="row"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-size:13px;font-weight:500">${h.label}</span></span>
                        ${ic("caretRight", "sm")}
                      </button>
                    `,
                  )
                  .join("")}
              </div>`
        }
      `;
    }

    const calmTabs = [
      { id: "workbench", icon: "house", label: "工作台" },
      { id: "agents", icon: "robot", label: "协作者" },
      { id: "settings", icon: "settings", label: "设置" },
    ];

    return `
      <div class="phone-frame" data-edition="v4">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("Minimal")}
          <div class="phone-body" style="gap:12px">${body}</div>
          <nav aria-label="V4 极简三栏底栏" style="border-top:1px solid var(--ed-border);background:var(--ad-chrome-bg);padding:6px 10px 2px;display:grid;grid-template-columns:repeat(3,1fr)">
            ${calmTabs
              .map(
                (t) => `
                  <button type="button" class="btn ghost" style="height:42px;flex-direction:column;gap:2px;font-size:10.5px;color:${v4.mobTab === t.id ? "var(--ed-accent)" : "var(--muted)"}" data-action="v4-mob-tab" data-val="${t.id}">
                    ${ic(t.icon, "dock")}<span>${t.label}</span>
                  </button>
                `,
              )
              .join("")}
          </nav>
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("v4")}
        </div>
      </div>
    `;
  }

  AP.renderV4 = { pc: renderV4Pc, mobile: renderV4Mobile };
})();
