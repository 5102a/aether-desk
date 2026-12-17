/* V2 · Mission Command Deck (战情指令台 · 极客效率版)
 * PC: Command-First Top Bar + Collapsible Tree Node Sidebar + Tri-Pane Live Video/PTY/Agent Deck + Right Inspector
 * Mobile: Compact Filterable Device Feed + 3-Action Strip + Floating Lightning Command Ball + Pro Shortcut Matrix
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderV2Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const v2 = st.v2;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const pending = st.approvals.filter((a) => a.status === "pending");

    const chromeCenter = `
      <button type="button" class="btn btn-sm" style="height:24px;width:min(420px,100%);justify-content:space-between;background:rgba(16,185,129,0.08);border-color:var(--ed-accent-border)" data-action="open-dialog" data-dialog="command">
        <span class="row" style="gap:6px">${ic("command", "xs")}<span class="mono" style="font-size:11px;color:var(--fg-2)">&gt; connect ${host.label.split(" ")[0]} --codec=${host.codec.split(" ")[0]} --agent=codex</span></span>
        <span class="mono" style="font-size:10px;color:var(--muted)">Ctrl+K</span>
      </button>
    `;

    const chromeRight = `
      <span class="pill-xs success mono" style="height:20px">${ic("pulse", "xs")}MESH 3/4</span>
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="v2-pc-mode" data-val="settings" title="角色设置">${ic("settings", "sm")}</button>
    `;

    let centerPane = "";
    if (v2.pcMode === "settings") {
      centerPane = `
        <div class="col" style="padding:14px;gap:12px;overflow-y:auto;flex:1">
          <div class="row-between">
            <h2 class="page-h1">战情台角色分层与系统配置</h2>
            <button type="button" class="btn btn-sm" data-action="v2-pc-mode" data-val="tri-pane">${ic("arrowLeft", "xs")}返回三联台</button>
          </div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      centerPane = `
        <div class="col" style="flex:1;min-width:0;padding:12px;gap:10px;overflow-y:auto">
          <!-- Mode Toolbar -->
          <div class="row-between">
            <div class="row" style="gap:6px">
              <button type="button" class="btn btn-sm ${v2.pcMode === "tri-pane" ? "active-seg" : ""}" data-action="v2-pc-mode" data-val="tri-pane">${ic("columns", "xs")}三联协作台</button>
              <button type="button" class="btn btn-sm ${v2.pcMode === "remote" ? "active-seg" : ""}" data-action="v2-pc-mode" data-val="remote">${ic("monitor", "xs")}纯远控画布</button>
              <button type="button" class="btn btn-sm ${v2.pcMode === "workspace" ? "active-seg" : ""}" data-action="v2-pc-mode" data-val="workspace">${ic("terminal", "xs")}全屏 PTY 终端</button>
            </div>
            <div class="row" style="gap:6px">
              <span class="pill-xs mono ${hasOv ? "accent" : "neutral"}">${hasOv ? "单机覆写" : "被控默认"}</span>
              <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("qr", "xs")}配对</button>
            </div>
          </div>

          ${
            v2.pcMode !== "workspace"
              ? `<div class="remote-stage" style="min-height:${v2.pcMode === "remote" ? "490px" : "250px"}">
                  <div class="row-between" style="padding:8px 12px;background:rgba(7,9,13,0.72);border-bottom:1px solid rgba(255,255,255,0.1)">
                    <div class="row" style="gap:6px">
                      <span class="status-dot online"></span>
                      <span class="mono" style="font-size:11.5px">${host.label}</span>
                      ${host.displays
                        .map(
                          (d, idx) =>
                            `<button type="button" class="btn btn-sm ${st.activeDisplay === idx ? "active-seg" : "ghost"}" style="height:22px;font-size:10.5px;color:#F4F7FC" data-action="set-display" data-val="${idx}">屏${idx + 1}</button>`,
                        )
                        .join("")}
                    </div>
                    <div class="row" style="gap:6px">
                      <span class="pill-xs ${eff.privacy ? "warn" : "success"}">${eff.privacy ? "防窥锁屏" : "未防窥"}</span>
                      <button type="button" class="btn btn-sm ghost" style="height:22px;color:#F4F7FC" data-action="toggle-hud">${st.hudMode === "topbar" ? "UU 顶栏" : "灵动岛"}</button>
                    </div>
                  </div>
                  <div style="flex:1;padding:14px;display:flex;flex-direction:column;justify-content:center;gap:6px">
                    <div class="mono" style="font-size:12px;color:#34D399">[ZERO-COPY VIDEO PIPELINE ACTIVE] ${host.codec} · ${host.fps}fps · ${host.rttMs}ms RTT</div>
                    <div style="font-size:11.5px;color:#CBD5E1">远控画面与下方 PTY 终端、右侧实时参数 Inspector 共享单条 Iroh QUIC 连接，零二次握手。</div>
                  </div>
                  ${AP.renderSafetyOrb()}
                  ${AP.renderTelemetryHud(host, v2.pcMode === "tri-pane")}
                </div>`
              : ""
          }

          ${
            v2.pcMode !== "remote"
              ? `<div style="display:grid;grid-template-columns:1.1fr 0.9fr;gap:10px;flex:1">
                  <div class="card surface-always-dark col" style="gap:6px">
                    <div class="row-between">
                      <span class="mono" style="font-size:11.5px;color:#10B981">${ic("terminal", "xs")} LIVE PTY · ${host.label.split(" ")[0]}</span>
                      <button type="button" class="btn btn-sm ghost" style="height:22px;color:#CBD5E1" data-action="run-pty-cmd">${ic("play", "xs")}探活</button>
                    </div>
                    <div class="col mono" style="font-size:10.5px;gap:4px">
                      ${st.ptyLines.map((l) => `<div><span style="color:#64748B">${l.ts}</span> ${l.text}</div>`).join("")}
                    </div>
                  </div>
                  <div class="card col" style="gap:8px">
                    <div class="row-between">
                      <span style="font-size:12.5px;font-weight:600">${ic("shieldWarn", "sm")} HITL 零信任审批队列</span>
                      <span class="pill-xs ${pending.length ? "warn" : "success"}">${pending.length} 待审</span>
                    </div>
                    ${
                      pending[0]
                        ? `<div class="mono" style="font-size:10.5px;padding:6px 8px;border-radius:7px;background:var(--surface-warm)">${pending[0].command}</div>
                           <div style="font-size:11.5px;color:var(--fg-2)">${pending[0].summary}</div>
                           <div class="row" style="margin-top:auto">
                             <button type="button" class="btn btn-sm danger-soft" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拦截</button>
                             <button type="button" class="btn btn-sm primary" style="flex:1" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">签发一次</button>
                           </div>`
                        : `<div class="muted-sub">当前无待审批高危命令。</div>`
                    }
                  </div>
                </div>`
              : ""
          }
        </div>
      `;
    }

    return `
      <div class="pc-window" data-edition="v2">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        <div style="display:grid;grid-template-columns:196px minmax(0,1fr) 228px;flex:1;min-height:576px">
          <!-- Left Tree Topology Sidebar -->
          <aside style="border-inline-end:1px solid var(--ed-border);padding:10px;display:flex;flex-direction:column;gap:8px;background:var(--ad-chrome-bg)">
            <div class="row-between" style="padding-inline:4px">
              <span class="mono" style="font-size:10.5px;color:var(--muted)">MESH NODES (${st.hosts.length})</span>
              <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 4px" data-action="open-dialog" data-dialog="pair">${ic("plus", "xs")}</button>
            </div>
            <div class="col" style="gap:4px">
              ${st.hosts
                .map(
                  (h) => `
                    <button type="button" style="text-align:left;padding:7px 8px;border-radius:8px;border:1px solid ${h.id === host.id ? "var(--ed-accent-border)" : "transparent"};background:${h.id === host.id ? "var(--ed-accent-soft)" : "transparent"};cursor:pointer;display:flex;flex-direction:column;gap:3px" data-action="select-host" data-val="${h.id}">
                      <div class="row-between">
                        <span class="row" style="gap:6px;min-width:0"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-size:12px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label.split(" ")[0]}</span></span>
                        <span class="mono" style="font-size:10px;color:${h.online ? "var(--success)" : "var(--meta)"}">${h.online ? h.rttMs + "ms" : "OFF"}</span>
                      </div>
                      <div class="mono" style="font-size:10px;color:var(--muted)">${h.agents.length} agents · ${h.pathMode}</div>
                    </button>
                  `,
                )
                .join("")}
            </div>
            <div class="divider"></div>
            <div class="col" style="gap:5px;padding-inline:4px">
              <span class="mono" style="font-size:10.5px;color:var(--muted)">LOCAL HOST DAEMON</span>
              <div class="row-between" style="font-size:11.5px">
                <span>被控监听</span>
                <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
              </div>
              <div class="row-between" style="font-size:11.5px">
                <span>46pt 安全舱</span>
                <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px;font-size:10.5px" data-action="open-dialog" data-dialog="safety-orb">测试</button>
              </div>
            </div>
          </aside>

          <!-- Center Tri-Pane Workspace -->
          ${centerPane}

          <!-- Right Persistent Live Inspector -->
          <aside style="border-inline-start:1px solid var(--ed-border);padding:10px;display:flex;flex-direction:column;gap:10px;background:var(--ad-chrome-bg)">
            <div class="row" style="gap:4px">
              <button type="button" class="btn btn-sm ${v2.inspectorTab === "overrides" ? "active-seg" : "ghost"}" style="flex:1;padding:0;font-size:11px" data-action="v2-inspector" data-val="overrides">覆写</button>
              <button type="button" class="btn btn-sm ${v2.inspectorTab === "telemetry" ? "active-seg" : "ghost"}" style="flex:1;padding:0;font-size:11px" data-action="v2-inspector" data-val="telemetry">遥测</button>
              <button type="button" class="btn btn-sm ${v2.inspectorTab === "agents" ? "active-seg" : "ghost"}" style="flex:1;padding:0;font-size:11px" data-action="v2-inspector" data-val="agents">Agent</button>
            </div>
            ${
              v2.inspectorTab === "overrides"
                ? `<div class="col" style="gap:8px;font-size:11.5px">
                    <span class="pill-xs ${hasOv ? "accent" : "neutral"}" style="align-self:flex-start">${hasOv ? "控制端单机覆写" : "沿用被控默认"}</span>
                    <div class="row-between"><span>防窥黑屏</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.privacy}" data-action="toggle-override" data-key="privacy"></button></div>
                    <div class="row-between"><span>只读观察</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.readOnly}" data-action="toggle-override" data-key="readOnly"></button></div>
                    <div class="row-between"><span>双向音频</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.audio}" data-action="toggle-override" data-key="audio"></button></div>
                    <div class="row-between"><span>剪贴板同步</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.clipboard}" data-action="toggle-override" data-key="clipboard"></button></div>
                    <div class="divider"></div>
                    <div class="col" style="gap:4px">
                      <span class="muted-sub">画质编码预设</span>
                      ${["Smooth", "CodingSharp", "BandwidthSaver"]
                        .map(
                          (q) =>
                            `<button type="button" class="btn btn-sm ${eff.quality === q ? "active-seg" : ""}" style="justify-content:flex-start" data-action="set-override" data-key="quality" data-val="${q}">${q}</button>`,
                        )
                        .join("")}
                    </div>
                    ${hasOv ? `<button type="button" class="btn btn-sm" data-action="reset-overrides">${ic("refresh", "xs")}重置为被控默认</button>` : ""}
                  </div>`
                : v2.inspectorTab === "telemetry"
                  ? `<div class="col mono" style="gap:6px;font-size:11px">
                      <div class="row-between"><span class="muted-sub">Path</span><span style="color:var(--success)">${host.pathMode}</span></div>
                      <div class="row-between"><span class="muted-sub">RTT</span><span>${host.rttMs} ms</span></div>
                      <div class="row-between"><span class="muted-sub">Codec</span><span>${host.codec}</span></div>
                      <div class="row-between"><span class="muted-sub">Bitrate</span><span>${AP.fmtBitrate(host.bitrateKbps)}</span></div>
                      <div class="row-between"><span class="muted-sub">Ports</span><span>${st.portForwards.length} active</span></div>
                      <div class="divider"></div>
                      <div class="row-between"><span>悬浮遥测卡</span><button type="button" class="switch-btn" role="switch" aria-checked="${st.telemetryVisible}" data-action="toggle-telemetry"></button></div>
                    </div>`
                  : `<div class="col" style="gap:8px;font-size:11.5px">
                      ${host.agents
                        .map(
                          (a) =>
                            `<div class="card" style="padding:8px 10px"><div style="font-weight:600">${ic("robot", "xs")} ${a}</div><div class="muted-sub">A2A 就绪 · 自动唤醒</div></div>`,
                        )
                        .join("")}
                      <button type="button" class="btn btn-sm primary" data-action="dispatch-agent">${ic("lightning", "xs")}发送指令</button>
                    </div>`
            }
          </aside>
        </div>
      </div>
    `;
  }

  function renderV2Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const v2 = st.v2;
    const host = AP.getSelectedHost();
    const filtered = st.hosts.filter((h) => {
      if (v2.mobFilter === "online") return h.online;
      if (v2.mobFilter === "agents") return h.agents.length > 0;
      return true;
    });

    const body = v2.mobRemote
      ? `
        <div class="remote-stage" style="min-height:330px;flex:1">
          <div class="row-between" style="padding:6px 10px;background:rgba(7,9,13,0.8)">
            <span class="mono" style="font-size:11px;color:#10B981">${host.label.split(" ")[0]} · ${host.rttMs}ms</span>
            <button type="button" class="btn btn-sm danger-soft" style="height:22px;font-size:10.5px" data-action="v2-mob-remote" data-val="false">退出</button>
          </div>
          <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:12px;font-size:11.5px;color:#CBD5E1">
            极客专业模式 · 支持直通组合快捷键与实时 RTT 监控
          </div>
          ${AP.renderTelemetryHud(host, true)}
        </div>
        <div class="card col" style="gap:6px;padding:10px">
          <div style="font-size:11px;color:var(--muted)" class="mono">PRO SHORTCUT MATRIX</div>
          <div style="display:grid;grid-template-columns:repeat(4,1fr);gap:6px">
            ${["Ctrl+C", "Ctrl+Z", "Alt+Tab", "Win+L", "Esc", "F12", "PTY", "覆写"]
              .map(
                (k) =>
                  `<button type="button" class="btn btn-sm mono" style="height:34px;padding:0;font-size:11px" data-action="${k === "覆写" ? "open-mobile-sheet" : "toast"}" data-val="control-center" data-msg="已向远端发送 ${k}">${k}</button>`,
              )
              .join("")}
          </div>
        </div>
      `
      : `
        <div class="row-between">
          <div><div class="mono" style="font-size:14px;font-weight:600">COMMAND DECK</div><div class="muted-sub">紧凑指令清单流 · 一键三态直达</div></div>
          <span class="pill-xs success mono">3/4 UP</span>
        </div>
        <div class="scroll-x">
          ${[
            ["all", "全部节点"],
            ["online", "在线 P2P"],
            ["agents", "Agent 活跃"],
            ["host", "本机被控"],
          ]
            .map(
              ([id, lbl]) =>
                `<button type="button" class="btn btn-sm ${v2.mobFilter === id ? "active-seg" : ""}" style="flex:none" data-action="v2-mob-filter" data-val="${id}">${lbl}</button>`,
            )
            .join("")}
        </div>
        ${
          v2.mobFilter === "host"
            ? AP.renderRoleSettings(true)
            : `<div class="col" style="gap:8px">
                ${filtered
                  .map(
                    (h) => `
                      <div class="card col" style="gap:8px;padding:11px 12px">
                        <div class="row-between">
                          <div class="row" style="gap:6px"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-size:13px;font-weight:600">${h.label}</span></div>
                          <span class="mono" style="font-size:11px;color:${h.online ? "var(--success)" : "var(--meta)"}">${h.online ? h.rttMs + "ms" : "待机"}</span>
                        </div>
                        <div class="mono muted-sub" style="font-size:10.5px">${h.os} · ${h.agents.join(", ")}</div>
                        <div style="display:grid;grid-template-columns:1fr 1fr 1fr;gap:6px">
                          <button type="button" class="btn btn-sm primary" style="height:34px" data-action="v2-mob-connect" data-val="${h.id}">${ic("monitor", "xs")}远控</button>
                          <button type="button" class="btn btn-sm" style="height:34px" data-action="toast" data-msg="已直连 ${h.label} PTY 终端">${ic("terminal", "xs")}PTY</button>
                          <button type="button" class="btn btn-sm ai-soft" style="height:34px" data-action="dispatch-agent">${ic("robot", "xs")}派发</button>
                        </div>
                      </div>
                    `,
                  )
                  .join("")}
              </div>`
        }
      `;

    return `
      <div class="phone-frame" data-edition="v2">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("CMD")}
          <div class="phone-body" style="padding-bottom:64px">${body}</div>
          <!-- Floating Lightning Command FAB -->
          <button type="button" class="btn primary" style="position:absolute;right:14px;bottom:26px;width:48px;height:48px;border-radius:999px;box-shadow:0 10px 26px rgba(14,165,233,0.45)" data-action="open-mobile-sheet" data-val="command" aria-label="呼出闪电指令面板" title="闪电指令球">
            ${ic("lightning", "xl")}
          </button>
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("v2")}
        </div>
      </div>
    `;
  }

  AP.renderV2 = { pc: renderV2Pc, mobile: renderV2Mobile };
})();
