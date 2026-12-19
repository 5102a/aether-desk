//! Spatial Bento Glass UI for the built-in P2P A2A Agent Hub (`NavTab::AgentHub`).
//!
//! Strictly follows the official `AetherDesk Fusion · Spatial Bento Glass` guidelines:
//! - Phosphor Icons Regular (`icons.rs`) only — zero emojis or raw unicode symbols
//! - 4px grid spacing, 3-tier restrained font weights (`regular_text` / `medium_text` / `semibold_text`)
//! - Monospace (`mono_text`) for URLs, EndpointIds, binary paths, and live A2A output streams

use aether_core::agent_hub::a2a::TaskState;
use aether_core::app_config::{short_id, LocalAgentAdapter, LocalAgentConfig};
use egui::{RichText, TextEdit, Vec2};

use crate::fonts::{medium_text, mono_text, regular_text, semibold_text, AetherPalette};
use crate::icons::Icon;
use crate::ui_panels::{
    card_frame, danger_soft_btn, dialog_close_button, hero_card_frame, page_heading, pill,
    primary_icon_btn, secondary_btn, secondary_icon_btn, show_dashboard_dialog, status_dot,
    sub_card_frame, subtle_divider, toggle_switch,
};
use crate::{AetherDeskApp, UiActions};

impl AetherDeskApp {
    pub(crate) fn build_agent_hub_tab(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let snap = self.agent_hub.snapshot();

        // Top Page Heading + Primary Actions
        ui.horizontal(|ui| {
            page_heading(
                ui,
                pal,
                "Agent 桥接中心",
                "端到端 P2P A2A 协议服务 · 自动发现已连接设备的 Codex / Claude / Antigravity 并支持自动唤醒协作",
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_icon_btn(ui, pal, Icon::Plus, "注册 Agent", 34.0).clicked() {
                    self.show_add_agent_modal = true;
                }
                ui.add_space(8.0);
                let refresh_lbl = if self.agent_discovering {
                    "发现中..."
                } else {
                    "刷新对端发现"
                };
                if secondary_icon_btn(ui, pal, Icon::Refresh, refresh_lbl, 34.0).clicked()
                    && !self.agent_discovering
                {
                    actions.agent_discover_peers = true;
                }
            });
        });

        ui.add_space(14.0);

