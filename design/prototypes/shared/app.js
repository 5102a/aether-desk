/* Main Interactive Controller for AetherDesk v2.0 Prototype Studio
 * Handles <meta name="color-scheme"> syncing, WCAG 1.4.1 tablist, native <dialog closedby="any">
 * with Safari bounding-box fallback, mobile BottomSheet, Ctrl+K command palette, and live state updates.
 */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});
  let toastTimer = null;

  AP.showToast = function (msg) {
    const el = document.getElementById("studioToast");
    if (!el) return;
    el.innerHTML = `${AP.icon("checkCircle", "sm")}<span>${msg}</span>`;
    el.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove("show"), 2400);
  };

  /* Mobile BottomSheet Overlay rendered inside Phone Screen */
  AP.renderMobileSheet = function () {
    const sheet = AP.state.mobileSheet;
    if (!sheet) return "";
    const ic = AP.icon;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);

    let inner = "";
    if (sheet === "whitelist") {
      inner = `
        <div class="row-between"><span style="font-size:14px;font-weight:600">${ic("key", "sm")} 被控授权白名单（2 台）</span><button type="button" class="btn btn-sm ghost" data-action="close-mobile-sheet">${ic("x", "sm")}</button></div>
        <div class="muted-sub">仅以下已验证 Ed25519 公钥的设备可向本机发起远程连接</div>
        <div class="mob-set-group">
          <div class="mob-set-row">
            <span class="mob-set-icon">${ic("laptop", "sm")}</span>
            <span class="mob-set-text"><span class="mob-set-title">Studio MacBook Pro M4</span><span class="mob-set-sub mono">aeth_9f2a…d391 · 允许远控+文件</span></span>
            <span class="pill-xs success">已授权</span>
          </div>
          <div class="mob-set-row">
            <span class="mob-set-icon">${ic("desktop", "sm")}</span>
            <span class="mob-set-text"><span class="mob-set-title">Lab-4090 Ubuntu Workstation</span><span class="mob-set-sub mono">aeth_3d81…e512 · 仅允许观察</span></span>
            <span class="pill-xs accent">只读</span>
          </div>
        </div>
        <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="open-dialog" data-dialog="pair">${ic("plus", "md")}扫码新增授权设备</button>
      `;
    } else if (sheet === "more-tools") {
      inner = `
        <div class="row-between"><span style="font-size:14px;font-weight:600">${ic("terminal", "sm")} 更多高级工具（低频收敛区）</span><button type="button" class="btn btn-sm ghost" data-action="close-mobile-sheet">${ic("x", "sm")}</button></div>
        <div class="muted-sub">手机端低频/重度工具集中收纳于此，保持首页与日常连接清爽专注</div>
        <div class="mob-set-group">
          <button type="button" class="mob-set-row" data-action="run-pty-cmd">
            <span class="mob-set-icon">${ic("terminal", "sm")}</span>
            <span class="mob-set-text"><span class="mob-set-title">无画面 PTY 终端</span><span class="mob-set-sub">Lab-4090 · ${AP.state.ptyLines.length} 行活跃输出</span></span>
            <span class="mob-set-right">${ic("play", "sm")}</span>
          </button>
          <button type="button" class="mob-set-row" data-action="toast" data-msg="当前活跃端口转发：5173 → Lab-4090，41920 → MacBook">
            <span class="mob-set-icon">${ic("plugs", "sm")}</span>
            <span class="mob-set-text"><span class="mob-set-title">端口转发隧道</span><span class="mob-set-sub">${AP.state.portForwards.length} 条映射活跃中</span></span>
            <span class="mob-set-right">${ic("caretRight", "sm")}</span>
          </button>
          <button type="button" class="mob-set-row" data-action="toast" data-msg="已打开远端零拷贝文件浏览">
            <span class="mob-set-icon">${ic("folder", "sm")}</span>
            <span class="mob-set-text"><span class="mob-set-title">远端文件传输</span><span class="mob-set-sub">${AP.state.files.length} 个最近项目</span></span>
            <span class="mob-set-right">${ic("caretRight", "sm")}</span>
          </button>
          <button type="button" class="mob-set-row" data-action="toast" data-msg="已生成脱敏诊断包（不含私钥与本机路径）">
            <span class="mob-set-icon">${ic("download", "sm")}</span>
            <span class="mob-set-text"><span class="mob-set-title">导出脱敏诊断包与审计日志</span><span class="mob-set-sub">Noise_IK E2EE 校验正常</span></span>
            <span class="mob-set-right">${ic("caretRight", "sm")}</span>
          </button>
        </div>
      `;
    } else if (sheet === "sessions") {
      inner = `
        <div class="row-between"><span style="font-size:14px;font-weight:600">${ic("stack", "sm")} 运行中的会话舱</span><button type="button" class="btn btn-sm ghost" data-action="close-mobile-sheet">${ic("x", "sm")}</button></div>
        ${AP.renderMobileSessionPods(AP.state.view + "-mob-connect")}
      `;
    } else if (sheet === "command") {
      inner = `
        <div class="row-between"><span style="font-size:14px;font-weight:600">${ic("lightning", "sm")} 闪电命令面板</span><button type="button" class="btn btn-sm ghost" data-action="close-mobile-sheet">${ic("x", "sm")}</button></div>
        <div class="col" style="gap:6px">
          <button type="button" class="btn btn-md" style="justify-content:flex-start" data-action="v2-mob-remote" data-val="true">${ic("monitor", "sm")}直连 ${host.label}</button>
          <button type="button" class="btn btn-md" style="justify-content:flex-start" data-action="dispatch-agent">${ic("robot", "sm")}向 Codex-Architect 派发巡检</button>
          <button type="button" class="btn btn-md" style="justify-content:flex-start" data-action="open-dialog" data-dialog="pair">${ic("qr", "sm")}扫描 aether://connect 二维码</button>
          <button type="button" class="btn btn-md" style="justify-content:flex-start" data-action="toggle-theme">${ic(AP.state.theme === "dark" ? "sun" : "moon", "sm")}切换深色 / 瓷白浅色主题</button>
        </div>
      `;
    } else {
      inner = `
        <div class="row-between">
          <div>
            <div style="font-size:14px;font-weight:600">移动控制中心 · 单机覆写</div>
            <div class="muted-sub">${host.label}</div>
          </div>
          <span class="pill-xs ${hasOv ? "accent" : "neutral"}">${hasOv ? "单机覆写" : "被控默认"}</span>
        </div>
        <div class="row-between"><span>防窥黑屏</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.privacy}" data-action="toggle-override" data-key="privacy"></button></div>
        <div class="row-between"><span>只读模式</span><button type="button" class="switch-btn" role="switch" aria-checked="${eff.readOnly}" data-action="toggle-override" data-key="readOnly"></button></div>
        <div class="row-between"><span>8 行遥测浮层</span><button type="button" class="switch-btn" role="switch" aria-checked="${AP.state.telemetryVisible}" data-action="toggle-telemetry"></button></div>
        <div class="row" style="gap:6px">
          ${["Smooth", "CodingSharp", "BandwidthSaver"]
            .map(
              (q) =>
                `<button type="button" class="btn btn-sm ${eff.quality === q ? "active-seg" : ""}" style="flex:1" data-action="set-override" data-key="quality" data-val="${q}">${q === "Smooth" ? "流畅" : q === "CodingSharp" ? "锐利" : "省流"}</button>`,
            )
            .join("")}
        </div>
        <button type="button" class="btn btn-mobile-lg primary" style="width:100%" data-action="close-mobile-sheet">完成</button>
      `;
    }

    return `
      <div class="mobile-sheet-backdrop" data-action="close-mobile-sheet-bg">
        <div class="mobile-sheet" onclick="event.stopPropagation()">
          <div class="sheet-handle"></div>
          ${inner}
        </div>
      </div>
    `;
  };

  function applyTheme(theme) {
    AP.state.theme = theme;
    document.documentElement.setAttribute("data-theme", theme);
    const meta = document.querySelector('meta[name="color-scheme"]');
    if (meta) {
      meta.content = theme;
    }
  }

  function renderDialogContent(kind) {
    const ic = AP.icon;
    const host = AP.getSelectedHost();
    const eff = AP.getEffectiveSettings(host);
    const hasOv = AP.hasOverrides(host);

    if (kind === "pair") {
      const uri = `aether://connect?id=${host.endpointId}&relay=198.51.100.24:443&e2ee=noise_ik`;
      return {
        title: `${ic("qr", "md")} 添加设备与 aether://connect 扫码配对`,
        body: `
          <div class="row" style="gap:14px;align-items:center">
            <div style="width:112px;height:112px;border-radius:14px;background:#FFFFFF;padding:10px;display:flex;align-items:center;justify-content:center;flex-shrink:0;border:1px solid var(--border)">
              <div style="width:100%;height:100%;background:repeating-conic-gradient(#0F172A 0% 25%, #FFFFFF 0% 50%) 50% / 16px 16px;border-radius:6px;display:flex;align-items:center;justify-content:center">
                <div style="background:#FFF;padding:3px;border-radius:8px">${AP.brandLogo(24)}</div>
              </div>
            </div>
            <div class="col" style="gap:6px;min-width:0">
              <div style="font-weight:600">零信任共享配对码</div>
              <div class="muted-sub">支持桌面端与 iOS / Android 移动端直接扫码或粘贴 URI 一键配对（RFC 5737 示例中继地址）。</div>
              <div class="mono" style="font-size:10.5px;padding:7px 9px;border-radius:8px;background:var(--surface-warm);word-break:break-all">${uri}</div>
            </div>
          </div>
        `,
        foot: `
          <button type="button" class="btn btn-md" data-action="toast" data-msg="已复制 aether://connect 共享配对链接">${ic("copy", "sm")}复制共享链接</button>
          <button type="button" class="btn btn-md primary" data-action="close-dialog">${ic("check", "sm")}完成</button>
        `,
      };
    }

    if (kind === "safety-orb") {
      return {
        title: `${ic("shieldCheck", "md")} 46pt 被控端本机独享安全小浮窗`,
        body: `
          <div class="surface-always-dark" style="padding:14px;border-radius:14px;border:1px solid rgba(52,211,153,0.4);display:flex;align-items:center;gap:14px">
            <div style="width:46px;height:46px;border-radius:999px;border:1.5px solid rgba(52,211,153,0.7);display:flex;align-items:center;justify-content:center;flex-shrink:0;background:rgba(12,18,32,0.94)">
              ${AP.brandLogo(26)}
            </div>
            <div class="col" style="gap:4px">
              <div style="font-weight:600;color:#F4F7FC">原生最顶层防拦截浮窗（Local-Only Input）</div>
              <div style="font-size:12px;color:#CBD5E1">任何来自远端控制者的鼠标点击都会被硬件输入滤层拦截；即便处于防窥锁键鼠状态，本机物理鼠标依然拥有最高控制权。</div>
            </div>
          </div>
          <div class="row-between">
            <span>被控会话进行时默认显示此 46pt 安全小浮窗</span>
            <button type="button" class="switch-btn" role="switch" aria-checked="${AP.state.safetyOrbEnabled}" data-action="toggle-safety-orb"></button>
          </div>
        `,
        foot: `
          <button type="button" class="btn btn-md danger-soft" data-action="toast" data-msg="本机物理权限已强制断开当前远端控制者">${ic("power", "sm")}本机强制断开远控</button>
          <button type="button" class="btn btn-md primary" data-action="close-dialog">关闭演示</button>
        `,
      };
    }

    if (kind === "command") {
      return {
        title: `${ic("command", "md")} 全局意图命令面板（Ctrl+K）`,
        body: `
          <div class="col" style="gap:6px">
            <div class="muted-sub">跨端统一快捷键入口：连接设备、切换远控 HUD、派发 Agent 或切换主题</div>
            ${AP.state.hosts
              .map(
                (h) => `
                  <button type="button" class="btn btn-md" style="justify-content:space-between;width:100%" data-action="cmd-select-host" data-val="${h.id}">
                    <span class="row">${ic(h.icon, "sm")}<span>连接 ${h.label}</span></span>
                    <span class="mono muted-sub" style="font-size:11px">${h.online ? h.rttMs + "ms" : "待机"}</span>
                  </button>
                `,
              )
              .join("")}
            <div class="divider"></div>
            <button type="button" class="btn btn-md ai-soft" style="justify-content:flex-start;width:100%" data-action="cmd-dispatch">${ic("sparkle", "sm")}向全网在线 Agent 广播健康巡检</button>
            <button type="button" class="btn btn-md" style="justify-content:flex-start;width:100%" data-action="cmd-toggle-hud">${ic("swap", "sm")}切换远控 HUD（UU 36px 融合顶栏 ↔ 灵动玻璃顶岛）</button>
          </div>
        `,
        foot: `
          <span class="muted-sub">支持 Esc 或点击遮罩轻关闭</span>
          <button type="button" class="btn btn-sm" data-action="close-dialog">关闭</button>
        `,
      };
    }

    // Default: Control Center (PerHostViewerOverrides)
    return {
      title: `${ic("sliders", "md")} 控制中心 · ${host.label}`,
      body: `
        <div class="row-between">
          <span class="muted-sub">修改仅保存于控制端单机覆盖记录（PerHostViewerOverrides），绝不篡改被控端默认配置</span>
          <span class="pill-xs ${hasOv ? "accent" : "neutral"}">${hasOv ? "单机覆写中" : "沿用被控默认"}</span>
        </div>
        <div class="divider"></div>
        <div class="row-between">
          <span>远控 HUD 风格（UU 融合顶栏 ↔ 灵动玻璃顶岛）</span>
          <div class="row" style="gap:4px">
            <button type="button" class="btn btn-sm ${AP.state.hudMode === "topbar" ? "active-seg" : ""}" data-action="set-hud" data-val="topbar">UU 顶栏</button>
            <button type="button" class="btn btn-sm ${AP.state.hudMode === "island" ? "active-seg" : ""}" data-action="set-hud" data-val="island">灵动顶岛</button>
          </div>
        </div>
        <div class="row-between">
          <span>防窥黑屏（锁定远端物理键鼠）</span>
          <button type="button" class="switch-btn" role="switch" aria-checked="${eff.privacy}" data-action="toggle-override" data-key="privacy"></button>
        </div>
        <div class="row-between">
          <span>只读观察模式</span>
          <button type="button" class="switch-btn" role="switch" aria-checked="${eff.readOnly}" data-action="toggle-override" data-key="readOnly"></button>
        </div>
        <div class="row-between">
          <span>右下角 8 行鼠标穿透遥测面板</span>
          <button type="button" class="switch-btn" role="switch" aria-checked="${AP.state.telemetryVisible}" data-action="toggle-telemetry"></button>
        </div>
        <div class="row-between">
          <span>画质预设</span>
          <div class="row" style="gap:4px">
            ${["Smooth", "CodingSharp", "BandwidthSaver"]
              .map(
                (q) =>
                  `<button type="button" class="btn btn-sm ${eff.quality === q ? "active-seg" : ""}" data-action="set-override" data-key="quality" data-val="${q}">${q === "Smooth" ? "流畅" : q === "CodingSharp" ? "锐利代码" : "省流"}</button>`,
              )
              .join("")}
          </div>
        </div>
      `,
      foot: `
        ${hasOv ? `<button type="button" class="btn btn-sm" data-action="reset-overrides">${ic("refresh", "xs")}恢复沿用被控默认</button>` : `<span class="muted-sub">当前完全沿用被控端默认配置</span>`}
        <button type="button" class="btn btn-md primary" data-action="close-dialog">完成</button>
      `,
    };
  }

  let activeDialogKind = null;

  AP.openDialog = function (kind) {
    activeDialogKind = kind;
    const dlg = document.getElementById("aetherDialog");
    if (!dlg) return;
    const spec = renderDialogContent(kind);
    dlg.innerHTML = `
      <div class="dialog-head">
        <h2 id="aetherDialogTitle" style="margin:0;font-size:15px;font-weight:600;display:flex;align-items:center;gap:8px">${spec.title}</h2>
        <button type="button" class="btn btn-sm ghost" data-action="close-dialog" aria-label="关闭弹窗">${AP.icon("x", "sm")}</button>
      </div>
      <div class="dialog-body">${spec.body}</div>
      <div class="dialog-foot">${spec.foot}</div>
    `;
    if (!dlg.open) dlg.showModal();
  };

  AP.closeDialog = function () {
    activeDialogKind = null;
    const dlg = document.getElementById("aetherDialog");
    if (dlg && dlg.open) dlg.close();
  };

  AP.render = function () {
    const ic = AP.icon;
    const st = AP.state;

    // 1. Update top accessible tablist (Primary: Final Edition + Spec; Optional cycle to F1-F3 / V1-V5 archive)
    const tabsEl = document.getElementById("studioTablist");
    if (tabsEl) {
      const finalistTabs = AP.FINALISTS.map((e) => ({
        id: e.id,
        label: `${e.code} · ${e.zhName.split("·")[0].trim()}`,
        icon: e.id === "f1" ? "grid" : e.id === "f2" ? "house" : "graph",
      }));
      const archiveTabs = AP.EDITIONS.map((e) => ({
        id: e.id,
        label: `${e.code} · ${e.zhName.split("·")[0].trim()}`,
        icon:
          e.id === "v1"
            ? "grid"
            : e.id === "v2"
              ? "command"
              : e.id === "v3"
                ? "graph"
                : e.id === "v4"
                  ? "house"
                  : "tabs",
      }));
      let allTabs = [
        { id: "final", label: "最终定稿版 (PC + 移动)", icon: "sparkle" },
        { id: "spec", label: "统一规范 v2.0", icon: "sealCheck" },
      ];
      if (st.archiveMode === "f") {
        allTabs = [...allTabs, ...finalistTabs];
      } else if (st.archiveMode === "v") {
        allTabs = [{ id: "final", label: "返回最终版", icon: "sparkle" }, ...archiveTabs];
      }
      tabsEl.innerHTML = allTabs
        .map(
          (t) =>
            `<button type="button" role="tab" class="studio-tab" aria-selected="${st.view === t.id}" data-action="set-view" data-val="${t.id}">${ic(t.icon, "sm")}<span>${t.label}</span></button>`,
        )
        .join("");
    }

    const archiveBtn = document.getElementById("archiveToggleBtn");
    if (archiveBtn) {
      const lbl =
        st.archiveMode === "none"
          ? "查看历史版 (F1–F3 / V1–V5)"
          : st.archiveMode === "f"
            ? "看首轮 V1–V5"
            : "收起历史版";
      archiveBtn.innerHTML = `${ic("history", "xs")}<span>${lbl}</span>`;
      archiveBtn.className = `btn btn-sm ${st.archiveMode !== "none" ? "active-seg" : "ghost"}`;
    }

    // 2. Update viewport & theme controls
    const vpWrap = document.getElementById("viewportControls");
    if (vpWrap) {
      vpWrap.style.display = st.view === "spec" ? "none" : "inline-flex";
      vpWrap.innerHTML = [
        ["both", "columns", "双端并排"],
        ["pc", "desktop", "PC 端"],
        ["mobile", "mobile", "移动端"],
      ]
        .map(
          ([id, icon, lbl]) =>
            `<button type="button" class="btn btn-sm ${st.viewport === id ? "active-seg" : "ghost"}" data-action="set-viewport" data-val="${id}">${ic(icon, "xs")}${lbl}</button>`,
        )
        .join("");
    }

    const themeBtn = document.getElementById("themeToggleBtn");
    if (themeBtn) {
      themeBtn.innerHTML =
        st.theme === "dark"
          ? `${ic("sun", "sm")}<span>切瓷白浅色</span>`
          : `${ic("moon", "sm")}<span>切深空暗色</span>`;
    }

    // 3. Render main stage
    const main = document.getElementById("studioMain");
    if (!main) return;

    if (st.view === "spec") {
      main.innerHTML = AP.renderSpecView();
    } else {
      const allEds = [AP.FINAL_EDITION, ...AP.FINALISTS, ...AP.EDITIONS];
      const ed = allEds.find((e) => e.id === st.view) || AP.FINAL_EDITION;
      const renderers = {
        final: AP.renderFinal,
        f1: AP.renderF1,
        f2: AP.renderF2,
        f3: AP.renderF3,
        v1: AP.renderV1,
        v2: AP.renderV2,
        v3: AP.renderV3,
        v4: AP.renderV4,
        v5: AP.renderV5,
      }[ed.id];

      const showPc = st.viewport === "both" || st.viewport === "pc";
      const showMob = st.viewport === "both" || st.viewport === "mobile";

      main.innerHTML = `
        <section class="edition-brief" aria-label="${ed.code} 方案摘要">
          <div>
            <div class="edition-brief-title">
              <span class="pill-xs accent mono">${ed.code}</span>
              <span>${ed.name} · ${ed.zhName}</span>
            </div>
            <div class="edition-brief-meta">${ed.mentalModel ? `<strong>${ed.mentalModel}</strong> ` : ""}${ed.styleDesc}</div>
          </div>
          <div class="brief-pill-col">
            <span class="brief-label">${ic("desktop", "xs")}PC 桌面端交互逻辑</span>
            <span class="brief-val">${ed.pcLogic}</span>
          </div>
          <div class="brief-pill-col">
            <span class="brief-label">${ic("mobile", "xs")}移动端交互逻辑</span>
            <span class="brief-val">${ed.mobileLogic}</span>
          </div>
        </section>

        <section class="stage-grid mode-${st.viewport}" aria-label="${ed.code} PC 与移动端交互原型">
          ${
            showPc
              ? `<div class="pc-device-wrap">
                  <div class="device-caption">
                    <span class="row" style="gap:6px">${ic("desktop", "sm")}<strong>PC 桌面端原型</strong> · Windows / macOS / Web（HeroUI v3 + Tauri v2）</span>
                    <span class="mono" style="font-size:11px">36px 无边框顶栏 · 直接点击内部元素交互</span>
                  </div>
                  ${renderers.pc()}
                </div>`
              : ""
          }
          ${
            showMob
              ? `<div class="mobile-device-wrap">
                  <div class="device-caption">
                    <span class="row" style="gap:6px">${ic("mobile", "sm")}<strong>移动端原型</strong> · iOS / Android（HeroUI Native）</span>
                    <span class="mono" style="font-size:11px">48dp 触控规范</span>
                  </div>
                  ${renderers.mobile()}
                </div>`
              : ""
          }
        </section>
      `;
    }

    // Re-render open dialog cleanly if state mutated underneath it
    if (activeDialogKind) {
      const dlg = document.getElementById("aetherDialog");
      if (dlg && dlg.open) AP.openDialog(activeDialogKind);
    }
  };

  function handleAction(el) {
    const act = el.dataset.action;
    const val = el.dataset.val;
    const st = AP.state;
    const host = AP.getSelectedHost();

    switch (act) {
      case "set-view": {
        st.view = val;
        st.mobileSheet = null;
        if (val === "final") st.archiveMode = "none";
        else if (val.startsWith("f")) st.archiveMode = "f";
        else if (val.startsWith("v")) st.archiveMode = "v";
        if (!st.themeManual && val !== "spec") {
          const ed = [AP.FINAL_EDITION, ...AP.FINALISTS, ...AP.EDITIONS].find((e) => e.id === val);
          if (ed) applyTheme(ed.defaultTheme);
        }
        window.location.hash = val;
        break;
      }
      case "toggle-archive": {
        if (st.archiveMode === "none") {
          st.archiveMode = "f";
          st.view = "f1";
        } else if (st.archiveMode === "f") {
          st.archiveMode = "v";
          st.view = "v1";
        } else {
          st.archiveMode = "none";
          st.view = "final";
        }
        st.mobileSheet = null;
        if (!st.themeManual) {
          const ed = [AP.FINAL_EDITION, ...AP.FINALISTS, ...AP.EDITIONS].find((e) => e.id === st.view);
          if (ed) applyTheme(ed.defaultTheme);
        }
        window.location.hash = st.view;
        break;
      }
      case "final-pc-tab":
        st.final.pcTab = val;
        st.final.pcRemote = false;
        break;
      case "final-pc-remote":
        st.final.pcRemote = val === "true";
        break;
      case "final-pc-connect":
        st.selectedHostId = val;
        st.final.pcRemote = true;
        break;
      case "final-toggle-inspector":
        st.final.inspectorOpen = !st.final.inspectorOpen;
        break;
      case "final-topo-filter":
        st.final.topoFilter = val;
        break;
      case "final-mob-tab":
        st.final.mobTab = val;
        st.final.mobRemote = false;
        break;
      case "final-mob-role":
        st.final.mobRole = val;
        break;
      case "final-mob-connect": {
        const target = st.hosts.find((h) => h.id === val) || host;
        if (!target.online) {
          AP.showToast("该设备当前离线，暂无法发起远控");
          return;
        }
        st.selectedHostId = target.id;
        st.final.mobRemote = true;
        st.mobileSheet = null;
        // Ensure a live remote session pod exists for this host
        if (!st.final.mobSessions.some((s) => s.kind === "remote" && s.hostId === target.id)) {
          st.final.mobSessions.unshift({
            id: "ms-remote-" + target.id,
            kind: "remote",
            hostId: target.id,
            badge: `远控后台保活 · 屏${st.activeDisplay + 1}`,
            title: target.label,
            sub: `${target.codec} · 单机配置已同步`,
            meta: `${target.rttMs} ms · ${target.fps}fps`,
          });
        }
        break;
      }
      case "final-mob-suspend":
        st.final.mobRemote = false;
        AP.showToast("远控已转入后台会话舱保活，点「继续」随时秒回");
        break;
      case "final-mob-disconnect":
        st.final.mobRemote = false;
        st.final.mobSessions = st.final.mobSessions.filter(
          (s) => !(s.kind === "remote" && s.hostId === host.id),
        );
        AP.showToast(`已彻底断开与 ${host.label.split(" ")[0]} 的远控连接`);
        break;
      case "final-close-session":
        st.final.mobSessions = st.final.mobSessions.filter((s) => s.id !== val);
        AP.showToast("已结束该后台挂起会话");
        break;
      case "set-inspector-tab":
        st.inspectorTab = val;
        break;
      case "toggle-immersive-dot":
        st.immersiveMinimalDot = !st.immersiveMinimalDot;
        AP.showToast(st.immersiveMinimalDot ? "已收起顶栏为极简悬浮微点（99% 纯画幅）" : "已展开顶部融合屏幕切换标签");
        break;
      case "set-immersive-dot":
        st.immersiveMinimalDot = val === "true";
        break;
      case "toggle-mobile-touch":
        st.mobileTouchMode = st.mobileTouchMode === "trackpad" ? "direct" : "trackpad";
        AP.showToast(st.mobileTouchMode === "trackpad" ? "已切换为触控板指针模式" : "已切换为屏幕直点模式");
        break;
      case "toggle-hitl-strict":
        st.hitlStrict = !st.hitlStrict;
        AP.showToast(st.hitlStrict ? "已开启高危工具强制人工审批" : "已调整为常规提醒模式");
        break;
      case "f1-pc-tab":
        st.f1.pcTab = val;
        st.f1.pcRemote = false;
        break;
      case "f1-pc-remote":
        st.f1.pcRemote = val === "true";
        break;
      case "f1-mob-tab":
        st.f1.mobTab = val;
        st.f1.mobRemote = false;
        break;
      case "f1-mob-role":
        st.f1.mobRole = val;
        break;
      case "f1-mob-remote":
        st.f1.mobRemote = val === "true";
        break;
      case "f1-mob-connect":
        st.selectedHostId = val;
        st.f1.mobRemote = true;
        st.mobileSheet = null;
        break;
      case "f2-pc-tab":
        st.f2.pcTab = val;
        st.f2.pcRemote = false;
        break;
      case "f2-pc-remote":
        st.f2.pcRemote = val === "true";
        break;
      case "f2-pc-connect":
        st.selectedHostId = val;
        st.f2.pcRemote = true;
        break;
      case "f2-toggle-inspector":
        st.f2.inspectorOpen = !st.f2.inspectorOpen;
        break;
      case "f2-mob-tab":
        st.f2.mobTab = val;
        st.f2.mobRemote = false;
        break;
      case "f2-mob-role":
        st.f2.mobRole = val;
        break;
      case "f2-mob-remote":
        st.f2.mobRemote = val === "true";
        break;
      case "f2-mob-connect":
        st.selectedHostId = val;
        st.f2.mobRemote = true;
        st.mobileSheet = null;
        break;
      case "f3-pc-tab":
        st.f3.pcTab = val;
        st.f3.pcRemote = false;
        break;
      case "f3-pc-remote":
        st.f3.pcRemote = val === "true";
        break;
      case "f3-pc-connect":
        st.selectedHostId = val;
        st.f3.pcRemote = true;
        break;
      case "f3-mob-tab":
        st.f3.mobTab = val;
        st.f3.mobRemote = false;
        break;
      case "f3-mob-remote":
        st.f3.mobRemote = val === "true";
        break;
      case "f3-mob-connect":
        st.selectedHostId = val;
        st.f3.mobRemote = true;
        st.mobileSheet = null;
        break;
      case "set-viewport":
        st.viewport = val;
        break;
      case "toggle-theme":
        st.themeManual = true;
        applyTheme(st.theme === "dark" ? "light" : "dark");
        break;
      case "set-theme":
        st.themeManual = true;
        applyTheme(val);
        break;
      case "toggle-pc-os":
        st.pcOs = st.pcOs === "windows" ? "macos" : "windows";
        break;
      case "toggle-mob-os":
        st.mobileOs = st.mobileOs === "ios" ? "android" : "ios";
        break;
      case "select-host":
        st.selectedHostId = val;
        st.activeDisplay = 0;
        break;
      case "set-display":
        st.activeDisplay = Number(val);
        break;
      case "toggle-hud":
        st.hudMode = st.hudMode === "topbar" ? "island" : "topbar";
        AP.showToast(st.hudMode === "topbar" ? "已切换为 36px UU 融合多屏顶栏" : "已切换为 E 风格悬浮灵动玻璃顶岛");
        break;
      case "set-hud":
        st.hudMode = val;
        break;
      case "toggle-telemetry":
        st.telemetryVisible = !st.telemetryVisible;
        break;
      case "toggle-host":
        st.hostListening = !st.hostListening;
        AP.showToast(st.hostListening ? "本机被控服务已启动监听" : "本机被控服务已停止");
        break;
      case "toggle-safety-orb":
        st.safetyOrbEnabled = !st.safetyOrbEnabled;
        break;
      case "toggle-override": {
        const key = el.dataset.key;
        const eff = AP.getEffectiveSettings(host);
        host.overrides[key] = !eff[key];
        AP.showToast(`已更新 ${host.label.split(" ")[0]} 控制端单机覆写（不影响被控默认）`);
        break;
      }
      case "set-override": {
        const key = el.dataset.key;
        host.overrides[key] = val;
        AP.showToast(`单机画质已覆写为 ${val}`);
        break;
      }
      case "reset-overrides":
        host.overrides = {};
        AP.showToast("已清除控制端覆写，恢复沿用被控端默认配置");
        break;
      case "set-settings-domain":
        st.settingsDomain = val;
        break;
      case "resolve-approval": {
        const target = st.approvals.find((a) => a.id === el.dataset.id);
        if (target) {
          target.status = el.dataset.decision;
          AP.showToast(el.dataset.decision === "approved" ? `已放行 ${target.agent} 本次工具调用` : `已拦截 ${target.agent} 高危操作`);
        }
        break;
      }
      case "dispatch-agent":
        st.agentMessages.unshift({
          id: "m-" + Date.now(),
          role: "agent",
          from: `Antigravity-Hub → ${host.label.split(" ")[0]}`,
          time: "刚刚",
          state: "working",
          text: `已通过 A2A E2EE 通道向 ${host.label} 派发全端体检任务，预计 4s 返回流式摘要。`,
        });
        AP.showToast(`已向 ${host.label.split(" ")[0]} 派发 A2A 协同任务`);
        break;
      case "run-pty-cmd":
        st.ptyLines.push({
          ts: "00:46:09",
          text: "HEALTH OK · wgpu zero-copy 60fps · 0 packet drops",
          tone: "ok",
        });
        if (st.ptyLines.length > 6) st.ptyLines.shift();
        AP.showToast("PTY 探针执行完成");
        break;
      case "open-dialog":
        AP.openDialog(el.dataset.dialog);
        return;
      case "close-dialog":
        AP.closeDialog();
        return;
      case "open-mobile-sheet":
        st.mobileSheet = val;
        break;
      case "close-mobile-sheet":
      case "close-mobile-sheet-bg":
        st.mobileSheet = null;
        break;
      case "toast":
        AP.showToast(el.dataset.msg || el.dataset.val || "操作已触发");
        return;
      // Edition-specific actions
      case "v1-pc-tab":
        st.v1.pcTab = val;
        st.v1.pcScene = "dashboard";
        break;
      case "v1-pc-scene":
        st.v1.pcScene = val;
        break;
      case "v1-mob-tab":
        st.v1.mobTab = val;
        st.v1.mobScene = "dashboard";
        break;
      case "v1-mob-scene":
        st.v1.mobScene = val;
        break;
      case "v2-pc-mode":
        st.v2.pcMode = val;
        break;
      case "v2-inspector":
        st.v2.inspectorTab = val;
        break;
      case "v2-mob-filter":
        st.v2.mobFilter = val;
        break;
      case "v2-mob-remote":
        st.v2.mobRemote = val === "true";
        st.mobileSheet = null;
        break;
      case "v2-mob-connect":
        st.selectedHostId = val;
        st.v2.mobRemote = true;
        break;
      case "v3-pc-scene":
        st.v3.pcScene = val;
        break;
      case "v3-select-node":
        st.v3.selectedNodeId = val;
        st.selectedHostId = val;
        break;
      case "v3-mob-tab":
        st.v3.mobTab = val;
        break;
      case "v4-pc-tab":
        st.v4.pcTab = val;
        break;
      case "v4-connect-host":
        st.selectedHostId = val;
        st.v4.pcTab = "remote";
        break;
      case "v4-mob-tab":
        st.v4.mobTab = val;
        break;
      case "v4-mob-seg":
        st.v4.mobRoleSeg = val;
        break;
      case "v5-tab":
        st.v5.activeSessionTab = val;
        break;
      case "v5-toggle-split":
        st.v5.splitMode = !st.v5.splitMode;
        break;
      case "v5-open-host":
        st.selectedHostId = val;
        st.v5.activeSessionTab = "sess-mac";
        break;
      case "v5-mob-stack":
        st.v5.mobStackOpen = val === "true";
        break;
      case "v5-mob-card":
        st.v5.mobCardIdx = Number(val);
        st.v5.mobStackOpen = false;
        break;
      case "v5-mob-step":
        st.v5.mobCardIdx = (st.v5.mobCardIdx + Number(val) + 4) % 4;
        st.v5.mobStackOpen = false;
        break;
      case "cmd-select-host":
        st.selectedHostId = val;
        AP.closeDialog();
        AP.showToast(`已切换当前目标设备：${AP.getSelectedHost().label}`);
        break;
      case "cmd-dispatch":
        AP.closeDialog();
        handleAction({ dataset: { action: "dispatch-agent" } });
        return;
      case "cmd-toggle-hud":
        st.hudMode = st.hudMode === "topbar" ? "island" : "topbar";
        AP.closeDialog();
        break;
      default:
        return;
    }

    AP.render();
  }

  document.addEventListener("DOMContentLoaded", () => {
    const brandSlot = document.getElementById("studioBrandLogo");
    if (brandSlot) brandSlot.innerHTML = AP.brandLogo(24);

    // Sync initial hash if present (#final, #spec, #f1..#f3, #v1..#v5)
    const hash = window.location.hash.replace("#", "");
    if (["final", "spec", "f1", "f2", "f3", "v1", "v2", "v3", "v4", "v5"].includes(hash)) {
      AP.state.view = hash;
      if (hash.startsWith("v")) AP.state.archiveMode = "v";
      else if (hash.startsWith("f") && hash !== "final") AP.state.archiveMode = "f";
      const ed = [AP.FINAL_EDITION, ...AP.FINALISTS, ...AP.EDITIONS].find((e) => e.id === hash);
      if (ed) applyTheme(ed.defaultTheme);
    } else {
      applyTheme(AP.FINAL_EDITION.defaultTheme);
    }

    // Delegated click handler
    document.addEventListener("click", (e) => {
      const btn = e.target.closest("[data-action]");
      if (btn) handleAction(btn);
    });

    // Global keyboard shortcuts: Ctrl+K / Cmd+K for Command Palette, 1-5 for editions
    document.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        AP.openDialog("command");
      }
    });

    // Mandatory Safari fallback for <dialog closedby="any"> light-dismiss
    const dlg = document.getElementById("aetherDialog");
    if (dlg) {
      dlg.addEventListener("close", () => {
        activeDialogKind = null;
      });
      if (!("closedBy" in HTMLDialogElement.prototype)) {
        dlg.addEventListener("click", (event) => {
          if (event.target !== dlg) return;
          const rect = dlg.getBoundingClientRect();
          const inside =
            rect.top <= event.clientY &&
            event.clientY <= rect.top + rect.height &&
            rect.left <= event.clientX &&
            event.clientX <= rect.left + rect.width;
          if (!inside) dlg.close();
        });
      }
    }

    AP.render();
  });
})();
