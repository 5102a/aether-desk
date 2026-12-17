/* AetherDesk Final Approved Edition (最终定稿版 · PC + 移动端)
 * PC Final:
 *   - Clean 36px frameless chrome (brand + centered Ctrl+K search + contextual inspector toggle + QR; NO topbar nav menu)
 *   - Left 190px quiet sidebar (工作台 / 节点拓扑 / Agent 协作 / 角色偏好 + Local Host control card)
 *   - Workbench: 2-Column balanced 16:10 live preview cards (NO stretched single column, NO duplicate bottom list)
 *       * Click card -> selects device & updates right 3-Tab Inspector (覆写 / 遥测 / Agent)
 *       * Click "全屏远控" CTA -> full-window immersive remote with topbar screen switcher tabs / micro dot
 *   - Topology: Upgraded organic Bezier routing graph with protocol/RTT edge pills, node filter & Inspector linkage
 *   - Context-Scoped Right Inspector: ONLY visible on Workbench & Topology; hidden on Agent Hub & Settings for clean full-width layout
 * Mobile Final (Refined F1):
 *   - Clear top bar: brand + explicit "工具" (low-freq tools drawer) & "扫码"
 *   - Symmetric "连接远端" <-> "本机被控" control
 *   - Interactive running session banner ("后台保持中 · 继续") + manageable Session Pods tab (can resume or close sessions)
 *   - Large live preview Hero card + clear "预览中" highlighted node list (offline state clearly guarded)
 *   - Remote mode clearly distinguishes "← 挂起返回" (keeps session alive) vs "断开" (terminates session)
 *   - Redesigned plain-language native grouped Mobile Settings + Whitelist & More Tools BottomSheets
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  /* Distinct realistic preview thumbnails for each device card (balanced 16:9.5 proportion) */
  function renderCardScreenPreview(h) {
    const ic = AP.icon;
    if (!h.online) {
      return `
        <div class="surface-always-dark" style="aspect-ratio:16 / 9.5;border-radius:10px;padding:10px 12px;display:flex;flex-direction:column;justify-content:center;align-items:center;gap:6px;background:linear-gradient(145deg,#0C111C,#151C2B);border:1px dashed rgba(255,255,255,0.14)">
          <span style="color:rgba(148,163,184,0.7)">${ic(h.icon, "xl")}</span>
          <span style="font-size:11.5px;color:#94A3B8;font-weight:500">设备离线待机 · 暂无实时画面</span>
          <span class="mono" style="font-size:10px;color:#64748B">上次在线：今天 21:35</span>
        </div>
      `;
    }

    const visuals = {
      "host-macbook": {
        bg: "radial-gradient(circle at 76% 24%, rgba(56,189,248,0.28), transparent 48%), linear-gradient(140deg,#0B172C,#163056 58%,#10203B)",
        tag: "IDE + Figma",
        line1: "packages/tokens/src/theme.css",
        line2: "HeroUI v3 · 60fps · Zero-Copy",
        badgeColor: "#38BDF8",
      },
      "host-4090": {
        bg: "radial-gradient(circle at 26% 22%, rgba(52,211,153,0.24), transparent 48%), linear-gradient(140deg,#091620,#112B39 58%,#0C1E2B)",
        tag: "GPU Workstation",
        line1: "RTX 4090 · 18.4 / 24 GB VRAM",
        line2: "Codex-Architect · 4 worktrees ok",
        badgeColor: "#34D399",
      },
      "host-thinkpad": {
        bg: "radial-gradient(circle at 72% 76%, rgba(129,140,248,0.24), transparent 50%), linear-gradient(140deg,#111528,#1D2544 58%,#131932)",
        tag: "Windows 11 办公",
        line1: "Aether Gateway Policy · E2EE",
        line2: "Antigravity-Ops · Relay 18.4ms",
        badgeColor: "#A5B4FC",
      },
    };
    const v = visuals[h.id] || visuals["host-macbook"];

    return `
      <div class="surface-always-dark" style="aspect-ratio:16 / 9.5;border-radius:10px;padding:10px 11px;display:flex;flex-direction:column;justify-content:space-between;background:${v.bg};border:1px solid rgba(255,255,255,0.12);overflow:hidden">
        <div class="row-between">
          <span class="pill-xs" style="height:20px;background:rgba(9,13,22,0.72);border-color:rgba(255,255,255,0.16);color:#F4F7FC;font-size:10px">${ic("monitor", "xs")}${h.displays.length} 屏 · ${h.codec}</span>
          <span class="mono" style="font-size:10px;color:${v.badgeColor}">${h.fps} fps</span>
        </div>
        <div style="padding:7px 9px;border-radius:8px;background:rgba(10,16,28,0.68);border:1px solid rgba(255,255,255,0.09)">
          <div class="row-between" style="margin-bottom:3px">
            <span style="font-size:10px;font-weight:600;color:#F4F7FC">${v.tag}</span>
            <span class="mono" style="font-size:9.5px;color:#34D399">LIVE</span>
          </div>
          <div class="mono" style="font-size:9.5px;color:#CBD5E1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${v.line1}</div>
          <div class="mono" style="font-size:9.5px;color:#94A3B8;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${v.line2}</div>
        </div>
      </div>
    `;
  }

  /* Upgraded Organic Bezier Routing Topology Graph */
  function renderUpgradedTopology() {
    const ic = AP.icon;
    const st = AP.state;
    const fin = st.final;
    const host = AP.getSelectedHost();
    const filter = fin.topoFilter;

    const visibleHosts = st.hosts.filter((h) => {
      if (filter === "online") return h.online;
      if (filter === "agent") return h.agents.length > 0;
      return true;
    });

    // Balanced 4-quadrant topology geometry with smooth curved Bezier paths + mid-point labels
    const layout = {
      "host-macbook": { nx: 19, ny: 24, cx: 34, cy: 26, lx: 34, ly: 34 },
      "host-4090": { nx: 81, ny: 24, cx: 66, cy: 26, lx: 66, ly: 34 },
      "host-thinkpad": { nx: 19, ny: 76, cx: 34, cy: 74, lx: 34, ly: 66 },
      "host-android": { nx: 81, ny: 76, cx: 66, cy: 74, lx: 66, ly: 66 },
    };

    return `
      <div class="col" style="gap:12px;flex:1">
        <div class="row-between" style="flex-wrap:wrap;gap:8px">
          <div>
            <h2 class="page-h1">节点路由拓扑</h2>
            <div class="muted-sub">实时展示跨局域网 / 公网加密链路与 Agent 归属 · 点选节点联动右侧配置</div>
          </div>
          <div class="row" style="gap:4px">
            ${[
              ["all", `全部 (${st.hosts.length})`],
              ["online", `在线 (${st.hosts.filter((h) => h.online).length})`],
              ["agent", "含 Agent"],
            ]
              .map(
                ([id, lbl]) =>
                  `<button type="button" class="btn btn-sm ${filter === id ? "active-seg" : ""}" data-action="final-topo-filter" data-val="${id}">${lbl}</button>`,
              )
              .join("")}
          </div>
        </div>

        <div class="card" style="position:relative;flex:1;min-height:360px;overflow:hidden;padding:0;background:radial-gradient(circle at 50% 50%, rgba(56,189,248,0.12), transparent 52%), var(--ed-surface)">
          <!-- Legend bar top-left -->
          <div class="row" style="position:absolute;top:10px;left:12px;z-index:4;gap:10px;font-size:10.5px;color:var(--muted);padding:4px 9px;border-radius:999px;background:var(--ad-chrome-bg);border:1px solid var(--border-soft)">
            <span class="row" style="gap:4px"><span style="width:12px;height:2px;background:#34D399;display:inline-block"></span>UDP P2P 直连</span>
            <span class="row" style="gap:4px"><span style="width:12px;height:0;border-top:2px dashed #38BDF8;display:inline-block"></span>QUIC 中继</span>
            <span class="row" style="gap:4px"><span style="width:12px;height:0;border-top:1.5px dotted #64748B;display:inline-block"></span>待机</span>
          </div>

          <!-- Smooth Bezier SVG Curves -->
          <svg viewBox="0 0 100 100" preserveAspectRatio="none" style="position:absolute;inset:0;width:100%;height:100%;pointer-events:none" aria-hidden="true">
            <defs>
              <radialGradient id="topoHubGlow" cx="50%" cy="50%" r="50%">
                <stop offset="0%" stop-color="#38BDF8" stop-opacity="0.22" />
                <stop offset="100%" stop-color="#38BDF8" stop-opacity="0" />
              </radialGradient>
            </defs>
            <circle cx="50" cy="50" r="18" fill="url(#topoHubGlow)" />
            <circle cx="50" cy="50" r="24" fill="none" stroke="rgba(148,163,184,0.12)" stroke-width="0.35" stroke-dasharray="1.2 1.2" />
            ${visibleHosts
              .map((h) => {
                const p = layout[h.id];
                const isSel = h.id === host.id;
                const stroke = !h.online
                  ? "rgba(100,116,139,0.42)"
                  : h.pathMode === "UDP P2P"
                    ? isSel
                      ? "#34D399"
                      : "rgba(52,211,153,0.62)"
                    : isSel
                      ? "#38BDF8"
                      : "rgba(56,189,248,0.58)";
                const dash = !h.online
                  ? "1 1.4"
                  : h.pathMode === "UDP P2P"
                    ? "none"
                    : "2.2 1.2";
                return `<path d="M 50 50 Q ${p.cx} ${p.cy} ${p.nx} ${p.ny}" fill="none" stroke="${stroke}" stroke-width="${isSel ? "0.95" : "0.6"}" stroke-dasharray="${dash}" />`;
              })
              .join("")}
          </svg>

          <!-- Edge Protocol + RTT Pills -->
          ${visibleHosts
            .map((h) => {
              const p = layout[h.id];
              const isSel = h.id === host.id;
              return `
                <div class="mono" style="position:absolute;left:${p.lx}%;top:${p.ly}%;transform:translate(-50%,-50%);z-index:2;padding:2px 7px;border-radius:999px;font-size:9.5px;border:1px solid ${isSel ? "var(--ed-accent-border)" : "var(--border-soft)"};background:var(--surface-elevated);color:${h.online ? (h.pathMode === "UDP P2P" ? "var(--success)" : "var(--accent-cyan)") : "var(--meta)"};white-space:nowrap">
                  ${h.online ? `${h.pathMode === "UDP P2P" ? "P2P" : "Relay"} · ${h.rttMs}ms` : "待机"}
                </div>
              `;
            })
            .join("")}

          <!-- Center Local Gateway Node -->
          <div style="position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);z-index:3;padding:10px 14px;border-radius:16px;background:var(--surface-elevated);border:1.5px solid var(--ed-accent-border);box-shadow:var(--elev-raised);display:flex;flex-direction:column;align-items:center;gap:4px;min-width:126px">
            ${AP.brandLogo(26)}
            <div style="font-size:12px;font-weight:600">本机零信任网关</div>
            <div class="mono muted-sub" style="font-size:9.5px">Noise_IK · E2EE</div>
          </div>

          <!-- Peer Device Nodes -->
          ${visibleHosts
            .map((h) => {
              const p = layout[h.id];
              const isSel = h.id === host.id;
              const pendingAppr = st.approvals.some(
                (a) => a.status === "pending" && a.hostLabel === h.label,
              );
              return `
                <button type="button" data-action="select-host" data-val="${h.id}"
                  style="position:absolute;left:${p.nx}%;top:${p.ny}%;transform:translate(-50%,-50%);z-index:4;width:168px;padding:10px 11px;border-radius:13px;text-align:left;cursor:pointer;border:1.5px solid ${isSel ? "var(--ed-accent)" : "var(--ed-border)"};background:${isSel ? "var(--ed-accent-soft)" : "var(--surface-elevated)"};box-shadow:${isSel ? "0 0 0 3px var(--ed-accent-soft), var(--elev-raised)" : "var(--elev-raised)"};display:flex;flex-direction:column;gap:4px">
                  <div class="row-between">
                    <span class="row" style="gap:5px;min-width:0"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-size:12px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label.split(" ")[0]}</span></span>
                    ${pendingAppr ? `<span class="pill-xs warn" style="height:18px;padding:0 5px;font-size:9.5px">待审</span>` : ic(h.icon, "xs")}
                  </div>
                  <div class="muted-sub" style="font-size:10px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.os}</div>
                  <div class="row-between" style="margin-top:2px">
                    <span class="mono" style="font-size:9.5px;color:var(--ai-accent)">${ic("robot", "xs")} ${h.agents.length} Agent</span>
                    <span class="mono" style="font-size:9.5px;color:${h.online ? "var(--success)" : "var(--meta)"}">${h.online ? h.codec.split(" ")[0] : "离线"}</span>
                  </div>
                </button>
              `;
            })
            .join("")}
        </div>

        <!-- Bottom Quick Action Strip for Selected Topology Node -->
        <div class="card row-between" style="padding:10px 14px;flex-wrap:wrap;gap:8px">
          <div class="row" style="gap:10px">
            <span class="status-dot ${host.online ? "online" : "offline"}"></span>
            <div>
              <div style="font-size:13px;font-weight:600">${host.label}</div>
              <div class="mono muted-sub" style="font-size:11px">${host.displays.length} 屏幕 · ${host.pathMode} · Agents: ${host.agents.join(", ")}</div>
            </div>
          </div>
          <button type="button" class="btn btn-md primary" ${host.online ? "" : "disabled"} data-action="final-pc-remote" data-val="true">
            ${ic("monitor", "sm")}${host.online ? "全屏远控此节点" : "设备离线"}
          </button>
        </div>
      </div>
    `;
  }

  function renderFinalPc() {
    const ic = AP.icon;
    const st = AP.state;
    const fin = st.final;
    const host = AP.getSelectedHost();
    const pending = st.approvals.filter((a) => a.status === "pending");

    // 1. Full-window app-wide immersive remote takeover (all app chrome hidden; top screen tabs or micro dot)
    if (fin.pcRemote) {
      return AP.renderPcImmersiveRemote({
        edition: "f2",
        backLabel: "返回工作台",
        exitAction: "final-pc-remote",
        allowHostTabs: false,
      });
    }

    // Inspector is strictly context-scoped: ONLY on workbench & topology (where a remote device is selected)!
    const hasDeviceContext = fin.pcTab === "workbench" || fin.pcTab === "topology";
    const showInspector = hasDeviceContext && fin.inspectorOpen;

    // Pure 36px window chrome: brand + global search + contextual inspector toggle + QR (NO nav tabs in chrome!)
    const chromeCenter = `
      <button type="button" class="btn btn-sm ghost" style="height:24px;width:min(360px,100%);justify-content:space-between;padding:0 10px;border:1px solid var(--ed-border);background:var(--ed-surface)" data-action="open-dialog" data-dialog="command">
        <span class="row" style="gap:6px">${ic("search", "xs")}<span style="color:var(--muted);font-size:11.5px">搜索设备、Agent 或快捷命令...</span></span>
        <span class="mono" style="font-size:10px;color:var(--muted)">Ctrl+K</span>
      </button>
    `;

    const chromeRight = `
      ${
        hasDeviceContext
          ? `<button type="button" class="btn btn-sm ${fin.inspectorOpen ? "active-seg" : "ghost"}" style="height:24px;padding:0 8px;font-size:11px" data-action="final-toggle-inspector" title="展开或收起右侧设备配置栏">
              ${ic("sidebar", "xs")}${fin.inspectorOpen ? "收起配置" : "设备配置"}
            </button>`
          : ""
      }
      <button type="button" class="btn btn-sm ghost" style="height:24px" data-action="open-dialog" data-dialog="pair" title="扫码 / 共享配对链接">${ic("qr", "sm")}</button>
    `;

    let mainBody = "";
    if (fin.pcTab === "topology") {
      mainBody = renderUpgradedTopology();
    } else if (fin.pcTab === "agents") {
      // Full-width Agent Collaboration view (NO irrelevant right single-device Inspector!)
      mainBody = `
        <div class="col" style="gap:14px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div>
              <h2 class="page-h1">Agent 协作中心</h2>
              <div class="muted-sub">全局跨设备视图（已自动隐藏单设备配置栏）· 管理 A2A 桥接网关与零信任高危审批</div>
            </div>
            <div class="row">
              <button type="button" class="btn btn-sm" data-action="toast" data-msg="已复制本机 MCP Hub 配置 JSON">${ic("copy", "xs")}复制 MCP 配置</button>
              <button type="button" class="btn btn-md primary" data-action="dispatch-agent">${ic("sparkle", "sm")}派发跨机任务</button>
            </div>
          </div>

          <!-- Local A2A Gateway Status Strip -->
          <div class="card row-between" style="padding:11px 14px;flex-wrap:wrap;gap:8px">
            <div class="row" style="gap:10px">
              <span class="status-dot online"></span>
              <span style="font-weight:600;font-size:13px">本机 A2A 桥接网关</span>
              <span class="pill-xs success">运行中 · E2EE P2P</span>
              <span class="mono muted-sub" style="font-size:11.5px">http://127.0.0.1:41920</span>
            </div>
            <span class="mono muted-sub" style="font-size:11px">已自动发现 3 台在线设备的 5 个 Agent</span>
          </div>

          <!-- Full-width Balanced 2-Column Agent Workspace -->
          <div style="display:grid;grid-template-columns:1.15fr 0.85fr;gap:14px;flex:1;align-items:start">
            <div class="col" style="gap:10px">
              <div style="font-size:12.5px;font-weight:600">跨设备实时协同动态</div>
              <div class="card" style="padding:0;overflow:hidden">
                ${st.agentMessages
                  .map(
                    (m, i) => `
                      <div style="padding:13px 15px;${i > 0 ? "border-top:1px solid var(--border-soft);" : ""}">
                        <div class="row-between">
                          <span style="font-weight:600;font-size:12.5px">${ic("robot", "sm")} ${m.from}</span>
                          <span class="pill-xs ${m.state === "completed" ? "success" : "ai"}">${m.time}</span>
                        </div>
                        <div style="font-size:12px;color:var(--fg-2);margin-top:5px">${m.text}</div>
                      </div>
                    `,
                  )
                  .join("")}
              </div>
            </div>

            <div class="col" style="gap:10px">
              <div class="row-between">
                <span style="font-size:12.5px;font-weight:600">零信任高危审批队列 (HITL)</span>
                <span class="pill-xs ${pending.length ? "warn" : "success"}">${pending.length} 待人工确认</span>
              </div>
              ${
                pending.length
                  ? pending
                      .map(
                        (ap) => `
                          <div class="hitl-card ${ap.risk === "critical" ? "critical" : ""}">
                            <div class="row-between">
                              <span class="pill-xs ${ap.risk === "critical" ? "danger" : "warn"}">${ap.risk.toUpperCase()} · ${ap.tool}</span>
                              <span style="font-size:11.5px;font-weight:600">${ap.agent}</span>
                            </div>
                            <div style="font-size:12px;color:var(--fg-2)">${ap.summary}</div>
                            <div class="mono" style="font-size:10.5px;padding:6px 8px;border-radius:8px;background:rgba(0,0,0,0.2);word-break:break-all">${ap.command}</div>
                            <div class="row" style="justify-content:flex-end">
                              <button type="button" class="btn btn-sm danger-soft" data-action="resolve-approval" data-id="${ap.id}" data-decision="rejected">拒绝</button>
                              <button type="button" class="btn btn-sm primary" data-action="resolve-approval" data-id="${ap.id}" data-decision="approved">仅本次放行</button>
                            </div>
                          </div>
                        `,
                      )
                      .join("")
                  : `<div class="card"><span class="pill-xs success">${ic("checkCircle", "xs")}全部审批已完成，零风险待办</span></div>`
              }
            </div>
          </div>
        </div>
      `;
    } else if (fin.pcTab === "settings") {
      // Full-width Role-Separated Settings (NO irrelevant right single-device Inspector!)
      mainBody = `
        <div class="col" style="gap:14px;flex:1;overflow-y:auto;max-width:860px">
          <div>
            <h2 class="page-h1">角色偏好与系统设置</h2>
            <div class="muted-sub">全局设置视图（已自动隐藏单设备配置栏）· 清晰隔离控制端 / 被控端 / 应用常规 / 诊断审计</div>
          </div>
          ${AP.renderRoleSettings(false)}
        </div>
      `;
    } else {
      // Workbench: Clean 2-Column 16:10 Live Preview Device Cards Grid (NO bottom list!)
      mainBody = `
        <div class="col" style="gap:14px;flex:1;overflow-y:auto">
          <div class="row-between">
            <div>
              <h2 class="page-h1">工作台</h2>
              <div class="muted-sub">单击卡片选中设备并联动右侧「覆写 · 遥测 · Agent」配置 · 点「全屏远控」进入沉浸画面</div>
            </div>
            <button type="button" class="btn btn-md" data-action="open-dialog" data-dialog="pair">${ic("plus", "sm")}添加设备</button>
          </div>

          <!-- 2-Column Balanced Live Preview Cards Grid -->
          <div style="display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:12px">
            ${st.hosts
              .map((h) => {
                const isSel = h.id === host.id;
                const hasOv = AP.hasOverrides(h);
                return `
                  <div class="card col" style="gap:10px;padding:12px;cursor:pointer;border:1.5px solid ${isSel ? "var(--ed-accent)" : "var(--ed-border)"};box-shadow:${isSel ? "0 0 0 3px var(--ed-accent-soft), var(--elev-raised)" : "none"};transition:border-color 150ms ease, box-shadow 150ms ease" data-action="select-host" data-val="${h.id}">
                    <div class="row-between" style="gap:6px">
                      <div class="row" style="gap:7px;min-width:0">
                        <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                        <div style="min-width:0">
                          <div style="font-size:13px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label}</div>
                          <div class="muted-sub" style="font-size:10.5px">${h.os}</div>
                        </div>
                      </div>
                      <span class="pill-xs ${h.online ? "success" : "neutral"} mono" style="height:20px;font-size:10px">${h.online ? h.rttMs + "ms" : "待机"}</span>
                    </div>

                    ${renderCardScreenPreview(h)}

                    <div class="row-between" style="gap:6px">
                      <div class="row" style="gap:5px;min-width:0">
                        ${isSel ? `<span class="pill-xs accent" style="height:20px;font-size:10px">右侧配置中</span>` : `<span class="pill-xs" style="height:20px;font-size:10px">${hasOv ? "单机覆写" : "默认配置"}</span>`}
                        <span class="mono muted-sub" style="font-size:10px">${h.agents.length} Agent</span>
                      </div>
                      ${
                        h.online
                          ? `<button type="button" class="btn btn-sm primary" style="height:28px;padding:0 11px" data-action="final-pc-connect" data-val="${h.id}">${ic("play", "xs")}全屏远控</button>`
                          : `<button type="button" class="btn btn-sm" style="height:28px;opacity:0.55;cursor:not-allowed" disabled>离线待机</button>`
                      }
                    </div>
                  </div>
                `;
              })
              .join("")}
          </div>
        </div>
      `;
    }

    const nav = [
      { id: "workbench", icon: "grid", label: "工作台" },
      { id: "topology", icon: "graph", label: "节点拓扑" },
      { id: "agents", icon: "robot", label: "Agent 协作", count: pending.length },
      { id: "settings", icon: "settings", label: "角色偏好" },
    ];

    return `
      <div class="pc-window" data-edition="f2">
        ${AP.renderPcChrome({ center: chromeCenter, right: chromeRight })}
        <div style="display:flex;flex:1;min-height:590px">
          <aside style="width:190px;flex-shrink:0;border-inline-end:1px solid var(--ed-border);padding:14px 10px;display:flex;flex-direction:column;justify-content:space-between;background:var(--ad-chrome-bg)">
            <div class="col" style="gap:4px">
              ${nav
                .map(
                  (n) => `
                    <button type="button" class="btn btn-md ${fin.pcTab === n.id ? "active-seg" : "ghost"}" style="justify-content:space-between;padding:0 11px" data-action="final-pc-tab" data-val="${n.id}">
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
          <main style="flex:1;min-width:0;padding:16px 20px;display:flex;flex-direction:column">${mainBody}</main>
          ${showInspector ? AP.renderPcDeviceInspector({ width: 248, collapsible: false }) : ""}
        </div>
      </div>
    `;
  }

  /* ─── Mobile Final Edition (Refined F1 — Zero-Ambiguity Ergonomics) ─────── */
  function renderFinalMobile() {
    const ic = AP.icon;
    const st = AP.state;
    const fin = st.final;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const pending = st.approvals.filter((a) => a.status === "pending");
    const activeSessions = fin.mobSessions;
    const remoteSess = activeSessions.find((s) => s.kind === "remote");

    let body = "";
    if (fin.mobRemote) {
      // Crystal-clear mobile immersive remote: distinguishes "← 挂起返回" (keeps session) vs "断开" (terminates)
      body = `
        <div class="remote-stage" style="min-height:430px;flex:1;border-radius:14px">
          <div class="dyn-island" style="height:30px;font-size:11px;padding:0 8px;gap:6px">
            <button type="button" class="btn ghost" style="height:22px;padding:0 5px;color:#CBD5E1;font-size:10.5px" data-action="final-mob-suspend" title="返回主页并在会话舱保留连接">
              ${ic("arrowLeft", "xs")}挂起返回
            </button>
            <span style="width:1px;height:12px;background:rgba(255,255,255,0.16)"></span>
            ${host.displays
              .map(
                (d, idx) =>
                  `<button type="button" class="btn ghost" style="height:22px;padding:0 6px;border-radius:999px;font-size:10.5px;background:${st.activeDisplay === idx ? "rgba(56,189,248,0.22)" : "transparent"};color:${st.activeDisplay === idx ? "#38BDF8" : "#CBD5E1"}" data-action="set-display" data-val="${idx}">屏${idx + 1}</button>`,
              )
              .join("")}
            <button type="button" class="btn ghost" style="height:22px;padding:0 5px;color:#F4F7FC;font-size:10.5px" data-action="open-mobile-sheet" data-val="control-center">${ic("sliders", "xs")}控制</button>
          </div>

          <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:52px 16px 16px;text-align:center">
            <div class="col" style="align-items:center;gap:6px">
              <span class="pill-xs" style="background:rgba(10,14,22,0.74);color:#38BDF8">${st.mobileOs === "ios" ? "VideoToolbox Metal 零拷贝" : "SurfaceView 硬解直出"}</span>
              <span style="font-size:12px;font-weight:500;color:#F4F7FC">${host.label}</span>
              <span style="font-size:11px;color:#CBD5E1">当前操控：${st.mobileTouchMode === "trackpad" ? "触控板指针（单指移光标）" : "屏幕直点（点哪控哪）"}</span>
              <span style="font-size:10.5px;color:#94A3B8">点「挂起返回」将保留在会话舱 · 点右下「断开」彻底结束</span>
            </div>
          </div>
          ${AP.renderTelemetryHud(host, true)}
        </div>

        <div style="display:grid;grid-template-columns:repeat(5,1fr);gap:6px">
          <button type="button" class="btn btn-sm" style="height:40px;flex-direction:column;gap:1px;padding:0;font-size:10px" data-action="toast" data-msg="已发送 Esc"><span>Esc</span></button>
          <button type="button" class="btn btn-sm" style="height:40px;flex-direction:column;gap:1px;padding:0;font-size:10px" data-action="toast" data-msg="已切换组合键">${st.mobileOs === "ios" ? "Cmd" : "Ctrl"}</button>
          <button type="button" class="btn btn-sm active-seg" style="height:40px;flex-direction:column;gap:1px;padding:0;font-size:9.5px" data-action="toggle-mobile-touch">${ic("touch", "xs")}<span>${st.mobileTouchMode === "trackpad" ? "触控板" : "直点"}</span></button>
          <button type="button" class="btn btn-sm" style="height:40px;flex-direction:column;gap:1px;padding:0;font-size:9.5px" data-action="toast" data-msg="已呼出系统软键盘">${ic("keyboard", "xs")}<span>键盘</span></button>
          <button type="button" class="btn btn-sm danger-soft" style="height:40px;flex-direction:column;gap:1px;padding:0;font-size:9.5px" data-action="final-mob-disconnect">${ic("power", "xs")}<span>断开</span></button>
        </div>
      `;
    } else if (fin.mobTab === "agents") {
      body = AP.renderMobileAgentHub();
    } else if (fin.mobTab === "sessions") {
      // Manageable Active Sessions Pod (can actually resume or terminate each session!)
      body = `
        <div class="col" style="gap:10px">
          <div class="row-between">
            <div>
              <div style="font-size:16px;font-weight:600">运行中的会话舱</div>
              <div class="muted-sub">后台保活无需重连 · 可随时切回画面或彻底关闭</div>
            </div>
            <span class="pill-xs ${activeSessions.length ? "success" : "neutral"} mono">${activeSessions.length} 个活跃</span>
          </div>

          ${
            activeSessions.length
              ? activeSessions
                  .map(
                    (s) => `
                      <div class="card hero col" style="gap:9px;padding:13px">
                        <div class="row-between">
                          <span class="pill-xs ${s.kind === "remote" ? "success" : "ai"}">${ic(s.kind === "remote" ? "monitor" : "robot", "xs")}${s.badge}</span>
                          <span class="mono muted-sub" style="font-size:10.5px">${s.meta}</span>
                        </div>
                        <div>
                          <div style="font-size:13.5px;font-weight:600">${s.title}</div>
                          <div class="muted-sub">${s.sub}</div>
                        </div>
                        <div class="row">
                          <button type="button" class="btn btn-md primary" style="flex:1;height:40px" data-action="${s.kind === "remote" ? "final-mob-connect" : "final-mob-tab"}" data-val="${s.kind === "remote" ? s.hostId : "agents"}">
                            ${ic("play", "sm")}${s.kind === "remote" ? "继续远控画面" : "查看 Agent 进度"}
                          </button>
                          <button type="button" class="btn btn-md danger-soft" style="height:40px;padding:0 12px" data-action="final-close-session" data-val="${s.id}" title="结束此挂起会话">
                            ${ic("x", "sm")}结束
                          </button>
                        </div>
                      </div>
                    `,
                  )
                  .join("")
              : `<div class="card col" style="align-items:center;padding:24px 14px;text-align:center;gap:8px">
                  <span style="color:var(--muted)">${ic("stack", "xl")}</span>
                  <div style="font-size:13.5px;font-weight:600">当前没有运行中的会话</div>
                  <div class="muted-sub">发起远控并点「挂起返回」后，会话将保活显示在这里</div>
                  <button type="button" class="btn btn-md primary" data-action="final-mob-tab" data-val="connect">去连接设备</button>
                </div>`
          }

          <button type="button" class="btn btn-md" style="width:100%" data-action="open-mobile-sheet" data-val="more-tools">
            ${ic("terminal", "sm")}打开高级工具（终端 / 端口 / 文件）
          </button>
        </div>
      `;
    } else if (fin.mobTab === "settings") {
      body = AP.renderMobileNativeSettings();
    } else {
      // Connect Tab (Refined F1 — zero ambiguity!)
      body = `
        <div class="row-between">
          <div class="row" style="gap:7px">${AP.brandLogo(22)}<span style="font-size:15.5px;font-weight:600">AetherDesk</span></div>
          <div class="row" style="gap:5px">
            <button type="button" class="btn btn-sm" style="padding:0 8px" data-action="open-mobile-sheet" data-val="more-tools" title="打开终端、端口、文件等高级工具">${ic("terminal", "xs")}工具</button>
            <button type="button" class="btn btn-sm" style="padding:0 8px" data-action="open-dialog" data-dialog="pair">${ic("scan", "xs")}扫码</button>
          </div>
        </div>

        <!-- Symmetric Primary Switch: Connect Remote vs Allow Local Host -->
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:4px;padding:3px;border-radius:11px;background:var(--surface-warm);border:1px solid var(--border-soft)">
          <button type="button" class="btn btn-sm ${fin.mobRole === "connect" ? "active-seg" : "ghost"}" style="height:34px" data-action="final-mob-role" data-val="connect">${ic("monitor", "xs")}连接远端</button>
          <button type="button" class="btn btn-sm ${fin.mobRole === "host" ? "active-seg" : "ghost"}" style="height:34px" data-action="final-mob-role" data-val="host">${ic("broadcast", "xs")}本机被控</button>
        </div>

        <!-- Live Background Session Resume Strip (only shown when a remote session is active) -->
        ${
          remoteSess
            ? `<div class="row-between" style="padding:7px 10px;border-radius:11px;border:1px solid rgba(52,211,153,0.34);background:var(--success-soft)">
                <div class="row" style="gap:7px;min-width:0">
                  <span class="status-dot online"></span>
                  <div style="min-width:0">
                    <div style="font-size:11.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">后台保持 · ${remoteSess.title}</div>
                    <div class="mono muted-sub" style="font-size:10px">${remoteSess.meta}</div>
                  </div>
                </div>
                <button type="button" class="btn btn-sm primary" style="height:26px;padding:0 9px;font-size:11px" data-action="final-mob-connect" data-val="${remoteSess.hostId}">继续</button>
              </div>`
            : ""
        }

        ${
          fin.mobRole === "host"
            ? `<div class="card hero col" style="gap:12px">
                <div class="row-between">
                  <div>
                    <div style="font-size:14.5px;font-weight:600">允许本机被远程连接</div>
                    <div class="muted-sub">${st.hostListening ? "正在等待白名单设备连接" : "已关闭，外部无法发起连接"}</div>
                  </div>
                  <button type="button" class="switch-btn" role="switch" aria-checked="${st.hostListening}" data-action="toggle-host"></button>
                </div>
                <div class="divider"></div>
                <div class="row-between">
                  <div>
                    <div class="muted-sub">本机设备识别码</div>
                    <div class="mono" style="font-size:12px;margin-top:2px">aeth_51e9a4c8…190f</div>
                  </div>
                  <button type="button" class="btn btn-sm" data-action="toast" data-msg="已复制本机设备识别码">${ic("copy", "xs")}复制</button>
                </div>
                <div class="row-between" style="padding:8px 10px;border-radius:9px;background:var(--surface-warm)">
                  <span style="font-size:11.5px;color:var(--fg-2)">${ic("shieldCheck", "xs")} 仅白名单 2 台设备可连 · 46pt 本机安全浮窗保护</span>
                </div>
                <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="open-dialog" data-dialog="pair">${ic("qr", "lg")}展示本机被控二维码</button>
              </div>`
            : `<!-- Large Unconnected Preview Hero Card -->
              <div class="card hero col" style="gap:10px;padding:13px">
                <div class="row-between">
                  <div style="min-width:0">
                    <div style="font-size:14px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${host.label}</div>
                    <div class="mono muted-sub" style="font-size:10.5px">${host.online ? `${host.pathMode} · ${host.rttMs} ms · ${hasOv ? "单机覆写" : "默认画质"}` : "当前离线待机"}</div>
                  </div>
                  <button type="button" class="btn btn-sm ghost" style="padding:0 7px" data-action="open-mobile-sheet" data-val="control-center" title="调整此设备单机覆写">${ic("sliders", "sm")}</button>
                </div>

                ${renderCardScreenPreview(host)}

                ${
                  host.online
                    ? `<button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="final-mob-connect" data-val="${host.id}">${ic("plugCharging", "lg")}进入全屏远控（${eff.quality === "CodingSharp" ? "锐利" : eff.quality === "Smooth" ? "流畅" : "省流"}）</button>`
                    : `<button type="button" class="btn btn-mobile-lg" style="width:100%;opacity:0.6;cursor:not-allowed" disabled>设备当前离线 · 暂不可连接</button>`
                }
              </div>

              <!-- All Connectable Nodes with explicit "预览中" indicator -->
              <div class="col" style="gap:6px">
                <div class="row-between" style="padding-inline:4px">
                  <span class="mob-set-group-lbl" style="padding:0">全部设备（点名称切预览 · 点连接进画面）</span>
                </div>
                <div class="mob-set-group">
                  ${st.hosts
                    .map((h) => {
                      const isPreviewing = h.id === host.id;
                      return `
                        <div class="mob-set-row" style="min-height:48px;padding:8px 11px;background:${isPreviewing ? "var(--ed-accent-soft)" : "transparent"};border-inline-start:3px solid ${isPreviewing ? "var(--ed-accent)" : "transparent"}">
                          <button type="button" class="row" style="border:0;background:transparent;cursor:pointer;flex:1;min-width:0;text-align:left;gap:8px" data-action="select-host" data-val="${h.id}">
                            <span class="status-dot ${h.online ? "online" : "offline"}"></span>
                            <div style="min-width:0">
                              <div class="row" style="gap:5px">
                                <span style="font-size:12.5px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${h.label}</span>
                                ${isPreviewing ? `<span class="pill-xs accent" style="height:17px;padding:0 5px;font-size:9.5px">预览中</span>` : ""}
                              </div>
                              <div class="mono muted-sub" style="font-size:10px">${h.online ? `${h.rttMs}ms · ${h.agents.length} 个 Agent` : "离线待机"}</div>
                            </div>
                          </button>
                          ${
                            h.online
                              ? `<button type="button" class="btn btn-sm primary" style="height:30px;padding:0 10px" data-action="final-mob-connect" data-val="${h.id}">连接</button>`
                              : `<span class="muted-sub" style="font-size:11px;padding-inline:6px">离线</span>`
                          }
                        </div>
                      `;
                    })
                    .join("")}
                </div>
              </div>`
        }
      `;
    }

    const tabs = [
      { id: "connect", icon: "monitor", label: "连接" },
      { id: "agents", icon: "robot", label: "Agent", badge: pending.length },
      { id: "sessions", icon: "stack", label: "会话舱", badge: activeSessions.length },
      { id: "settings", icon: "settings", label: "设置" },
    ];

    return `
      <div class="phone-frame" data-edition="f1">
        <div class="phone-screen">
          ${AP.renderPhoneStatus("Final")}
          <div class="phone-body">${body}</div>
          ${
            fin.mobRemote
              ? ""
              : `<nav aria-label="移动端最终版悬浮导航" style="margin:0 12px 6px;padding:5px 8px;border-radius:999px;background:var(--surface);backdrop-filter:blur(20px);border:1px solid var(--border);display:grid;grid-template-columns:repeat(4,1fr);gap:4px">
                  ${tabs
                    .map(
                      (t) => `
                        <button type="button" class="btn ghost" style="position:relative;height:40px;flex-direction:column;gap:2px;border-radius:999px;font-size:10.5px;background:${fin.mobTab === t.id ? "var(--ad-accent-soft)" : "transparent"};color:${fin.mobTab === t.id ? "var(--accent-cyan)" : "var(--muted)"}" data-action="final-mob-tab" data-val="${t.id}">
                          ${ic(t.icon, "dock")}<span>${t.label}</span>
                          ${t.badge ? `<span class="mono" style="position:absolute;top:2px;right:12px;min-width:15px;height:15px;padding:0 4px;border-radius:999px;background:${t.id === "agents" ? "var(--warn)" : "var(--success)"};color:#0A0E17;font-size:9.5px;font-weight:600;display:inline-flex;align-items:center;justify-content:center">${t.badge}</span>` : ""}
                        </button>
                      `,
                    )
                    .join("")}
                </nav>`
          }
          <div class="phone-home-bar"><span></span></div>
          ${AP.renderMobileSheet("final")}
        </div>
      </div>
    `;
  }

  AP.renderFinal = { pc: renderFinalPc, mobile: renderFinalMobile };
})();