        // Hero Card: Local A2A Gateway Status & Global Switches
        hero_card_frame(pal).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                status_dot(
                    ui,
                    if snap.gateway_running {
                        pal.green
                    } else {
                        pal.amber
                    },
                    snap.gateway_running,
                );
                ui.label(semibold_text("本机 A2A 桥接网关", 15.0, pal.text));
                if snap.gateway_running {
                    pill(ui, "运行中 · E2EE P2P", pal.green_soft, pal.green);
                } else {
                    pill(ui, "已停用", pal.amber_soft, pal.amber);
                }
                if let Some(url) = &snap.gateway_url {
                    ui.label(mono_text(url, 12.0, pal.primary));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_icon_btn(ui, pal, Icon::Copy, "复制 MCP 配置", 28.0).clicked()
                    {
                        let mcp_json = serde_json::json!({
                            "mcpServers": {
                                "aetherdesk-agent-hub": {
                                    "command": "aether-viewer",
                                    "args": ["mcp-hub"]
                                }
                            }
                        })
                        .to_string();
                        actions.copy_text = Some((mcp_json, "已复制 MCP Hub 配置 JSON".into()));
                    }
                    if let Some(url) = &snap.gateway_url {
                        ui.add_space(6.0);
                        if secondary_icon_btn(ui, pal, Icon::Link, "复制 A2A 地址", 28.0).clicked()
                        {
                            actions.copy_text =
                                Some((url.clone(), "已复制本机 A2A 网关地址".into()));
                        }
                    }
                });
            });

            ui.add_space(10.0);
            subtle_divider(ui, pal);
            ui.add_space(10.0);

            let mut hub_changed = false;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                ui.horizontal(|ui| {
                    if toggle_switch(ui, "启用 A2A 服务", &mut self.config.agent_hub.enabled, pal)
                        .changed()
                    {
                        hub_changed = true;
                        actions.agent_sync_gateway = true;
                    }
                    ui.label(medium_text("启用 A2A 服务", 12.5, pal.text));
                });
                ui.horizontal(|ui| {
                    if toggle_switch(
                        ui,
                        "允许已授权设备发现本机 Agent",
                        &mut self.config.agent_hub.expose_to_peers,
                        pal,
                    )
                    .changed()
                    {
                        hub_changed = true;
                    }
                    ui.label(medium_text("允许已授权设备发现本机 Agent", 12.5, pal.text));
                });
                ui.horizontal(|ui| {
                    if toggle_switch(
                        ui,
                        "收到跨端任务时自动唤醒 CLI",
                        &mut self.config.agent_hub.auto_wake_agents,
                        pal,
                    )
                    .changed()
                    {
                        hub_changed = true;
                    }
                    ui.label(medium_text("收到跨端任务时自动唤醒 CLI", 12.5, pal.text));
                });
                ui.horizontal(|ui| {
                    ui.label(regular_text("网关端口:", 12.0, pal.text_muted));
                    let mut port_val = self.config.agent_hub.local_http_port as i32;
                    let drag = ui.add(
                        egui::DragValue::new(&mut port_val)
                            .range(0..=65535)
                            .speed(1),
                    );
                    if drag.changed() {
                        self.config.agent_hub.local_http_port = port_val.clamp(0, 65535) as u16;
                        hub_changed = true;
                        actions.agent_sync_gateway = true;
                    }
                });
            });
            if hub_changed {
                actions.save_config = true;
                actions.agent_sync_config = true;
            }
        });

        ui.add_space(14.0);

        // 2-Column Bento Matrix: Local Registered Agents | Remote Peer Discovery
        let avail_w = ui.available_width();
        let two_col = avail_w >= 860.0;
        if two_col {
            ui.columns(2, |cols| {
                self.build_local_agents_card(&mut cols[0], pal, &snap, actions);
                self.build_remote_peers_agents_card(&mut cols[1], pal, &snap, actions);
            });
        } else {
            self.build_local_agents_card(ui, pal, &snap, actions);
            ui.add_space(12.0);
            self.build_remote_peers_agents_card(ui, pal, &snap, actions);
        }

        ui.add_space(14.0);

        // Interactive A2A Task Dispatch Card (Local or Cross-Device + File Attachment)
        self.build_agent_dispatch_card(ui, pal, &snap, actions);

        ui.add_space(14.0);

        // Recent A2A Tasks Timeline Card
        self.build_agent_tasks_timeline_card(ui, pal, &snap, actions);
    }

    fn build_local_agents_card(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        snap: &aether_core::agent_hub::AgentHubSnapshot,
        actions: &mut UiActions,
    ) {
        card_frame(pal).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(semibold_text("本机可接入 Agent", 15.0, pal.text));
                pill(
                    ui,
                    &format!("{} 个已注册", self.config.agent_hub.agents.len()),
                    pal.primary_soft,
                    pal.primary_fg_on_soft,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_btn(ui, pal, "补齐三端预设", Vec2::new(98.0, 26.0)).clicked() {
                        for preset in [
                            LocalAgentConfig::preset_codex(),
                            LocalAgentConfig::preset_claude(),
                            LocalAgentConfig::preset_agy(),
                        ] {
                            if !self
                                .config
                                .agent_hub
                                .agents
                                .iter()
                                .any(|a| a.id.eq_ignore_ascii_case(&preset.id))
                            {
                                self.config.agent_hub.agents.push(preset);
                            }
                        }
                        actions.save_config = true;
                        actions.agent_sync_config = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(regular_text(
                "勾选「对外暴露」后，已授权且开启发现的对端设备即可看到并通过 A2A 自动唤醒该 Agent。",
                11.5,
                pal.text_muted,
            ));
            ui.add_space(10.0);

            let mut remove_idx: Option<usize> = None;
            let mut changed = false;

            for (idx, agent) in self.config.agent_hub.agents.iter_mut().enumerate() {
                let probe = snap
                    .local_probes
                    .iter()
                    .find(|p| p.id.eq_ignore_ascii_case(&agent.id));
                let is_avail = probe.is_some_and(|p| p.available);
                let resolved_hint = probe
                    .and_then(|p| p.resolved_path.as_deref())
                    .or_else(|| probe.map(|p| p.detail.as_str()))
                    .unwrap_or("未探测");

                sub_card_frame(pal).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        status_dot(ui, if is_avail { pal.green } else { pal.amber }, is_avail);
                        ui.label(semibold_text(&agent.name, 13.5, pal.text));
                        pill(
                            ui,
                            agent.adapter.as_str(),
                            pal.bg_card,
                            pal.text_secondary,
                        );
                        if is_avail {
                            pill(ui, "CLI 就绪", pal.green_soft, pal.green);
                        } else {
                            pill(ui, "未检测到", pal.amber_soft, pal.amber);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if danger_soft_btn(ui, pal, "移除", Vec2::new(50.0, 24.0)).clicked() {
                                remove_idx = Some(idx);
                            }
                            ui.add_space(4.0);
                            if secondary_btn(ui, pal, "发任务", Vec2::new(62.0, 24.0)).clicked() {
                                self.agent_dispatch_target = format!("local:{}", agent.id);
                            }
                        });
                    });

                    ui.add_space(4.0);
                    ui.label(mono_text(resolved_hint, 11.0, pal.text_muted));
                    ui.add_space(6.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        ui.horizontal(|ui| {
                            if toggle_switch(ui, "启用 Agent", &mut agent.enabled, pal).changed() {
                                changed = true;
                            }
                            ui.label(regular_text("启用", 11.5, pal.text_secondary));
                        });
                        ui.horizontal(|ui| {
                            if toggle_switch(
                                ui,
                                "对外暴露给对端",
                                &mut agent.expose_to_peers,
                                pal,
                            )
                            .changed()
                            {
                                changed = true;
                            }
                            ui.label(regular_text("对外暴露给对端", 11.5, pal.text_secondary));
                        });
                        if !agent.skills.is_empty() {
                            for skill in agent.skills.iter().take(4) {
                                pill(ui, skill, pal.primary_soft, pal.primary_fg_on_soft);
                            }
                        }
                    });
                });
                ui.add_space(8.0);
            }

            if let Some(i) = remove_idx {
                self.config.agent_hub.agents.remove(i);
                changed = true;
            }
            if changed {
                actions.save_config = true;
                actions.agent_sync_config = true;
            }
        });
    }

    fn build_remote_peers_agents_card(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        snap: &aether_core::agent_hub::AgentHubSnapshot,
        actions: &mut UiActions,
    ) {
        card_frame(pal).show(ui, |ui| {
            let total_remote: usize = snap.remote_peers.iter().map(|p| p.agents.len()).sum();
            ui.horizontal(|ui| {
                ui.label(semibold_text("已连接设备 · 对端 Agent 发现", 15.0, pal.text));
                pill(
                    ui,
                    &format!("{total_remote} 个远端 Agent"),
                    pal.primary_soft,
                    pal.primary_fg_on_soft,
                );
            });
            ui.add_space(4.0);
            ui.label(regular_text(
                "基于已保存/连接过的设备列表按设备开关 Agent 发现，无需改动中继服务器即可直连或密文中转通信。",
                11.5,
                pal.text_muted,
            ));
            ui.add_space(10.0);

            if self.config.saved_hosts.is_empty() {
                sub_card_frame(pal).show(ui, |ui| {
                    ui.label(regular_text(
                        "当前还没有保存的远端设备。请先在「设备」页添加或连接对端设备。",
                        12.0,
                        pal.text_muted,
                    ));
                });
                return;
            }

            let mut disc_changed = false;
            for host in &mut self.config.saved_hosts {
                let cat = snap
                    .remote_peers
                    .iter()
                    .find(|p| p.peer_id.eq_ignore_ascii_case(&host.id));
                let online = cat.is_some_and(|c| c.online);

                sub_card_frame(pal).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        status_dot(ui, if online { pal.green } else { pal.text_muted }, online);
                        ui.label(semibold_text(&host.label, 13.5, pal.text));
                        ui.label(mono_text(short_id(&host.id), 11.0, pal.text_muted));
                        if let Some(c) = cat {
                            if !c.os.is_empty() {
                                pill(ui, &c.os, pal.bg_card, pal.text_secondary);
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(regular_text("开启发现", 11.5, pal.text_secondary));
                            if toggle_switch(
                                ui,
                                "开启对端 Agent 发现",
                                &mut host.agent_discovery_enabled,
                                pal,
                            )
                            .changed()
                            {
                                disc_changed = true;
                            }
                        });
                    });

                    if !host.agent_discovery_enabled {
                        ui.add_space(4.0);
                        ui.label(regular_text("已关闭该设备的 Agent 发现", 11.5, pal.text_muted));
                    } else if let Some(c) = cat {
                        if let Some(err) = &c.error {
                            ui.add_space(4.0);
                            ui.label(regular_text(format!("状态：{err}"), 11.5, pal.amber));
                        }
                        if c.agents.is_empty() {
                            ui.add_space(4.0);
                            ui.label(regular_text(
                                if c.last_refreshed_unix == 0 {
                                    "点击右上角「刷新对端发现」拉取该设备暴露的 Agent 列表"
                                } else {
                                    "未发现对外暴露的 Agent（请确认对端已升级并开启 Agent Hub）"
                                },
                                11.5,
                                pal.text_muted,
                            ));
                        } else {
                            ui.add_space(6.0);
                            for remote_agent in &c.agents {
                                ui.horizontal_wrapped(|ui| {
                                    status_dot(
                                        ui,
                                        if remote_agent.available {
                                            pal.green
                                        } else {
                                            pal.amber
                                        },
                                        remote_agent.available,
                                    );
                                    ui.label(medium_text(&remote_agent.name, 12.5, pal.text));
                                    pill(
                                        ui,
                                        &remote_agent.adapter,
                                        pal.bg_card,
                                        pal.text_secondary,
                                    );
                                    if remote_agent.auto_wake {
                                        pill(ui, "自动唤醒", pal.green_soft, pal.green);
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if secondary_icon_btn(
                                                ui,
                                                pal,
                                                Icon::Play,
                                                "派发任务",
                                                26.0,
                                            )
                                            .clicked()
                                            {
                                                self.agent_dispatch_target =
                                                    format!("{}:{}", host.label, remote_agent.id);
                                            }
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                            }
                        }
                    }
                });
                ui.add_space(8.0);
            }

            if disc_changed {
                actions.save_config = true;
                actions.agent_sync_config = true;
                actions.agent_discover_peers = true;
            }
        });
    }

    fn build_agent_dispatch_card(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        _snap: &aether_core::agent_hub::AgentHubSnapshot,
        actions: &mut UiActions,
    ) {
        card_frame(pal).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(semibold_text("跨设备 A2A 任务派发", 15.0, pal.text));
                pill(
                    ui,
                    "JSON-RPC 2.0 + SSE",
                    pal.primary_soft,
                    pal.primary_fg_on_soft,
                );
                if self.agent_dispatch_running {
                    pill(ui, "执行中...", pal.amber_soft, pal.amber);
                }
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(medium_text("目标 Agent：", 12.5, pal.text_secondary));
                ui.add(
                    TextEdit::singleline(&mut self.agent_dispatch_target)
                        .desired_width(240.0)
                        .hint_text("例如 MacBook-Pro:claude 或 local:codex"),
                );
                ui.add_space(10.0);
                ui.label(medium_text("附带文件（可选）：", 12.5, pal.text_secondary));
                ui.add(
                    TextEdit::singleline(&mut self.agent_dispatch_file)
                        .desired_width((ui.available_width() - 120.0).max(160.0))
                        .hint_text("本地文件路径（自动转为 aether://artifact/... 校验传输）"),
                );
            });

            ui.add_space(8.0);
            ui.add(
                TextEdit::multiline(&mut self.agent_dispatch_prompt)
                    .desired_rows(3)
                    .desired_width(ui.available_width())
                    .hint_text(
                        "输入要分派给目标 Agent 的指令，例如：检查对端仓库最新提交并总结改动...",
                    ),
            );

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let can_send = !self.agent_dispatch_running
                    && !self.agent_dispatch_target.trim().is_empty()
                    && !self.agent_dispatch_prompt.trim().is_empty();
                ui.add_enabled_ui(can_send, |ui| {
                    if primary_icon_btn(
                        ui,
                        pal,
                        Icon::Play,
                        if self.agent_dispatch_running {
                            "等待对端响应..."
                        } else {
                            "发送 A2A 任务"
                        },
                        34.0,
                    )
                    .clicked()
                    {
                        actions.agent_dispatch_task = Some((
                            self.agent_dispatch_target.trim().to_string(),
                            self.agent_dispatch_prompt.trim().to_string(),
                            self.agent_dispatch_file.trim().to_string(),
                        ));
                    }
                });
                if !self.agent_dispatch_output.is_empty() {
                    ui.add_space(8.0);
                    if secondary_btn(ui, pal, "清空输出", Vec2::new(80.0, 34.0)).clicked() {
                        self.agent_dispatch_output.clear();
                    }
                }
            });

            if !self.agent_dispatch_output.is_empty() {
                ui.add_space(8.0);
                sub_card_frame(pal).show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("agent_dispatch_output_scroll")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            ui.label(mono_text(&self.agent_dispatch_output, 12.0, pal.text));
                        });
                });
            }
        });
    }

    fn build_agent_tasks_timeline_card(
        &mut self,
        ui: &mut egui::Ui,
        pal: &AetherPalette,
        snap: &aether_core::agent_hub::AgentHubSnapshot,
        actions: &mut UiActions,
    ) {
        card_frame(pal).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(semibold_text("最近 A2A 协作任务", 15.0, pal.text));
                pill(
                    ui,
                    &format!("{} 条记录", snap.recent_tasks.len()),
                    pal.bg_elevated,
                    pal.text_secondary,
                );
            });
            ui.add_space(8.0);

            if snap.recent_tasks.is_empty() {
                ui.label(regular_text(
                    "暂无任务记录。可从上方派发任务，或通过 MCP (`aether-viewer mcp-hub`) / CLI (`aether-viewer agent send`) 调用。",
                    12.0,
                    pal.text_muted,
                ));
                return;
            }

            for task in snap.recent_tasks.iter().take(12) {
                let (st_bg, st_fg) = match task.state {
                    TaskState::Completed => (pal.green_soft, pal.green),
                    TaskState::Working | TaskState::Submitted => {
                        (pal.primary_soft, pal.primary_fg_on_soft)
                    }
                    TaskState::InputRequired => (pal.amber_soft, pal.amber),
                    TaskState::Failed | TaskState::Canceled => (pal.red_soft, pal.red_fg),
                };
                sub_card_frame(pal).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, task.state.as_str(), st_bg, st_fg);
                        ui.label(mono_text(&task.task_id, 11.5, pal.text_muted));
                        ui.label(medium_text(
                            format!("{}:{}", task.target_peer, task.target_agent),
                            12.5,
                            pal.text,
                        ));
                        ui.label(regular_text(
                            format!("← {} ({})", task.caller_agent, short_id(&task.caller_peer)),
                            11.5,
                            pal.text_muted,
                        ));
                        if !task.state.is_terminal() && task.target_peer == "local" {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if danger_soft_btn(ui, pal, "取消", Vec2::new(52.0, 22.0))
                                        .clicked()
                                    {
                                        actions.agent_cancel_task = Some(task.task_id.clone());
                                    }
                                },
                            );
                        }
                    });
                    if !task.prompt_preview.is_empty() {
                        ui.add_space(3.0);
                        ui.label(regular_text(
                            format!("指令：{}", task.prompt_preview),
                            12.0,
                            pal.text_secondary,
                        ));
                    }
                    if !task.output_preview.is_empty() {
                        ui.label(mono_text(
                            format!("结果：{}", task.output_preview),
                            11.5,
                            pal.text_muted,
                        ));
                    }
                });
                ui.add_space(6.0);
            }
        });
    }

    pub(crate) fn build_add_agent_modal(
        &mut self,
        ctx: &egui::Context,
        pal: &AetherPalette,
        actions: &mut UiActions,
    ) {
        let mut keep_open = self.show_add_agent_modal;
        let dismissed = show_dashboard_dialog(ctx, pal, "add_agent_modal", 480.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(semibold_text("注册本地 AI Agent", 16.0, pal.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if dialog_close_button(ui, pal) {
                        keep_open = false;
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(regular_text(
                "注册到本机 AetherDesk A2A 网关后，可被本地或其他已授权设备通过 A2A / MCP 统一发现并调用。",
                11.5,
                pal.text_muted,
            ));
            ui.add_space(10.0);

            ui.label(medium_text("适配器类型", 12.5, pal.text_secondary));
            ui.horizontal_wrapped(|ui| {
                for adapter in [
                    LocalAgentAdapter::CodexCli,
                    LocalAgentAdapter::ClaudeCli,
                    LocalAgentAdapter::AgyCli,
                    LocalAgentAdapter::A2aHttp,
                    LocalAgentAdapter::CustomCli,
                ] {
                    let selected = self.new_agent_adapter == adapter;
                    let bg = if selected {
                        pal.primary_soft
                    } else {
                        pal.bg_elevated
                    };
                    let fg = if selected {
                        pal.primary_fg_on_soft
                    } else {
                        pal.text
                    };
                    let btn = egui::Button::new(
                        RichText::new(adapter.display_label()).size(12.0).color(fg),
                    )
                    .fill(bg)
                    .corner_radius(7.0);
                    if ui.add(btn).clicked() {
                        self.new_agent_adapter = adapter;
                        if self.new_agent_id.trim().is_empty() {
                            self.new_agent_id = match adapter {
                                LocalAgentAdapter::CodexCli => "codex".into(),
                                LocalAgentAdapter::ClaudeCli => "claude".into(),
                                LocalAgentAdapter::AgyCli => "agy".into(),
                                LocalAgentAdapter::A2aHttp => "http-agent".into(),
                                LocalAgentAdapter::CustomCli => "custom-cli".into(),
                            };
                        }
                    }
                }
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(medium_text(
                        "Agent ID（唯一标识）",
                        12.0,
                        pal.text_secondary,
                    ));
                    ui.add(
                        TextEdit::singleline(&mut self.new_agent_id)
                            .desired_width(200.0)
                            .hint_text("例如 codex / xcode-agent"),
                    );
                });
                ui.vertical(|ui| {
                    ui.label(medium_text("显示名称", 12.0, pal.text_secondary));
                    ui.add(
                        TextEdit::singleline(&mut self.new_agent_name)
                            .desired_width(220.0)
                            .hint_text("例如 Mac Xcode Agent"),
                    );
                });
            });

            ui.add_space(8.0);
            if self.new_agent_adapter == LocalAgentAdapter::A2aHttp {
                ui.label(medium_text(
                    "上游 A2A JSON-RPC URL",
                    12.0,
                    pal.text_secondary,
                ));
                ui.add(
                    TextEdit::singleline(&mut self.new_agent_url)
                        .desired_width(ui.available_width())
                        .hint_text("http://127.0.0.1:8080/rpc"),
                );
            } else {
                ui.label(medium_text(
                    "可执行文件路径（留空则自动探测 PATH）",
                    12.0,
                    pal.text_secondary,
                ));
                ui.add(
                    TextEdit::singleline(&mut self.new_agent_exe)
                        .desired_width(ui.available_width())
                        .hint_text("留空自动查找 codex / claude / agy"),
                );
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(medium_text(
                        "默认工作目录（可选）",
                        12.0,
                        pal.text_secondary,
                    ));
                    ui.add(
                        TextEdit::singleline(&mut self.new_agent_cwd)
                            .desired_width(210.0)
                            .hint_text("例如 ~/projects"),
                    );
                });
                ui.vertical(|ui| {
                    ui.label(medium_text(
                        "技能标签（逗号分隔）",
                        12.0,
                        pal.text_secondary,
                    ));
                    ui.add(
                        TextEdit::singleline(&mut self.new_agent_skills)
                            .desired_width(210.0)
                            .hint_text("coding, review, build"),
                    );
                });
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                toggle_switch(ui, "对外暴露新 Agent", &mut self.new_agent_expose, pal);
                ui.label(medium_text(
                    "允许已授权的对端设备发现并调用",
                    12.5,
                    pal.text,
                ));
            });

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let can_save = !self.new_agent_id.trim().is_empty();
                ui.add_enabled_ui(can_save, |ui| {
                    if primary_icon_btn(ui, pal, Icon::CheckCircle, "确认注册", 34.0).clicked()
                    {
                        let skills: Vec<String> = self
                            .new_agent_skills
                            .split([',', '，', ' '])
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect();
                        let new_cfg = LocalAgentConfig {
                            id: self.new_agent_id.trim().to_string(),
                            name: if self.new_agent_name.trim().is_empty() {
                                self.new_agent_id.trim().to_string()
                            } else {
                                self.new_agent_name.trim().to_string()
                            },
                            description: format!(
                                "{} bridged via AetherDesk A2A Hub",
                                self.new_agent_adapter.display_label()
                            ),
                            adapter: self.new_agent_adapter,
                            enabled: true,
                            expose_to_peers: self.new_agent_expose,
                            executable: self.new_agent_exe.trim().to_string(),
                            endpoint_url: self.new_agent_url.trim().to_string(),
                            auth_token: String::new(),
                            default_cwd: self.new_agent_cwd.trim().to_string(),
                            model: String::new(),
                            extra_args: Vec::new(),
                            skills: if skills.is_empty() {
                                vec!["general".to_string()]
                            } else {
                                skills
                            },
                            auto_approve: false,
                        };
                        if self.config.upsert_local_agent(new_cfg) {
                            actions.save_config = true;
                            actions.agent_sync_config = true;
                            self.new_agent_id.clear();
                            self.new_agent_name.clear();
                            self.new_agent_exe.clear();
                            self.new_agent_url.clear();
                            self.new_agent_cwd.clear();
                            self.new_agent_skills.clear();
                            keep_open = false;
                        }
                    }
                });
                ui.add_space(8.0);
                if secondary_btn(ui, pal, "取消", Vec2::new(72.0, 34.0)).clicked() {
                    keep_open = false;
                }
            });
        });
        if dismissed {
            keep_open = false;
        }
        self.show_add_agent_modal = keep_open;
    }
}
