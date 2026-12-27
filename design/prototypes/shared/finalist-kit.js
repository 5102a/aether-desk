/* Shared Stage-2 Finalist Building Blocks (F1 / F2 / F3)
 * 1. PC Full-Window Immersive Remote Control (hides all app chrome/dock/inspector, top screen tabs OR micro floating dot)
 * 2. PC Right 3-Tab Device Inspector (覆写 / 遥测 / Agent)
 * 3. PC Interactive Multi-Device Routing Topology Graph
 * 4. Redesigned Native Mobile Grouped Settings (iOS / Android native section cards + BottomSheet drill-down)
 * 5. Mobile Active Session Switcher (Running Session Pods) & Converged "More Tools" Drawer
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  /* ─── 1. PC Full-Window Immersive Remote Control ──────────────────────────
   * Hides ALL app sidebar/dock/inspector chrome.
   * Only shows either:
   *  - Top 36px Screen/Session Switcher Tabs (with subtle "← 返回" exit dot)
   *  - Ultra-minimal floating micro-pill dot (99% pure canvas immersion)
   */
  AP.renderPcImmersiveRemote = function (opts) {
    const ic = AP.icon;
    const st = AP.state;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const edition = opts.edition || "f1";
    const backLabel = opts.backLabel || "返回工作台";
    const exitAction = opts.exitAction;
    const allowHostTabs = Boolean(opts.allowHostTabs);
    const isMicroDot = st.immersiveMinimalDot;
    const onlineHosts = st.hosts.filter((h) => h.online);

    const screenTabs = host.displays
      .map(
        (d, idx) => `
          <button type="button" data-action="set-display" data-val="${idx}"
            style="height:28px;padding:0 10px;border-radius:8px 8px 0 0;margin-top:8px;border:1px solid ${st.activeDisplay === idx ? "rgba(255,255,255,0.22)" : "transparent"};border-bottom:0;background:${st.activeDisplay === idx ? "#091325" : "transparent"};color:${st.activeDisplay === idx ? "#F4F7FC" : "rgba(203,213,225,0.72)"};font-size:11.5px;font-weight:500;display:inline-flex;align-items:center;gap:5px;cursor:pointer;white-space:nowrap">
            ${ic("monitor", "xs")}
            <span>${d.split("·")[0].trim()}</span>
            <span class="mono" style="font-size:10px;opacity:.7">${d.split("·")[1] ? d.split("·")[1].trim().split(" ")[0] : ""}</span>
          </button>
        `,
      )
      .join("");

    const multiHostStrip = allowHostTabs
      ? `<div class="row" style="gap:3px;margin-inline-start:6px;padding-inline-start:8px;border-inline-start:1px solid rgba(255,255,255,0.14)">
          ${onlineHosts
            .map(
              (h) => `
                <button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 7px;font-size:10.5px;color:${h.id === host.id ? "#38BDF8" : "rgba(203,213,225,0.72)"};background:${h.id === host.id ? "rgba(56,189,248,0.14)" : "transparent"}" data-action="select-host" data-val="${h.id}">
                  ${h.label.split(" ")[0]}
                </button>
              `,
            )
            .join("")}
        </div>`
      : "";

    const isMac = st.pcOs === "macos";

    const immersiveTopbar = isMicroDot
      ? ""
      : `
        <header class="win-chrome" style="background:rgba(8,13,24,0.96);border-bottom:1px solid rgba(255,255,255,0.12);color:#F4F7FC">
          <div class="win-chrome-left" style="gap:6px">
            ${
              isMac
                ? `<div class="mac-lights" aria-hidden="true"><span style="background:#FB7185"></span><span style="background:#FBBF24"></span><span style="background:#34D399"></span></div>`
                : ""
            }
            <button type="button" class="btn btn-sm ghost" style="height:24px;padding:0 8px;color:#CBD5E1;font-size:11.5px" data-action="${exitAction}" data-val="false" title="${backLabel}">
              ${ic("arrowLeft", "xs")}<span>${backLabel}</span>
            </button>
            <div style="width:1px;height:14px;background:rgba(255,255,255,0.14)"></div>
            <span class="status-dot online"></span>
            <span style="font-size:11.5px;font-weight:600;color:#F4F7FC">${host.label.split(" ")[0]}</span>
          </div>

          <div class="win-chrome-center" style="justify-content:flex-start;padding-inline:8px;overflow-x:auto">
            <div class="row" style="gap:3px">
              ${screenTabs}
              ${multiHostStrip}
            </div>
          </div>

          <div class="win-chrome-right" style="gap:5px">
            <span class="pill-xs success mono" style="height:20px;background:rgba(52,211,153,0.14);border-color:rgba(52,211,153,0.34);color:#34D399">${host.rttMs}ms · ${host.fps}fps</span>
            <button type="button" class="btn btn-sm ghost" style="height:24px;padding:0 7px;color:#E2E8F0;font-size:11px" data-action="open-dialog" data-dialog="control-center" title="单机覆写与画质控制">
              ${ic("sliders", "xs")}${hasOv ? "覆写中" : "控制"}
            </button>
            <button type="button" class="btn btn-sm ghost" style="height:24px;padding:0 7px;color:#93C5FD;font-size:11px" data-action="toggle-immersive-dot" title="收起顶栏为极简悬浮微点">
              ${ic("collapse", "xs")}收起顶栏
            </button>
            <button type="button" class="btn btn-sm danger-soft" style="height:24px;padding:0 8px;font-size:11px" data-action="${exitAction}" data-val="false">
              ${ic("power", "xs")}退出
            </button>
          </div>
        </header>
      `;

    return `
      <div class="pc-window surface-always-dark" data-edition="${edition}" style="background:#070D19;border-color:rgba(255,255,255,0.16)">
        ${immersiveTopbar}
        <div class="remote-stage" style="flex:1;min-height:${isMicroDot ? "620px" : "584px"};border-radius:0;border:0">
          ${
            isMicroDot
              ? `
                <!-- Ultra-minimal top floating control dot (99% pure canvas immersion) -->
                <div class="dyn-island" style="top:8px;height:30px;padding:0 8px;gap:6px;font-size:11.5px">
                  <button type="button" class="btn ghost" style="height:22px;padding:0 6px;color:#CBD5E1;font-size:11px" data-action="${exitAction}" data-val="false" title="${backLabel}">
                    ${ic("arrowLeft", "xs")}返回
                  </button>
                  <span style="width:1px;height:12px;background:rgba(255,255,255,0.16)"></span>
                  ${host.displays
                    .map(
                      (d, idx) =>
                        `<button type="button" class="btn ghost" style="height:22px;padding:0 6px;border-radius:999px;font-size:11px;background:${st.activeDisplay === idx ? "rgba(56,189,248,0.22)" : "transparent"};color:${st.activeDisplay === idx ? "#38BDF8" : "#CBD5E1"}" data-action="set-display" data-val="${idx}">屏${idx + 1}</button>`,
                    )
                    .join("")}
                  <button type="button" class="btn ghost" style="height:22px;padding:0 6px;color:#F4F7FC;font-size:11px" data-action="open-dialog" data-dialog="control-center">${ic("sliders", "xs")}</button>
                  <button type="button" class="btn ghost" style="height:22px;padding:0 6px;color:#93C5FD;font-size:11px" data-action="toggle-immersive-dot" title="展开顶部屏幕切换栏">${ic("expand", "xs")}顶栏</button>
                  <button type="button" class="btn ghost" style="height:22px;padding:0 6px;color:#FB7185;font-size:11px" data-action="${exitAction}" data-val="false">${ic("power", "xs")}</button>
                </div>
              `
              : ""
          }

          <!-- Pure Remote Desktop Canvas Mockup (100% app-wide immersion, zero surrounding app UI) -->
          <div class="remote-mock-desktop" style="padding:${isMicroDot ? "56px" : "24px"} 24px 24px;grid-template-columns:1.25fr 0.75fr">
            <div class="remote-mock-win col" style="gap:8px;padding:14px 16px">
              <div class="row-between">
                <span style="font-size:12.5px;font-weight:600;color:#F4F7FC">${ic("monitor", "sm")} 全应用沉浸远控中 · ${host.label}</span>
                <span class="pill-xs ${eff.privacy ? "warn" : "success"}">${eff.privacy ? "防窥黑屏已开启" : "远端屏幕可见"}</span>
              </div>
              <div class="mono" style="font-size:11px;color:#38BDF8">${host.displays[st.activeDisplay] || host.displays[0]} · ${host.codec} Zero-Copy wgpu</div>
              <div style="font-size:11.5px;color:#CBD5E1;line-height:1.55">
                应用自身的侧栏、设备列表和右侧 Inspector 已全部隐藏，100% 空间归还给远端桌面。
                通过顶部融合标签可零延迟切换屏幕，或点「收起顶栏」缩成极简悬浮微点；随时点击左上「返回」即可回到工作台。
              </div>
              <div class="row" style="gap:6px;flex-wrap:wrap;margin-top:4px">
                <span class="pill-xs" style="background:rgba(255,255,255,0.08);color:#F4F7FC">${hasOv ? "已启用单机覆写" : "沿用被控默认"} · ${eff.quality}</span>
                <span class="pill-xs" style="background:rgba(255,255,255,0.08);color:#34D399">top_inset_px: ${isMicroDot ? "0 (99% 纯画幅)" : "36 (零遮挡远端菜单)"}</span>
              </div>
            </div>

            <div class="remote-mock-win col" style="gap:8px;padding:14px 16px">
              <div class="row-between">
                <span style="font-size:12px;font-weight:600;color:#F4F7FC">${ic("terminal", "sm")} 远端 IDE / 终端画面</span>
                <span class="mono" style="font-size:10px;color:#94A3B8">60 fps</span>
              </div>
              <div class="mono" style="font-size:10.5px;color:#86EFAC;line-height:1.55">
                $ cargo test --workspace --locked<br/>
                running 42 tests ... ok<br/>
                $ aether-gw peer status<br/>
                P2P UDP direct · Noise_IK E2EE
              </div>
              <div style="font-size:10.5px;color:#94A3B8;margin-top:auto">
                右侧悬浮的 46pt 品牌图标为被控端本机独享安全小浮窗（可点击演示）。
              </div>
            </div>
          </div>

          ${AP.renderSafetyOrb()}
          ${AP.renderTelemetryHud(host, false)}
        </div>
      </div>
    `;
  };

  /* ─── 2. PC Right 3-Tab Device Inspector (覆写 / 遥测 / Agent) ──────────── */
  AP.renderPcDeviceInspector = function (opts) {
    const ic = AP.icon;
    const st = AP.state;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const tab = st.inspectorTab;
    const width = (opts && opts.width) || 256;
    const collapsible = Boolean(opts && opts.collapsible);
    const hostApprovals = st.approvals.filter(
      (a) => a.status === "pending" && a.hostLabel === host.label,
    );
    const anyApprovals = st.approvals.filter((a) => a.status === "pending");

    let body = "";
    if (tab === "overrides") {
      body = `
        <div class="col" style="gap:9px;font-size:12px">
          <div class="row-between">
            <span class="pill-xs ${hasOv ? "accent" : "neutral"}">${ic("faders", "xs")}${hasOv ? "单机覆写生效中" : "沿用被控端默认"}</span>
            ${hasOv ? `<button type="button" class="btn btn-sm ghost" style="height:22px;padding:0 6px;font-size:11px" data-action="reset-overrides">重置</button>` : ""}
          </div>
          <div class="muted-sub" style="font-size:11px">以下修改仅保存在控制端针对「${host.label.split(" ")[0]}」的专属配置，绝不修改被控端默认设置。</div>
          <div class="divider"></div>
          <div class="row-between"><span>防窥黑屏（锁远端键鼠）</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.privacy}" data-action="toggle-override" data-key="privacy"></button></div>
          <div class="row-between"><span>只读观察模式</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.readOnly}" data-action="toggle-override" data-key="readOnly"></button></div>
          <div class="row-between"><span>远端音频回传</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.audio}" data-action="toggle-override" data-key="audio"></button></div>
          <div class="row-between"><span>双向剪贴板</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.clipboard}" data-action="toggle-override" data-key="clipboard"></button></div>
          <div class="divider"></div>
          <div class="col" style="gap:5px">
            <span class="muted-sub">画质与编码策略</span>
            <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:4px">
              ${[
                ["Smooth", "流畅"],
                ["CodingSharp", "锐利"],
                ["BandwidthSaver", "省流"],
              ]
                .map(
                  ([q, lbl]) =>
                    `<button type="button" class="btn btn-sm ${eff.quality === q ? "active-seg" : ""}" style="padding:0;font-size:11.5px" data-action="set-override" data-key="quality" data-val="${q}">${lbl}</button>`,
                )
                .join("")}
            </div>
          </div>
          <div class="col" style="gap:5px">
            <span class="muted-sub">远控进入形态</span>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:4px">
              <button type="button" class="btn btn-sm ${!st.immersiveMinimalDot ? "active-seg" : ""}" style="padding:0;font-size:11px" data-action="set-immersive-dot" data-val="false">顶栏切屏</button>
              <button type="button" class="btn btn-sm ${st.immersiveMinimalDot ? "active-seg" : ""}" style="padding:0;font-size:11px" data-action="set-immersive-dot" data-val="true">极简微点</button>
            </div>
          </div>
        </div>
      `;
    } else if (tab === "telemetry") {
      body = `
        <div class="col" style="gap:8px;font-size:11.5px">
          <div class="card surface-always-dark mono col" style="gap:5px;padding:10px 11px;font-size:11px">
            <div class="row-between"><span style="color:#94A3B8">链路路径</span><span style="color:#34D399">${host.pathMode}</span></div>
            <div class="row-between"><span style="color:#94A3B8">端到端 RTT</span><span>${host.rttMs ?? "--"} ms</span></div>
            <div class="row-between"><span style="color:#94A3B8">目标帧率</span><span>${host.fps} / ${eff.fps} fps</span></div>
            <div class="row-between"><span style="color:#94A3B8">实时码率</span><span>${AP.fmtBitrate(host.bitrateKbps)}</span></div>
            <div class="row-between"><span style="color:#94A3B8">硬解引擎</span><span>${host.codec}</span></div>
            <div class="row-between"><span style="color:#94A3B8">加密协议</span><span style="color:#38BDF8">Noise_IK</span></div>
          </div>
          <div class="row-between">
            <span>远控右下角 8 行遥测卡</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${st.telemetryVisible}" data-action="toggle-telemetry"></button>
          </div>
          <div class="divider"></div>
          <div class="col" style="gap:4px">
            <span class="muted-sub">可用屏幕 (${host.displays.length})</span>
            ${host.displays
              .map(
                (d, idx) =>
                  `<button type="button" class="btn btn-sm ${st.activeDisplay === idx ? "active-seg" : ""}" style="justify-content:flex-start;font-size:11px" data-action="set-display" data-val="${idx}">${ic("monitor", "xs")}${d}</button>`,
              )
              .join("")}
          </div>
          <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="safety-orb">${ic("shieldCheck", "xs")}演示 46pt 被控安全浮窗</button>
        </div>
      `;
    } else {
      const appr = hostApprovals[0] || anyApprovals[0];
      body = `
        <div class="col" style="gap:8px;font-size:11.5px">
          <div class="row-between">
            <span class="muted-sub">此节点运行中的 Agent</span>
            <span class="pill-xs ai">${host.agents.length} 在线</span>
          </div>
          ${host.agents
            .map(
              (a) => `
                <div class="card row-between" style="padding:8px 10px">
                  <div class="row" style="gap:6px">${ic("robot", "sm")}<div><div style="font-size:12px;font-weight:600">${a}</div><div class="muted-sub" style="font-size:10.5px">A2A E2EE 就绪</div></div></div>
                  <span class="status-dot online"></span>
                </div>
              `,
            )
            .join("")}
          ${
            appr
              ? `<div class="hitl-card ${appr.risk === "critical" ? "critical" : ""}" style="padding:10px">
                  <div class="row-between"><span class="pill-xs ${appr.risk === "critical" ? "danger" : "warn"}">待审 · ${appr.tool}</span></div>
                  <div style="font-size:11px;color:var(--fg-2)">${appr.summary}</div>
                  <div class="row">
                    <button type="button" class="btn btn-sm danger-soft" style="flex:1" data-action="resolve-approval" data-id="${appr.id}" data-decision="rejected">拒绝</button>
                    <button type="button" class="btn btn-sm primary" style="flex:1" data-action="resolve-approval" data-id="${appr.id}" data-decision="approved">放行</button>
                  </div>
                </div>`
              : `<div class="card" style="padding:9px 10px"><span class="pill-xs success">${ic("checkCircle", "xs")}该节点零待审高危操作</span></div>`
          }
          <button type="button" class="btn btn-sm primary" style="width:100%" data-action="dispatch-agent">${ic("sparkle", "xs")}向 ${host.label.split(" ")[0]} 派发任务</button>
        </div>
      `;
    }

    return `
      <aside style="width:${width}px;flex-shrink:0;border-inline-start:1px solid var(--ed-border, var(--border));padding:12px;display:flex;flex-direction:column;gap:10px;background:var(--ad-chrome-bg)">
        <div class="row-between">
          <div style="min-width:0">
            <div style="font-size:12.5px;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${host.label}</div>
            <div class="mono muted-sub" style="font-size:10.5px">${AP.shortId(host.endpointId)}</div>
          </div>
          ${
            collapsible
              ? `<button type="button" class="btn btn-sm ghost" style="width:26px;height:26px;padding:0" data-action="f2-toggle-inspector" title="收起右侧检查器">${ic("sidebar", "sm")}</button>`
              : `<span class="status-dot ${host.online ? "online" : "offline"}"></span>`
          }
        </div>

        <!-- 3-Tab Inspector Bar: 覆写 · 遥测 · Agent -->
        <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:4px;padding:3px;border-radius:9px;background:var(--surface-warm);border:1px solid var(--border-soft)">
          ${[
            ["overrides", "覆写"],
            ["telemetry", "遥测"],
            ["agent", anyApprovals.length ? `Agent(${anyApprovals.length})` : "Agent"],
          ]
            .map(
              ([id, lbl]) =>
                `<button type="button" class="btn btn-sm ${tab === id ? "active-seg" : "ghost"}" style="height:26px;padding:0;font-size:11.5px" data-action="set-inspector-tab" data-val="${id}">${lbl}</button>`,
            )
            .join("")}
        </div>

        <div style="flex:1;overflow-y:auto">${body}</div>
      </aside>
    `;
  };

  /* ─── 3. PC Interactive Routing Topology Canvas ────────────────────────── */
  AP.renderPcTopologyGraph = function (opts) {
    const ic = AP.icon;
    const st = AP.state;
    const host = AP.getSelectedHost();
    const minHeight = (opts && opts.minHeight) || 300;
    const nodeCoords = {
      "host-macbook": { x: 20, y: 24 },
      "host-4090": { x: 78, y: 24 },
      "host-thinkpad": { x: 22, y: 78 },
      "host-android": { x: 78, y: 78 },
    };

    return `
      <div class="card" style="position:relative;min-height:${minHeight}px;flex:1;overflow:hidden;background:radial-gradient(circle at 50% 50%, rgba(56,189,248,0.14), transparent 56%), var(--ed-surface, var(--surface))">
        <svg viewBox="0 0 100 100" preserveAspectRatio="none" style="position:absolute;inset:0;width:100%;height:100%;pointer-events:none" aria-hidden="true">
          <line x1="50" y1="50" x2="20" y2="24" stroke="rgba(52,211,153,0.6)" stroke-width="0.65" />
          <line x1="50" y1="50" x2="78" y2="24" stroke="rgba(129,140,248,0.75)" stroke-width="0.7" />
          <line x1="50" y1="50" x2="22" y2="78" stroke="rgba(56,189,248,0.52)" stroke-width="0.55" stroke-dasharray="2 1.2" />
          <line x1="50" y1="50" x2="78" y2="78" stroke="rgba(148,163,184,0.34)" stroke-width="0.45" stroke-dasharray="1 1.5" />
        </svg>

        <div style="position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);padding:8px 13px;border-radius:999px;background:var(--ad-chrome-bg);border:1.5px solid var(--ed-accent-border, var(--ad-accent-border));box-shadow:var(--elev-raised);display:flex;align-items:center;gap:8px;z-index:2">
          ${AP.brandLogo(20)}
          <div>
            <div style="font-size:11.5px;font-weight:600">本机零信任网关</div>
            <div class="mono muted-sub" style="font-size:10px">Iroh QUIC · A2A Mesh</div>
          </div>
        </div>

        ${st.hosts
          .map((h) => {
            const pos = nodeCoords[h.id];
            const isSel = h.id === host.id;
            const hasPending = st.approvals.some((a) => a.status === "pending" && a.hostLabel === h.label);
            return `
              <button type="button" data-action="select-host" data-val="${h.id}"
                style="position:absolute;left:${pos.x}%;top:${pos.y}%;transform:translate(-50%,-50%);z-index:3;width:162px;padding:9px 10px;border-radius:12px;text-align:left;cursor:pointer;border:1.5px solid ${isSel ? "var(--ed-accent, var(--accent-cyan))" : "var(--ed-border, var(--border))"};background:${isSel ? "var(--ed-accent-soft, var(--ad-accent-soft))" : "var(--surface-elevated)"};box-shadow:var(--elev-raised);display:flex;flex-direction:column;gap:3px">
                <div class="row-between">
                  <span class="row" style="gap:5px"><span class="status-dot ${h.online ? "online" : "offline"}"></span><span style="font-size:11.5px;font-weight:600">${h.label.split(" ")[0]}</span></span>
                  ${hasPending ? `<span class="pill-xs warn" style="height:18px;padding:0 5px;font-size:9.5px">待审</span>` : `<span class="mono" style="font-size:10px;color:${h.online ? "var(--success)" : "var(--meta)"}">${h.online ? h.rttMs + "ms" : "待机"}</span>`}
                </div>
                <div class="mono muted-sub" style="font-size:10px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${ic("robot", "xs")} ${h.agents.join(" · ")}</div>
              </button>
            `;
          })
          .join("")}
      </div>
    `;
  };

  /* ─── 4. Redesigned Native Mobile Grouped Settings (iOS / Android Grade) ──
   * Zero cramped horizontal pills! Clean grouped section cards with:
   * - Icon + Title + Subtitle/Current value + Right Toggle or Disclosure Caret (>)
   * - Secondary details open smoothly in native-feel BottomSheets
   * - Low-frequency/hard-on-phone power tools cleanly tucked in "高级与更多工具"
   */
  AP.renderMobileNativeSettings = function () {
    const ic = AP.icon;
    const st = AP.state;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);
    const touchLbl = st.mobileTouchMode === "trackpad" ? "触控板指针" : "屏幕直点";

    const rowBtn = (iconName, title, sub, rightHtml, action, val) => `
      <button type="button" class="mob-set-row" data-action="${action}" ${val ? `data-val="${val}"` : ""}>
        <span class="mob-set-icon">${ic(iconName, "md")}</span>
        <span class="mob-set-text">
          <span class="mob-set-title">${title}</span>
          ${sub ? `<span class="mob-set-sub">${sub}</span>` : ""}
        </span>
        <span class="mob-set-right">${rightHtml}</span>
      </button>
    `;

    const rowSwitch = (iconName, title, sub, checked, action, key) => `
      <div class="mob-set-row">
        <span class="mob-set-icon">${ic(iconName, "md")}</span>
        <span class="mob-set-text">
          <span class="mob-set-title">${title}</span>
          ${sub ? `<span class="mob-set-sub">${sub}</span>` : ""}
        </span>
        <button type="button" class="switch-btn" role="switch" aria-checked="${checked}" data-action="${action}" ${key ? `data-key="${key}"` : ""}></button>
      </div>
    `;

    return `
      <div class="col" style="gap:14px">
        <!-- Profile / Device Identity Card -->
        <div class="card row-between" style="padding:12px 14px">
          <div class="row" style="gap:10px;min-width:0">
            ${AP.brandLogo(34)}
            <div style="min-width:0">
              <div style="font-size:13.5px;font-weight:600">本机移动节点 · ${st.mobileOs === "ios" ? "iPhone" : "Pixel 9"}</div>
              <div class="mono muted-sub" style="font-size:11px">ID: aeth_51e9…190f · E2EE</div>
            </div>
          </div>
          <button type="button" class="btn btn-sm" data-action="open-dialog" data-dialog="pair">${ic("qr", "sm")}名片</button>
        </div>

        <!-- Group 1: Viewer (控制端体验) -->
        <div class="col" style="gap:6px">
          <div class="mob-set-group-lbl">控制端（Viewer · 连接他人时生效）</div>
          <div class="mob-set-group">
            ${rowBtn("touch", "操控手势模式", "远控画面交互方式", `<span class="mob-set-val">${touchLbl}</span>${ic("caretRight", "sm")}`, "toggle-mobile-touch")}
            ${rowBtn("sliders", "单机覆写与画质", `${host.label.split(" ")[0]} · ${hasOv ? "已启用覆写" : "沿用被控默认"}`, `<span class="mob-set-val">${eff.quality === "CodingSharp" ? "锐利" : eff.quality === "Smooth" ? "流畅" : "省流"}</span>${ic("caretRight", "sm")}`, "open-mobile-sheet", "control-center")}
            ${rowSwitch("pulse", "远控右下角遥测卡", "8 行半透明延迟与帧率监控（不挡点击）", st.telemetryVisible, "toggle-telemetry")}
          </div>
        </div>

        <!-- Group 2: Host (被控端安全) -->
        <div class="col" style="gap:6px">
          <div class="mob-set-group-lbl">被控端（Host · 仅影响本机被连接）</div>
          <div class="mob-set-group">
            ${rowSwitch("broadcast", "允许本机被远程连接", st.mobileOs === "ios" ? "ReplayKit 屏幕共享模式" : "MediaProjection + 无障碍隔离", st.hostListening, "toggle-host")}
            ${rowSwitch("shieldCheck", "被控安全小浮窗", "仅本机物理触控可操作，随时强制断开", st.safetyOrbEnabled, "toggle-safety-orb")}
            ${rowBtn("key", "允许连接本机的设备", "核对设备 ID、确认或解除本机配对", `<span class="mob-set-val">2 台</span>${ic("caretRight", "sm")}`, "open-mobile-sheet", "whitelist")}
          </div>
        </div>

        <!-- Group 3: AI Agent Governance -->
        <div class="col" style="gap:6px">
          <div class="mob-set-group-lbl">AI Agent 协作与安全审批</div>
          <div class="mob-set-group">
            ${rowSwitch("robot", "高危命令需手机确认", "远程执行 Shell 或改路由前弹出审批卡", st.hitlStrict, "toggle-hitl-strict")}
            ${rowBtn("graph", "跨设备 Agent 自动发现", "自动发现同网及公网的 Codex / Claude", `<span class="mob-set-val">已开启</span>${ic("caretRight", "sm")}`, "toast", "当前已自动发现 3 台在线设备的 5 个 Agent")}
          </div>
        </div>

        <!-- Group 4: Appearance & Converged Low-Freq Tools -->
        <div class="col" style="gap:6px">
          <div class="mob-set-group-lbl">外观与高级工具</div>
          <div class="mob-set-group">
            ${rowBtn(st.theme === "dark" ? "moon" : "sun", "外观主题", "瓷白浅色 / 深空暗色双模式切换", `<span class="mob-set-val">${st.theme === "dark" ? "深空暗色" : "瓷白浅色"}</span>${ic("caretRight", "sm")}`, "toggle-theme")}
            ${rowBtn("terminal", "高级工具（低频收纳）", "PTY 终端 · 端口转发 · 远程文件 · 诊断包", `${ic("caretRight", "sm")}`, "open-mobile-sheet", "more-tools")}
          </div>
        </div>
      </div>
    `;
  };

  /* ─── 5. Mobile Active Sessions Pod (运行中的会话舱) ────────────────────── */
  AP.renderMobileSessionPods = function (onEnterRemoteAction) {
    const ic = AP.icon;
    const st = AP.state;
    const pending = st.approvals.filter((a) => a.status === "pending");

    return `
      <div class="col" style="gap:10px">
        <div class="row-between">
          <div>
            <div style="font-size:15px;font-weight:600">运行中的会话舱</div>
            <div class="muted-sub">后台热挂起 0 断连 · 点选任意会话立即接管</div>
          </div>
          <span class="pill-xs success mono">2 活跃</span>
        </div>

        <div class="card hero col" style="gap:10px;padding:14px">
          <div class="row-between">
            <span class="pill-xs success">${ic("monitor", "xs")}远控热挂起 · 屏${st.activeDisplay + 1}</span>
            <span class="mono" style="font-size:11px;color:var(--success)">4.8 ms · 60fps</span>
          </div>
          <div>
            <div style="font-size:14px;font-weight:600">Studio MacBook Pro M4</div>
            <div class="muted-sub">HEVC HW · 单机覆写生效中</div>
          </div>
          <div class="row">
            <button type="button" class="btn btn-mobile-lg primary" style="flex:1;height:42px" data-action="${onEnterRemoteAction}" data-val="host-macbook">${ic("play", "sm")}回到远控画面</button>
            <button type="button" class="btn btn-md" style="height:42px" data-action="open-mobile-sheet" data-val="control-center">${ic("sliders", "sm")}</button>
          </div>
        </div>

        <div class="card col" style="gap:8px">
          <div class="row-between">
            <span class="pill-xs ai">${ic("robot", "xs")}Agent 协同会话</span>
            <span class="pill-xs ${pending.length ? "warn" : "success"}">${pending.length ? pending.length + " 待审" : "运行中"}</span>
          </div>
          <div style="font-size:13px;font-weight:600">Codex-Architect @ Lab-4090</div>
          <div class="muted-sub">4 个工作树体检完成 · 等待重启 worker 人工确认</div>
        </div>

        <button type="button" class="btn btn-md" style="width:100%" data-action="open-mobile-sheet" data-val="more-tools">
          ${ic("terminal", "sm")}打开更多工具（PTY 终端 / 端口 / 文件）
        </button>
      </div>
    `;
  };

  /* ─── 6. Mobile Dedicated Agent View (独立重点板块，不抢首页) ───────────── */
  AP.renderMobileAgentHub = function () {
    const ic = AP.icon;
    const st = AP.state;
    const pending = st.approvals.filter((a) => a.status === "pending");

    return `
      <div class="col" style="gap:10px">
        <div class="row-between">
          <div>
            <div style="font-size:16px;font-weight:600">Agent 协同中心</div>
            <div class="muted-sub">跨设备发现 Codex / Claude / Antigravity 与零信任审批</div>
          </div>
          <button type="button" class="btn btn-sm ai-soft" data-action="dispatch-agent">${ic("sparkle", "xs")}派发</button>
        </div>

        ${
          pending.length
            ? pending
                .map(
                  (ap) => `
                    <div class="hitl-card ${ap.risk === "critical" ? "critical" : ""}">
                      <div class="row-between">
                        <span class="pill-xs ${ap.risk === "critical" ? "danger" : "warn"}">${ic("shieldWarn", "xs")}高危确认 · ${ap.tool}</span>
                        <span class="muted-sub" style="font-size:10.5px">${ap.agent}</span>
                      </div>
                      <div style="font-size:12px;font-weight:500">${ap.summary}</div>
                      <div class="mono" style="font-size:10px;padding:6px 8px;border-radius:8px;background:rgba(0,0,0,0.22);word-break:break-all">${ap.command}</div>
                      <div class="row">
                        <button type="button" class="btn btn-md danger-soft" style="flex:1;height:40px" data-action="resolve-approval" data-id="${ap.id}" data-decision="rejected">拒绝</button>
                        <button type="button" class="btn btn-md primary" style="flex:1;height:40px" data-action="resolve-approval" data-id="${ap.id}" data-decision="approved">放行一次</button>
                      </div>
                    </div>
                  `,
                )
                .join("")
            : `<div class="card row-between"><span class="pill-xs success">${ic("checkCircle", "xs")}零待办审批</span><span class="muted-sub">所有 Agent 均在安全边界内运行</span></div>`
        }

        <div class="col" style="gap:8px">
          <div class="mob-set-group-lbl">实时协同动态</div>
          ${st.agentMessages
            .map(
              (m) => `
                <div class="card col" style="gap:4px;padding:11px 12px">
                  <div class="row-between"><span style="font-size:12px;font-weight:600;color:var(--ai-accent)">${m.from}</span><span class="mono muted-sub" style="font-size:10px">${m.time}</span></div>
                  <div style="font-size:11.5px;color:var(--fg-2)">${m.text}</div>
                </div>
              `,
            )
            .join("")}
        </div>
      </div>
    `;
  };

  /* ─── 7. Mobile Immersive Remote Screen ─────────────────────────────────── */
  AP.renderMobileImmersiveRemote = function (exitAction) {
    const ic = AP.icon;
    const st = AP.state;
    const host = AP.getSelectedHost();
    return `
      <div class="remote-stage" style="min-height:430px;flex:1;border-radius:14px">
        <div class="dyn-island" style="height:28px;font-size:11px;padding:0 8px;gap:6px">
          <button type="button" class="btn ghost" style="height:20px;padding:0 4px;color:#CBD5E1;font-size:10.5px" data-action="${exitAction}" data-val="false">${ic("arrowLeft", "xs")}返回</button>
          <span style="color:#F4F7FC">${host.label.split(" ")[0]} · 屏${st.activeDisplay + 1}</span>
          <span class="mono" style="color:#34D399">${host.rttMs}ms</span>
          <button type="button" class="btn ghost" style="height:20px;padding:0 4px;color:#38BDF8" data-action="open-mobile-sheet" data-val="control-center">${ic("sliders", "xs")}</button>
        </div>
        <div style="flex:1;display:flex;align-items:center;justify-content:center;padding:48px 16px 16px;text-align:center">
          <div class="col" style="align-items:center;gap:6px">
            <span class="pill-xs" style="background:rgba(10,14,22,0.72);color:#38BDF8">${st.mobileOs === "ios" ? "VideoToolbox Metal 零拷贝" : "SurfaceView 硬解直出"}</span>
            <span style="font-size:11.5px;color:#CBD5E1">当前模式：${st.mobileTouchMode === "trackpad" ? "触控板指针" : "屏幕直点"} · 点顶部「返回」后台保活会话</span>
          </div>
        </div>
        ${AP.renderTelemetryHud(host, true)}
      </div>
      <div style="display:grid;grid-template-columns:repeat(5,1fr);gap:6px">
        <button type="button" class="btn btn-sm" style="height:36px;padding:0" data-action="toast" data-msg="已发送 Esc">Esc</button>
        <button type="button" class="btn btn-sm" style="height:36px;padding:0" data-action="toast" data-msg="已切换修饰键">${st.mobileOs === "ios" ? "Cmd" : "Ctrl"}</button>
        <button type="button" class="btn btn-sm" style="height:36px;padding:0" data-action="toggle-mobile-touch" title="切换触控板/直点">${ic("touch", "sm")}</button>
        <button type="button" class="btn btn-sm" style="height:36px;padding:0" data-action="toast" data-msg="呼出系统键盘">${ic("keyboard", "sm")}</button>
        <button type="button" class="btn btn-sm active-seg" style="height:36px;padding:0" data-action="open-mobile-sheet" data-val="control-center">${ic("sliders", "sm")}</button>
      </div>
    `;
  };
})();
