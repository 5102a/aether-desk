/* V3 · AI-Native Mesh Canvas (AI 路由画布 · Agent 优先版)
 * PC: Top 44px Segmented Scene Bar + Interactive Multi-Device Agent Routing Topology Canvas + Persistent Right AI Copilot & HITL Stream
 * Mobile: AI Chat & Zero-Trust HITL Approval Feed First + Top Horizontal Online Node Story Strip + Quick Remote Drawer
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  function renderV3Pc() {
    const ic = AP.icon;
    const st = AP.state;
    const v3 = st.v3;
    const activeNode = st.hosts.find((h) => h.id === v3.selectedNodeId) || st.hosts[0];
    const eff = AP.getEffectiveSettings(activeNode);
    const hasOv = AP.hasOverrides(activeNode);
    const pending = st.approvals.filter((a) => a.status === "pending");

    const chromeCenter = `
      <div class="row" style="gap:4px">
        ${[
          ["topology", "graph", "路由拓扑"],
          ["chat", "chat", "协同会话"],
          ["remote", "monitor", "直连画布"],
          ["settings", "settings", "网关与角色"],
        ]
          .map(
            ([id, icon, lbl]) =>
              `<button type="button" class="btn btn-sm ${v3.pcScene === id ? "active-seg" : "ghost"}" style="height:26px" data-action="v3-pc-scene" data-val="${id}">${ic(icon, "xs")}${lbl}</button>`,
          )
          .join("")}
      </div>
    `;

    const chromeRight = `
      <span class="pill-xs ai" style="height:20px">${ic("sparkle", "xs")}A2A Mesh Active</span>
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="配对新节点">${ic("qr", "sm")}</button>
    `;

    let leftStage = "";
    if (v3.pcScene === "remote") {
      leftStage = `
        <div class="remote-stage" style="flex:1;min-height:520px">
          <div class="dyn-island">
            ${ic("robot", "xs")}
            <span>AI 伴随远控 · ${activeNode.label}</span>
            <span class="mono" style="color:#34D399">${activeNode.rttMs ?? "--"}ms</span>
            <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px;color:#F4F7FC" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}</button>
            <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px;color:#FB7185" data-action="v3-pc-scene" data-val="topology">${ic("x", "xs")}</button>
          </div>
          <div style="flex:1;padding:54px 18px 18px;display:flex;flex-direction:column;justify-content:space-between">
            <div class="remote-mock-win col" style="max-width:420px;gap:6px">
              <div style="font-weight:600;color:#F4F7FC">${ic("graph", "xs")} 远控与右侧 Agent 副驾驶实时联动</div>
              <div style="font-size:11.5px;color:#CBD5E1">你在左侧接管画面操作时，右侧副驾驶持续同步该节点的 Codex / Claude 任务进度与高危工具审批。</div>
              <div class="row">
                <span class="pill-xs ${eff.privacy ? "warn" : "success"}">${eff.privacy ? "防窥开启" : "防窥关闭"}</span>
                <span class="pill-xs accent">${hasOv ? "单机覆写" : "被控默认"}</span>
              </div>
            </div>
          </div>
          ${AP.renderSafetyOrb()}
          ${AP.renderTelemetryHud(activeNode, false)}
        </div>
      `;
    } else if (v3.pcScene === "settings") {
      leftStage = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <div>
            <h2 class="page-h1">万物互联零信任网关与角色设置</h2>
            <div class="muted-sub">跨公网 / 局域网 Agent 路由规则、单机覆写及本机被控隔离配置</div>
          </div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else if (v3.pcScene === "chat") {
      leftStage = `
        <div class="col" style="gap:12px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div>
              <h2 class="page-h1">多设备 Agent 协同编排流</h2>
              <div class="muted-sub">一键将任务拆解并路由至 MacBook / Lab-4090 / ThinkPad 上的本机智能体</div>
            </div>
            <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("send", "sm")}广播跨机任务</button>
          </div>
          <div class="col" style="gap:10px">
            ${st.agentMessages
              .map(
                (m) => `
                  <div class="card col" style="gap:6px">
                    <div class="row-between">
                      <span style="font-weight:600;font-size:13px">${ic("robot", "sm")} ${m.from}</span>
                      <span class="pill-xs ${m.state === "completed" ? "success" : "ai"}">${m.time} · ${m.state}</span>
                    </div>
                    <div style="font-size:12.5px;color:var(--fg-2)">${m.text}</div>
                  </div>
                `,
              )
              .join("")}
          </div>
          <div class="card surface-always-dark col" style="gap:6px">
            <div class="row-between">
              <span class="mono" style="font-size:11.5px;color:#818CF8">${ic("terminal", "xs")} 跨节点无画面隧道日志</span>
              <button type="button" class="btn btn-sm ghost" style="height:22px;color:#F4F7FC" data-action="run-pty-cmd">${ic("play", "xs")}探测网关</button>
            </div>
            ${st.ptyLines.map((l) => `<div class="mono" style="font-size:11px;color:#CBD5E1">${l.ts} ${l.text}</div>`).join("")}
          </div>
        </div>
      `;
    } else {
      // Interactive Multi-Device Agent Routing Topology Graph
      const nodeCoords = {
        "host-macbook": { x: 18, y: 24 },
        "host-4090": { x: 74, y: 22 },
        "host-thinkpad": { x: 22, y: 76 },
        "host-android": { x: 76, y: 76 },
      };
      leftStage = `
        <div class="col" style="gap:12px;flex:1">
          <div class="row-between">
            <div>
              <h2 class="page-h1">多设备 × Agent 路由拓扑画布</h2>
              <div class="muted-sub">点击画布中任意节点：实时查看其 E2EE 链路、本机 Agent，一键远控或直接路由指令</div>
            </div>
            <div class="row">
              <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="safety-orb">${ic("shieldCheck", "xs")}46pt 安全浮窗</button>
              <button type="button" class="btn btn-sm ai-soft" data-action="toast" data-msg="已重新扫描全网 A2A Peer 节点">${ic("refresh", "xs")}重扫拓扑</button>
            </div>
          </div>

          <!-- Interactive Topology Canvas -->
          <div class="card" style="position:relative;flex:1;min-height:330px;overflow:hidden;background:radial-gradient(circle at 50% 50%, rgba(129,140,248,0.16), transparent 56%), var(--ed-surface)">
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" style="position:absolute;inset:0;width:100%;height:100%;pointer-events:none" aria-hidden="true">
              <line x1="50" y1="50" x2="18" y2="24" stroke="rgba(52,211,153,0.55)" stroke-width="0.6" stroke-dasharray="1.5 1" />
              <line x1="50" y1="50" x2="74" y2="22" stroke="rgba(129,140,248,0.75)" stroke-width="0.7" />
              <line x1="50" y1="50" x2="22" y2="76" stroke="rgba(56,189,248,0.5)" stroke-width="0.55" stroke-dasharray="2 1.2" />
              <line x1="50" y1="50" x2="76" y2="76" stroke="rgba(148,163,184,0.32)" stroke-width="0.45" stroke-dasharray="1 1.5" />
            </svg>

            <!-- Center Local Gateway Hub -->
            <div style="position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);padding:10px 14px;border-radius:999px;background:var(--ad-chrome-bg);border:1.5px solid var(--ai-border);box-shadow:0 0 28px rgba(129,140,248,0.28);display:flex;align-items:center;gap:8px;z-index:2">
              ${AP.brandLogo(22)}
              <div>
                <div style="font-size:12px;font-weight:600">本机 Aether 网关</div>
                <div class="mono muted-sub" style="font-size:10px">A2A + Iroh QUIC</div>
              </div>
            </div>

            <!-- Interactive Peer Nodes -->
            ${st.hosts
              .map((h) => {
                const pos = nodeCoords[h.id];
                const isSel = h.id === activeNode.id;
                return `
                  <button type="button" data-action="v3-select-node" data-val="${h.id}"
                    style="position:absolute;left:${pos.x}%;top:${pos.y}%;transform:translate(-50%,-50%);z-index:3;width:168px;padding:10px 11px;border-radius:13px;text-align:left;cursor:pointer;border:1.5px solid ${isSel ? "var(--ai-accent)" : "var(--ed-border)"};background:${isSel ? "var(--ai-soft)" : "var(--surface-elevated)"};box-shadow:${isSel ? "0 0 24px rgba(129,140,248,0.32)" : "var(--elev-raised)"};display:flex;flex-direction:column;gap:4px">
                    <div class="row-between">
                      <span class="row" style="gap:5px"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-size:12px;font-weight:600">${h.label.split(" ")[0]}</span></span>
                      <span class="mono" style="font-size:10px;color:${h.online ? "var(--success)" : "var(--meta)"}">${h.online ? h.rttMs + "ms" : "待机"}</span>
                    </div>
                    <div class="mono muted-sub" style="font-size:10px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.agents.join(" · ")}</div>
                  </button>
                `;
              })
              .join("")}
          </div>

          <!-- Selected Node Quick Action Strip -->
          <div class="card row-between" style="flex-wrap:wrap">
            <div class="row" style="gap:10px">
              ${ic(activeNode.icon, "xl")}
              <div>
                <div style="font-size:13.5px;font-weight:600">${activeNode.label}</div>
                <div class="mono muted-sub" style="font-size:11px">${activeNode.os} · ${activeNode.pathMode} · Agents: ${activeNode.agents.join(", ")}</div>
              </div>
            </div>
            <div class="row">
              <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "sm")}单机覆写</button>
              <button type="button" class="btn btn-md primary" data-action="v3-pc-scene" data-val="remote">${ic("monitor", "sm")}直连桌面</button>
            </div>
          </div>
        </div>
      `;
    }

    return `
      <div class="pc-window" data-edition="v3">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        <div style="display:grid;grid-template-columns:minmax(0,1fr) 292px;flex:1;min-height:576px">
          <main style="padding:14px;display:flex;flex-direction:column;min-width:0">${leftStage}</main>

          <!-- Persistent Right AI Copilot & Zero-Trust HITL Rail -->
          <aside style="border-inline-start:1px solid var(--ed-border);padding:12px;display:flex;flex-direction:column;gap:10px;background:var(--ad-chrome-bg)">
            <div class="row-between">
              <span style="font-size:13px;font-weight:600">${ic("sparkle", "sm")} AI 副驾驶 &amp; 零信任审批</span>
              <span class="pill-xs ${pending.length ? "warn" : "success"}">${pending.length} 待审</span>
            </div>

            ${
              pending.length
                ? pending
                    .map(
                      (ap) => `
                        <div class="hitl-card ${ap.risk === "critical" ? "critical" : ""}">
                          <div class="row-between">
                            <span class="pill-xs ${ap.risk === "critical" ? "danger" : "warn"}">${ap.risk.toUpperCase()} · ${ap.tool}</span>
                            <span class="muted-sub" style="font-size:10.5px">${ap.agent}</span>
                          </div>
                          <div style="font-size:11.5px;color:var(--fg-2)">${ap.summary}</div>
                          <div class="mono" style="font-size:10px;padding:5px 7px;border-radius:7px;background:rgba(0,0,0,0.22);word-break:break-all">${ap.command}</div>
                          <div class="row">
                            <button type="button" class="btn btn-sm danger-soft" style="flex:1" data-action="resolve-approval" data-id="${ap.id}" data-decision="rejected">拒绝</button>
                            <button type="button" class="btn btn-sm primary" style="flex:1" data-action="resolve-approval" data-id="${ap.id}" data-decision="approved">放行一次</button>
                          </div>
                        </div>
                      `,
                    )
                    .join("")
                : `<div class="card" style="padding:10px"><span class="pill-xs success">${ic("checkCircle", "xs")}全部审批已完成</span></div>`
            }

            <div class="divider"></div>
            <div class="col" style="gap:8px;flex:1;overflow-y:auto">
              ${st.agentMessages
                .map(
                  (m) => `
                    <div class="card" style="padding:9px 10px">
                      <div style="font-size:11px;font-weight:600;color:var(--ai-accent)">${m.from}</div>
                      <div style="font-size:11.5px;color:var(--fg-2);margin-top:3px">${m.text}</div>
                    </div>
                  `,
                )
                .join("")}
            </div>
            <button type="button" class="btn btn-md primary" style="width:100%" data-action="dispatch-agent">
              ${ic("send", "sm")}向 ${activeNode.label.split(" ")[0]} 派发任务
            </button>
          </aside>
        </div>
      </div>
    `;
  }

  function renderV3Mobile() {
    const ic = AP.icon;
    const st = AP.state;
    const v3 = st.v3;
    const activeNode = st.hosts.find((h) => h.id === v3.selectedNodeId) || st.hosts[0];
    const pending = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (v3.mobTab === "remote") {
      body = `
        <div class="remote-stage" style="min-height:360px;flex:1">
          <div class="dyn-island" style="height:28px;font-size:11px">
            ${ic("robot", "xs")}<span>${activeNode.label.split(" ")[0]} · AI 伴随</span>
            <span class="mono" style="color:#34D399">${activeNode.rttMs ?? "--"}ms</span>
          </div>
          <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:42px 14px;text-align:center;color:#CBD5E1;font-size:11.5px">
            原生硬件直出画面 · 右下角实时遥测 + 一键交由 Agent 续办
          </div>
          ${AP.renderTelemetryHud(activeNode, true)}
        </div>
        <div class="row">
          <button type="button" class="btn btn-md ai-soft" style="flex:1" data-action="dispatch-agent">${ic("sparkle", "sm")}交由 Agent</button>
          <button type="button" class="btn btn-md danger-soft" style="flex:1" data-action="v3-mob-tab" data-val="feed">${ic("power", "sm")}返回流</button>
        </div>
      `;
    } else if (v3.mobTab === "settings") {
      body = AP.renderRoleSettings(true);
    } else {
      body = `
        <!-- Top Horizontal Online Node Story Strip -->
        <div class="col" style="gap:6px">
          <div class="row-between">
            <span style="font-size:12px;font-weight:600">${ic("graph", "xs")} 在线节点路由条（点选切换）</span>
            <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px" data-action="open-dialog" data-dialog="pair">${ic("qr", "xs")}</button>
          </div>
          <div class="scroll-x" style="padding-bottom:2px">
            ${st.hosts
              .map(
                (h) => `
                  <button type="button" data-action="v3-select-node" data-val="${h.id}"
                    style="flex:none;width:82px;padding:8px 6px;border-radius:14px;cursor:pointer;border:1.5px solid ${h.id === activeNode.id ? "var(--ai-accent)" : "var(--ed-border)"};background:${h.id === activeNode.id ? "var(--ai-soft)" : "var(--ed-surface)"};display:flex;flex-direction:column;align-items:center;gap:4px">
                    <div style="position:relative">
                      ${ic(h.icon, "xl")}
                      <span class="status-dot ${h.online ? "online" : "offline"}" style="position:absolute;right:-3px;bottom:0"></span>
                    </div>
                    <span style="font-size:11px;font-weight:500;max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label.split(" ")[0]}</span>
                  </button>
                `,
              )
              .join("")}
          </div>
        </div>

        <!-- Quick Selected Node Bar -->
        <div class="card row-between" style="padding:10px 12px">
          <div>
            <div style="font-size:12.5px;font-weight:600">${activeNode.label}</div>
            <div class="mono muted-sub" style="font-size:10.5px">${activeNode.agents.join(" · ")}</div>
          </div>
          <button type="button" class="btn btn-sm primary" style="height:34px" data-action="v3-mob-tab" data-val="remote">${ic("monitor", "xs")}连屏</button>
        </div>

        <!-- Zero-Trust HITL Approval Card Front & Center -->
        ${
          pending[0]
            ? `<div class="hitl-card ${pending[0].risk === "critical" ? "critical" : ""}">
                <div class="row-between">
                  <span class="pill-xs ${pending[0].risk === "critical" ? "danger" : "warn"}">${ic("shieldWarn", "xs")}零信任审批 · ${pending[0].risk.toUpperCase()}</span>
                  <span class="mono muted-sub" style="font-size:10px">${pending[0].tool}</span>
                </div>
                <div style="font-size:12.5px;font-weight:600">${pending[0].agent} 请求授权</div>
                <div style="font-size:11.5px;color:var(--fg-2)">${pending[0].summary}</div>
                <div class="row">
                  <button type="button" class="btn btn-mobile-lg danger-soft" style="flex:1;height:42px" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="rejected">拒绝</button>
                  <button type="button" class="btn btn-mobile-lg primary" style="flex:1;height:42px" data-action="resolve-approval" data-id="${pending[0].id}" data-decision="approved">放行一次</button>
                </div>
              </div>`
            : `<div class="card"><span class="pill-xs success">${ic("checkCircle", "xs")}当前无高危审批等待</span></div>`
        }

        <!-- Streaming AI Agent Feed -->
        <div class="col" style="gap:8px">
          ${st.agentMessages
            .map(
              (m) => `
                <div class="card col" style="gap:4px;padding:10px 12px">
                  <div class="row-between"><span style="font-size:11.5px;font-weight:600;color:var(--ai-accent)">${m.from}</span><span class="mono muted-sub" style="font-size:10px">${m.time}</span></div>
                  <div style="font-size:12px;color:var(--fg-2)">${m.text}</div>
                </div>
              `,
            )
            .join("")}
        </div>
      `;
    }

    return `
      <div class="phone-frame" data-edition="v3">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("AI Mesh")}
          <div class="phone-body">${body}</div>
          <div style="padding:8px 12px 4px;border-top:1px solid var(--ed-border);background:var(--ad-chrome-bg);display:flex;align-items:center;gap:6px">
            <button type="button" class="btn btn-sm ${v3.mobTab === "feed" ? "active-seg" : "ghost"}" data-action="v3-mob-tab" data-val="feed" aria-label="协同流">${ic("chat", "md")}</button>
            <button type="button" class="btn btn-sm" style="flex:1;justify-content:flex-start;color:var(--muted)" data-action="dispatch-agent">${ic("sparkle", "xs")}向全网 Agent 下达意图...</button>
            <button type="button" class="btn btn-sm ${v3.mobTab === "settings" ? "active-seg" : "ghost"}" data-action="v3-mob-tab" data-val="settings" aria-label="设置">${ic("settings", "md")}</button>
          </div>
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("v3")}
        </div>
      </div>
    `;
  }

  AP.renderV3 = { pc: renderV3Pc, mobile: renderV3Mobile };
})();
