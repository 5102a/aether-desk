/* Unified Design System v2.0 Interactive Specification & Token Matrix View */
(function () {
  const AP = (window.AetherProto = window.AetherProto || {});

  AP.renderSpecView = function () {
    const ic = AP.icon;
    const sampleIcons = [
      ["grid", "设备总览"], ["broadcast", "被控服务"], ["terminal", "PTY 终端"], ["robot", "Agent 枢纽"],
      ["monitor", "远控画布"], ["sliders", "控制中心"], ["shieldCheck", "零信任"], ["eyeOff", "防窥黑屏"],
      ["plugs", "P2P 直连"], ["qr", "扫码配对"], ["graph", "路由拓扑"], ["command", "全局命令"],
      ["split", "并排分屏"], ["stack", "会话栈"], ["folder", "文件传输"], ["settings", "角色设置"],
    ];

    return `
      <section class="col" style="gap:16px">
        <div class="card hero" style="display:grid;grid-template-columns:1.4fr 1fr;gap:18px;align-items:center">
          <div class="col" style="gap:8px">
            <div class="row" style="gap:8px;flex-wrap:wrap">
              ${AP.brandLogo(28)}
              <span class="pill-xs accent">${ic("sparkle", "xs")}Single Source of Truth · v2.0</span>
              <span class="pill-xs ai">${ic("robot", "xs")}AI-Native Gateway</span>
              <span class="pill-xs success">${ic("shieldCheck", "xs")}Native Zero-Copy Hot-Paths</span>
            </div>
            <h1 class="page-h1" style="font-size:20px">AetherDesk 全端统一设计规范与设计系统</h1>
            <p class="muted-sub" style="margin:0;font-size:12.5px;color:var(--fg-2)">
              覆盖 Windows · macOS · Linux · Web（HeroUI v3 + Tailwind v4 + Tauri v2）与 iOS · Android（HeroUI Native + Uniwind + Expo New Arch）。
              下方 5 项红线与全部核心契约在 V1–V5 五版不同风格和交互逻辑的原型中 100% 同源锁死。
            </p>
          </div>
          <div class="card" style="background:var(--surface-warm);display:grid;grid-template-columns:1fr 1fr;gap:10px">
            <div>
              <div class="muted-sub">UI 跨端渲染层</div>
              <div style="font-weight:600;margin-top:2px">HeroUI v3 + HeroUI Native</div>
              <div class="muted-sub">100% 共享 @aetherdesk/tokens</div>
            </div>
            <div>
              <div class="muted-sub">原生零拷贝热路径</div>
              <div style="font-weight:600;margin-top:2px">wgpu / Surface / Metal</div>
              <div class="muted-sub">视频帧/HID/SafetyOrb 永不走 JS</div>
            </div>
          </div>
        </div>

        <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:12px">
          <!-- Redline 1: Phosphor Icons Regular -->
          <div class="card col" style="gap:10px">
            <div class="row-between">
              <h2 class="card-title">${ic("sparkle", "md")} 1. 统一 Phosphor Icons Regular v2.1.1</h2>
              <span class="pill-xs mono">256×256 · 80 离线矢量</span>
            </div>
            <div style="display:grid;grid-template-columns:repeat(4,1fr);gap:6px">
              ${sampleIcons
                .map(
                  ([k, lbl]) => `
                    <div style="padding:8px 6px;border-radius:9px;border:1px solid var(--border-soft);background:var(--surface-warm);display:flex;flex-direction:column;align-items:center;gap:4px">
                      ${ic(k, "card")}
                      <span style="font-size:10.5px;color:var(--muted)">${lbl}</span>
                    </div>
                  `,
                )
                .join("")}
            </div>
            <div class="muted-sub">光学四阶尺寸：12px 微标 · 14px 顶栏/SM · 16–18px MD/卡片标题 · 19px Dock/移动底栏。彻底禁用 Emoji 与混杂符号。</div>
          </div>

          <!-- Redline 2 & 5: Typography + 3-tier Weights -->
          <div class="card col" style="gap:10px">
            <div class="row-between">
              <h2 class="card-title">${ic("keyboard", "md")} 2 & 5. 统一字体栈与三阶克制字重</h2>
              <span class="pill-xs warn">禁用 700 / 800 粗黑</span>
            </div>
            <div class="col" style="gap:8px">
              <div class="row-between" style="padding:8px 10px;border-radius:9px;background:var(--surface-warm)">
                <span style="font-size:18px;font-weight:600;letter-spacing:-0.02em">页面标题 · SemiBold</span>
                <span class="mono" style="font-size:11px;color:var(--muted)">600 · 18-20px · -0.02em</span>
              </div>
              <div class="row-between" style="padding:8px 10px;border-radius:9px;background:var(--surface-warm)">
                <span style="font-size:13px;font-weight:500">按钮 / 设置项 / 标签 · Medium</span>
                <span class="mono" style="font-size:11px;color:var(--muted)">500 · 12-13px</span>
              </div>
              <div class="row-between" style="padding:8px 10px;border-radius:9px;background:var(--surface-warm)">
                <span style="font-size:13px;font-weight:400;color:var(--fg-2)">正文说明与次要元信息 · Regular</span>
                <span class="mono" style="font-size:11px;color:var(--muted)">400 · 11.5-13px · lh 1.48</span>
              </div>
              <div class="row-between" style="padding:8px 10px;border-radius:9px;background:var(--surface-warm)">
                <span class="mono" style="font-size:12px;color:var(--success)">4.8 ms · 60 fps · 4.82 Mbps</span>
                <span class="mono" style="font-size:11px;color:var(--muted)">JetBrains Mono · tabular</span>
              </div>
            </div>
          </div>

          <!-- Redline 3: Golden Control Proportion Matrix -->
          <div class="card col" style="gap:10px">
            <div class="row-between">
              <h2 class="card-title">${ic("sliders", "md")} 3. 字号 ↔ 控件高度黄金比例（4px 栅格）</h2>
              <span class="pill-xs accent">48dp 移动触控达标</span>
            </div>
            <div class="col" style="gap:8px">
              <div class="row-between"><span class="pill-xs accent">${ic("shieldCheck", "xs")}XS 22px 胶囊</span><span class="mono muted-sub">11px 字 · 12px 图标 · 50%</span></div>
              <div class="row-between"><button type="button" class="btn btn-sm">${ic("monitor", "sm")}SM 28px 顶栏/分段</button><span class="mono muted-sub">12px 字 · 14px 图标 · 43%</span></div>
              <div class="row-between"><button type="button" class="btn btn-md primary">${ic("plugCharging", "md")}MD 34px 标准按钮</button><span class="mono muted-sub">13px 字 · 16px 图标 · 38%</span></div>
              <div class="row-between"><button type="button" class="btn btn-lg primary">${ic("play", "lg")}LG 40px (移动 48px)</button><span class="mono muted-sub">14px 字 · 17px 图标 · 35%</span></div>
            </div>
          </div>

          <!-- Redline 4: Component-Scoped Spacing + Always-Dark Isolation -->
          <div class="card col" style="gap:10px">
            <div class="row-between">
              <h2 class="card-title">${ic("columns", "md")} 4. 内紧外松间距 + 强制暗色技术面</h2>
              <span class="pill-xs mono">color-scheme: only dark</span>
            </div>
            <div class="col" style="gap:6px;font-size:12px">
              ${[
                ["6px", 24, "图标 ↔ 文字紧耦合 (--gap-inline)"],
                ["8px", 34, "同组相邻按钮 (--gap-control)"],
                ["12px", 48, "桌面网格间隙 / 移动 10px (--gap-grid)"],
                ["14px", 60, "小卡与列表内边距 (--pad-card-sm)"],
                ["18px", 76, "Hero / 控制中心 / 区块留白 (--pad-card-lg)"],
              ]
                .map(
                  ([px, w, desc]) => `
                    <div class="row">
                      <span class="mono" style="width:36px;color:var(--accent-cyan)">${px}</span>
                      <span style="width:${w}px;height:8px;border-radius:999px;background:var(--ad-accent-grad);display:inline-block"></span>
                      <span class="muted-sub">${desc}</span>
                    </div>
                  `,
                )
                .join("")}
            </div>
            <div class="surface-always-dark" style="padding:10px 12px;border-radius:10px;border:1px solid rgba(255,255,255,0.16);display:flex;align-items:center;justify-content:space-between;margin-top:4px">
              <span style="font-size:11.5px">远控画布 / 8 行遥测卡 / 46pt 安全小浮窗在浅色模式下锁定暗色</span>
              <span class="mono" style="font-size:11px;color:#34D399">AAA</span>
            </div>
          </div>
        </div>

        <!-- Final Approved Edition Highlight -->
        <div class="card hero row-between" style="flex-wrap:wrap;gap:14px">
          <div class="col" style="gap:5px;max-width:740px">
            <div class="row" style="gap:8px">
              <span class="pill-xs success mono">FINAL · 已定稿</span>
              <span style="font-size:15px;font-weight:600">AetherDesk 最终定稿版（PC 两列预览工作台 + 移动 F1 精修）</span>
            </div>
            <div class="muted-sub">${AP.FINAL_EDITION.mentalModel}</div>
          </div>
          <button type="button" class="btn btn-lg primary" data-action="set-view" data-val="final">
            ${ic("arrowRight", "md")}进入最终定稿版原型
          </button>
        </div>

        <!-- Stage-2 Finalist 3 Editions Matrix (Mental-Model Driven) -->
        <div class="card col" style="gap:12px">
          <div class="row-between">
            <div>
              <h2 class="card-title" style="font-size:15px">基于不同用户心智收敛的三版候选方案（F1 / F2 / F3 · PC + 移动端）</h2>
              <div class="muted-sub">全部融合：PC 顶部全局搜索 + 首页预览 + 右侧三项 Inspector + 应用内全屏沉浸远控顶栏切屏；移动端对称连接/被控 + 独立 Agent + 运行会话舱 + 原生分组设置</div>
            </div>
          </div>
          <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:12px">
            ${AP.FINALISTS.map(
              (ed) => `
                <div class="card col" style="justify-content:space-between;gap:10px;background:var(--surface-warm)">
                  <div class="col" style="gap:6px">
                    <div class="row-between">
                      <span class="pill-xs accent mono">${ed.code}</span>
                      <span class="pill-xs">${ed.defaultTheme === "light" ? "默认瓷白浅色" : "默认深色"}</span>
                    </div>
                    <div style="font-size:14.5px;font-weight:600">${ed.zhName}</div>
                    <div style="font-size:11.5px;color:var(--accent-cyan)">${ed.mentalModel}</div>
                    <div style="font-size:11.5px;color:var(--fg-2)"><strong>PC 路径：</strong>${ed.pcLogic}</div>
                    <div style="font-size:11.5px;color:var(--muted)"><strong>移动路径：</strong>${ed.mobileLogic}</div>
                  </div>
                  <button type="button" class="btn btn-md primary" style="width:100%" data-action="set-view" data-val="${ed.id}">
                    ${ic("arrowRight", "sm")}体验 ${ed.code}（PC + 移动端）
                  </button>
                </div>
              `,
            ).join("")}
          </div>
        </div>
      </section>
    `;
  };
})();
