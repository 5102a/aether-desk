//! Host-side Local-Only Safety Floating Orb (`被控端安全小浮窗`).
//!
//! Security & UX design:
//! - Automatically appears as a compact `46×46` pt floating orb (rendering the official AetherDesk
//!   Brand Logo + live pulse indicator) whenever this machine enters an active controlled state
//!   (`HostStatus::Connected`), unless disabled in Settings (`show_host_floating_orb = false`).
//! - **Strict local-only interaction**:
//!   - Synchronizes its exact physical screen rectangle via
//!     `aether_core::platform::privacy::set_local_safety_orb_rect(...)` so `WinInputInjector`
//!     drops any remote pointer/click/scroll event targeting the orb or its expanded menu.
//!   - `WH_MOUSE_LL` local-input blocking explicitly bypasses physical mouse travel & clicks
//!     on this orb, so the local Host user can ALWAYS click it to force-disconnect even when the
//!     remote controller locked local keyboard/mouse!
//! - **Free drag + edge-snap + half-hide (贴边吸边与半隐藏)**:
//!   - Drag anywhere on screen; releasing near the left or right monitor edge snaps to that edge.
//!   - When snapped and idle (cursor away for 2.5s), collapses to a sleek `22×46` pt edge peek tab.
//!   - Hovering expands back to `46×46`; clicking toggles the `280×350` pt Security Quick Panel
//!     (force disconnect, live input-control toggle, clipboard/file/terminal toggles, emergency
//!     privacy-screen unlock, open main window, hide to edge).

use std::sync::Arc;
use std::time::{Duration, Instant};

use aether_core::platform::privacy::set_local_safety_orb_rect;
use aether_core::protocol::control::PathMode;
use aether_renderer::SecondarySurface;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText, Sense,
    Stroke, Vec2,
};
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes, WindowLevel};

use crate::fonts::AetherPalette;
use crate::icons::{paint_brand_logo, paint_icon, Icon};

pub const ORB_SIZE_PT: f64 = 46.0;
pub const ORB_PEEK_W_PT: f64 = 22.0;
pub const PANEL_W_PT: f64 = 290.0;
pub const PANEL_H_PT: f64 = 408.0;
const EDGE_SNAP_THRESHOLD_PT: f64 = 56.0;
const HALF_HIDE_IDLE_SECS: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbEdgeSnap {
    Free,
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct HostOrbSnapshot {
    #[allow(dead_code)]
    pub peer_id: String,
    pub peer_name: String,
    pub peer_os: String,
    pub path_mode: PathMode,
    pub connected_secs: u64,
    pub input_allowed: bool,
    pub clipboard_allowed: bool,
    pub file_allowed: bool,
    pub terminal_allowed: bool,
    pub privacy_active: bool,
    pub is_preview: bool,
}

#[derive(Debug, Default)]
pub struct HostOrbActions {
    pub force_disconnect: bool,
    pub set_input_allowed: Option<bool>,
    pub set_clipboard_allowed: Option<bool>,
    pub set_file_allowed: Option<bool>,
    pub set_terminal_allowed: Option<bool>,
    pub disable_privacy: bool,
    pub show_main_window: bool,
    pub disable_orb_in_settings: bool,
    pub close_preview: bool,
}

pub struct HostSafetyOrbWindow {
    pub window: Arc<Window>,
    pub surface: SecondarySurface,
    pub egui_ctx: egui::Context,
    pub egui_state: egui_winit::State,
    pub egui_renderer: egui_wgpu::Renderer,
    pub size: (u32, u32),

    // Position & interaction state (in physical screen pixels for anchor)
    pub anchor_phys: (i32, i32),
    pub snap: OrbEdgeSnap,
    pub expanded: bool,
    pub half_hidden: bool,
    pub hovered: bool,
    pub last_hover_left: Option<Instant>,

    // Manual drag tracking (distinguishes click vs drag cleanly)
    pub dragging: bool,
    pub drag_moved: bool,
    pub drag_start_cursor_phys: (i32, i32),
    pub drag_start_win_phys: (i32, i32),
    pub last_cursor_local: (f64, f64),
    #[allow(dead_code)]
    pub opened_at: Instant,
}

impl Drop for HostSafetyOrbWindow {
    fn drop(&mut self) {
        set_local_safety_orb_rect(None);
    }
}

impl HostSafetyOrbWindow {
    pub fn create(
        event_loop: &ActiveEventLoop,
        presenter: &aether_renderer::WindowPresenter,
        dark: bool,
        monitor_hint: Option<&winit::monitor::MonitorHandle>,
    ) -> anyhow::Result<Self> {
        #[allow(unused_mut)]
        let mut attrs = WindowAttributes::default()
            .with_title("AetherDesk 安全浮窗")
            .with_decorations(false)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_inner_size(LogicalSize::new(ORB_SIZE_PT, ORB_SIZE_PT));

        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs
                .with_skip_taskbar(true)
                .with_no_redirection_bitmap(false);
        }

        let window = Arc::new(event_loop.create_window(attrs)?);
        crate::apply_rounded_window_corners(&window);

        // Position near right edge (~28% from top) of the chosen monitor (never crowding corners).
        let mon = monitor_hint
            .cloned()
            .or_else(|| window.current_monitor())
            .or_else(|| window.primary_monitor());
        let scale = window.scale_factor();
        let orb_px = (ORB_SIZE_PT * scale).round() as i32;
        let (init_x, init_y) = if let Some(m) = mon {
            let pos = m.position();
            let sz = m.size();
            let x = pos.x + sz.width as i32 - orb_px - (12.0 * scale).round() as i32;
            let y = pos.y + (sz.height as f64 * 0.28).round() as i32;
            (x, y)
        } else {
            (120, 180)
        };
        window.set_outer_position(PhysicalPosition::new(init_x, init_y));

        let sz = window.inner_size();
        let (w, h) = (sz.width.max(1), sz.height.max(1));
        let surface = presenter.create_secondary_surface(window.clone(), w, h)?;

        let egui_ctx = egui::Context::default();
        crate::fonts::install_cjk_fonts(&egui_ctx);
        crate::fonts::apply_aether_theme(&egui_ctx, dark);
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(scale as f32),
            None,
            None,
        );
        let egui_renderer = egui_wgpu::Renderer::new(
            presenter.renderer.device(),
            surface.format(),
            egui_wgpu::RendererOptions::default(),
        );

        let orb = Self {
            window,
            surface,
            egui_ctx,
            egui_state,
            egui_renderer,
            size: (w, h),
            anchor_phys: (init_x, init_y),
            snap: OrbEdgeSnap::Right,
            expanded: false,
            half_hidden: false,
            hovered: false,
            last_hover_left: Some(Instant::now()),
            dragging: false,
            drag_moved: false,
            drag_start_cursor_phys: (0, 0),
            drag_start_win_phys: (init_x, init_y),
            last_cursor_local: (0.0, 0.0),
            opened_at: Instant::now(),
        };
        orb.sync_security_rect();
        orb.window.request_redraw();
        Ok(orb)
    }

    pub fn sync_security_rect(&self) {
        if let Ok(pos) = self.window.outer_position() {
            let sz = self.window.outer_size();
            set_local_safety_orb_rect(Some((
                pos.x,
                pos.y,
                pos.x + sz.width as i32,
                pos.y + sz.height as i32,
            )));
        }
    }

    /// Re-assert `HWND_TOPMOST` without stealing focus so the local Safety Orb always stays
    /// visible & clickable ABOVE the full-screen privacy curtain on Windows.
    pub fn ensure_topmost_above_curtain(&self) {
        #[cfg(target_os = "windows")]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            #[link(name = "user32")]
            extern "system" {
                fn SetWindowPos(
                    hwnd: isize,
                    hwnd_insert_after: isize,
                    x: i32,
                    y: i32,
                    cx: i32,
                    cy: i32,
                    flags: u32,
                ) -> i32;
            }
            if let Ok(handle) = self.window.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    const HWND_TOPMOST: isize = -1;
                    const SWP_NOSIZE: u32 = 0x0001;
                    const SWP_NOMOVE: u32 = 0x0002;
                    const SWP_NOACTIVATE: u32 = 0x0010;
                    let _ = unsafe {
                        SetWindowPos(
                            win32.hwnd.get(),
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                        )
                    };
                }
            }
        }
    }

    pub fn next_wake_deadline(&self, connected: bool, privacy_active: bool) -> Option<Instant> {
        let now = Instant::now();
        let mut dl: Option<Instant> = None;
        if !self.expanded
            && !self.dragging
            && !self.hovered
            && !self.half_hidden
            && self.snap != OrbEdgeSnap::Free
        {
            if let Some(left_at) = self.last_hover_left {
                dl = Some(left_at + Duration::from_secs(HALF_HIDE_IDLE_SECS));
            }
        }
        if (connected && self.expanded) || privacy_active {
            let tick = now + Duration::from_secs(1);
            dl = Some(dl.map_or(tick, |cur| cur.min(tick)));
        }
        dl
    }

    fn current_monitor_bounds(&self) -> (i32, i32, i32, i32) {
        if let Some(m) = self
            .window
            .current_monitor()
            .or_else(|| self.window.primary_monitor())
        {
            let p = m.position();
            let s = m.size();
            (p.x, p.y, p.x + s.width as i32, p.y + s.height as i32)
        } else {
            (0, 0, 1920, 1080)
        }
    }

    /// Re-apply exact window size & position for current `(expanded, half_hidden, snap)` state.
    pub fn apply_geometry(&mut self) {
        let scale = self.window.scale_factor();
        let (ml, mt, mr, mb) = self.current_monitor_bounds();
        let orb_px = (ORB_SIZE_PT * scale).round() as i32;
        let peek_px = (ORB_PEEK_W_PT * scale).round() as i32;
        let panel_w_px = (PANEL_W_PT * scale).round() as i32;
        let panel_h_px = (PANEL_H_PT * scale).round() as i32;

        if self.expanded {
            self.half_hidden = false;
            let x = match self.snap {
                OrbEdgeSnap::Right => (mr - panel_w_px - (12.0 * scale).round() as i32).max(ml + 8),
                OrbEdgeSnap::Left => (ml + (12.0 * scale).round() as i32).min(mr - panel_w_px - 8),
                OrbEdgeSnap::Free => self
                    .anchor_phys
                    .0
                    .clamp(ml + 8, (mr - panel_w_px - 8).max(ml + 8)),
            };
            let y = self
                .anchor_phys
                .1
                .clamp(mt + 8, (mb - panel_h_px - 12).max(mt + 8));
            let _ = self
                .window
                .request_inner_size(LogicalSize::new(PANEL_W_PT, PANEL_H_PT));
            self.window.set_outer_position(PhysicalPosition::new(x, y));
        } else if self.half_hidden && self.snap != OrbEdgeSnap::Free {
            let x = match self.snap {
                OrbEdgeSnap::Left => ml,
                OrbEdgeSnap::Right => mr - peek_px,
                OrbEdgeSnap::Free => self.anchor_phys.0,
            };
            let y = self
                .anchor_phys
                .1
                .clamp(mt + 12, (mb - orb_px - 12).max(mt + 12));
            self.anchor_phys.1 = y;
            let _ = self
                .window
                .request_inner_size(LogicalSize::new(ORB_PEEK_W_PT, ORB_SIZE_PT));
            self.window.set_outer_position(PhysicalPosition::new(x, y));
        } else {
            let x = match self.snap {
                OrbEdgeSnap::Left => ml + (6.0 * scale).round() as i32,
                OrbEdgeSnap::Right => mr - orb_px - (6.0 * scale).round() as i32,
                OrbEdgeSnap::Free => self
                    .anchor_phys
                    .0
                    .clamp(ml + 4, (mr - orb_px - 4).max(ml + 4)),
            };
            let y = self
                .anchor_phys
                .1
                .clamp(mt + 12, (mb - orb_px - 12).max(mt + 12));
            self.anchor_phys = (x, y);
            let _ = self
                .window
                .request_inner_size(LogicalSize::new(ORB_SIZE_PT, ORB_SIZE_PT));
            self.window.set_outer_position(PhysicalPosition::new(x, y));
        }
        self.sync_security_rect();
        self.ensure_topmost_above_curtain();
        self.window.request_redraw();
    }

    pub fn tick_auto_half_hide(&mut self) {
        if !self.expanded
            && !self.dragging
            && !self.hovered
            && !self.half_hidden
            && self.snap != OrbEdgeSnap::Free
        {
            if let Some(left_at) = self.last_hover_left {
                if left_at.elapsed() >= Duration::from_secs(HALF_HIDE_IDLE_SECS) {
                    self.half_hidden = true;
                    self.apply_geometry();
                }
            }
        }
    }

    pub fn handle_window_event(&mut self, event: &WindowEvent) -> bool {
        let _ = self.egui_state.on_window_event(&self.window, event);
        match event {
            WindowEvent::Resized(new_size) => {
                self.size = (new_size.width.max(1), new_size.height.max(1));
                self.sync_security_rect();
                true
            }
            WindowEvent::Moved(_) => {
                self.sync_security_rect();
                false
            }
            WindowEvent::CursorEntered { .. } => {
                self.hovered = true;
                self.last_hover_left = None;
                if self.half_hidden && !self.expanded {
                    self.half_hidden = false;
                    self.apply_geometry();
                }
                self.window.request_redraw();
                false
            }
            WindowEvent::CursorLeft { .. } => {
                self.hovered = false;
                if !self.expanded && !self.dragging {
                    self.last_hover_left = Some(Instant::now());
                }
                self.window.request_redraw();
                false
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_cursor_local = (position.x, position.y);
                if self.dragging && !self.expanded {
                    if let Ok(win_pos) = self.window.outer_position() {
                        let screen_x = win_pos.x + position.x.round() as i32;
                        let screen_y = win_pos.y + position.y.round() as i32;
                        let dx = screen_x - self.drag_start_cursor_phys.0;
                        let dy = screen_y - self.drag_start_cursor_phys.1;
                        if dx.abs() > 4 || dy.abs() > 4 {
                            self.drag_moved = true;
                        }
                        if self.drag_moved {
                            let nx = self.drag_start_win_phys.0 + dx;
                            let ny = self.drag_start_win_phys.1 + dy;
                            self.anchor_phys = (nx, ny);
                            self.snap = OrbEdgeSnap::Free;
                            self.window
                                .set_outer_position(PhysicalPosition::new(nx, ny));
                            self.sync_security_rect();
                        }
                    }
                }
                false
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if !self.expanded {
                    match state {
                        ElementState::Pressed => {
                            if let Ok(win_pos) = self.window.outer_position() {
                                self.dragging = true;
                                self.drag_moved = false;
                                self.drag_start_win_phys = (win_pos.x, win_pos.y);
                                self.drag_start_cursor_phys = (
                                    win_pos.x + self.last_cursor_local.0.round() as i32,
                                    win_pos.y + self.last_cursor_local.1.round() as i32,
                                );
                            }
                        }
                        ElementState::Released => {
                            if self.dragging {
                                let was_drag = self.drag_moved;
                                self.dragging = false;
                                self.drag_moved = false;
                                if was_drag {
                                    // Edge-snap check when released near monitor left/right edge
                                    let scale = self.window.scale_factor();
                                    let thresh = (EDGE_SNAP_THRESHOLD_PT * scale).round() as i32;
                                    let orb_px = (ORB_SIZE_PT * scale).round() as i32;
                                    let (ml, mt, mr, mb) = self.current_monitor_bounds();
                                    let (wx, wy) = self.anchor_phys;
                                    if wx - ml <= thresh {
                                        self.snap = OrbEdgeSnap::Left;
                                    } else if mr - (wx + orb_px) <= thresh {
                                        self.snap = OrbEdgeSnap::Right;
                                    } else {
                                        self.snap = OrbEdgeSnap::Free;
                                    }
                                    self.anchor_phys.1 =
                                        wy.clamp(mt + 12, (mb - orb_px - 12).max(mt + 12));
                                    self.half_hidden = false;
                                    self.last_hover_left = Some(Instant::now());
                                    self.apply_geometry();
                                } else {
                                    // Crisp click -> expand Safety Quick Panel!
                                    self.expanded = true;
                                    self.half_hidden = false;
                                    self.apply_geometry();
                                }
                            }
                        }
                    }
                }
                self.window.request_redraw();
                false
            }
            _ => false,
        }
    }

    pub fn render(
        &mut self,
        presenter: &aether_renderer::WindowPresenter,
        pal: &AetherPalette,
        snap: &HostOrbSnapshot,
    ) -> HostOrbActions {
        let mut actions = HostOrbActions::default();
        self.tick_auto_half_hide();

        let (w, h) = self.size;
        if w == 0 || h == 0 {
            return actions;
        }
        self.surface.resize(presenter.renderer.device(), w, h);

        let raw_input = self.egui_state.take_egui_input(&self.window);
        let mut collapse_requested = false;
        let mut hide_edge_requested = false;
        let is_expanded = self.expanded;
        let is_half_hidden = self.half_hidden;
        let edge_snap = self.snap;
        let is_hovered = self.hovered;

        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            let rect = ui.max_rect();
            if !is_expanded {
                render_compact_orb(ui, rect, pal, is_half_hidden, edge_snap, is_hovered);
            } else {
                render_expanded_safety_panel(
                    ui,
                    rect,
                    pal,
                    snap,
                    &mut actions,
                    &mut collapse_requested,
                    &mut hide_edge_requested,
                );
            }
        });

        self.egui_state
            .handle_platform_output(&self.window, full_output.platform_output);

        let paint_jobs = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);
        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [w, h],
            pixels_per_point: full_output.pixels_per_point,
        };

        let device = presenter.renderer.device();
        let queue = presenter.renderer.queue();
        let mut textures_delta = full_output.textures_delta;
        for (id, deltas) in textures_delta.set.drain() {
            for delta in &deltas {
                self.egui_renderer.update_texture(device, queue, id, delta);
            }
        }

        let egui_renderer = &mut self.egui_renderer;
        self.surface.present_overlay(
            device,
            queue,
            |device, queue, encoder, target_view, _, _| {
                let user_cmds =
                    egui_renderer.update_buffers(device, queue, encoder, &paint_jobs, &screen_desc);
                {
                    let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("aether-safety-orb-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.04,
                                    g: 0.06,
                                    b: 0.11,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    let mut pass = pass.forget_lifetime();
                    egui_renderer.render(&mut pass, &paint_jobs, &screen_desc);
                }
                user_cmds
            },
        );

        for id in &textures_delta.free {
            self.egui_renderer.free_texture(id);
        }

        if hide_edge_requested {
            self.expanded = false;
            if self.snap == OrbEdgeSnap::Free {
                self.snap = OrbEdgeSnap::Right;
            }
            self.half_hidden = true;
            self.apply_geometry();
        } else if collapse_requested {
            self.expanded = false;
            self.half_hidden = false;
            self.last_hover_left = Some(Instant::now());
            self.apply_geometry();
        }

        actions
    }
}

fn render_compact_orb(
    ui: &mut egui::Ui,
    rect: Rect,
    pal: &AetherPalette,
    half_hidden: bool,
    snap: OrbEdgeSnap,
    hovered: bool,
) {
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), Color32::from_rgb(12, 20, 40));

    let border_col = if hovered {
        Color32::from_rgb(56, 189, 248)
    } else {
        Color32::from_rgba_unmultiplied(56, 189, 248, 130)
    };
    p.rect_stroke(
        rect.shrink(0.75),
        CornerRadius::same(10),
        Stroke::new(1.2, border_col),
        egui::StrokeKind::Inside,
    );

    if half_hidden {
        // Sleek edge-peek tab: partial AetherDesk logo sliver + pulsing emerald indicator
        let logo_size = 24.0;
        let cx = match snap {
            OrbEdgeSnap::Left => rect.right() - 7.0,
            OrbEdgeSnap::Right => rect.left() + 7.0,
            OrbEdgeSnap::Free => rect.center().x,
        };
        let logo_rect =
            Rect::from_center_size(egui::pos2(cx, rect.center().y), Vec2::splat(logo_size));
        paint_brand_logo(p, logo_rect);
        let dot_x = match snap {
            OrbEdgeSnap::Left => rect.right() - 5.0,
            _ => rect.left() + 5.0,
        };
        p.circle_filled(egui::pos2(dot_x, rect.top() + 8.0), 3.2, pal.green);
    } else {
        // Full compact 46x46 official AetherDesk Logo orb with live status dot
        let logo_rect = rect.shrink(6.0);
        paint_brand_logo(p, logo_rect);
        let dot_pos = egui::pos2(rect.right() - 8.5, rect.top() + 8.5);
        p.circle_filled(dot_pos, 4.8, Color32::from_rgb(12, 20, 40));
        p.circle_filled(dot_pos, 3.4, pal.green);
    }
}

fn render_expanded_safety_panel(
    ui: &mut egui::Ui,
    rect: Rect,
    pal: &AetherPalette,
    snap: &HostOrbSnapshot,
    actions: &mut HostOrbActions,
    collapse_requested: &mut bool,
    hide_edge_requested: &mut bool,
) {
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(12), pal.bg_card);
    p.rect_stroke(
        rect.shrink(0.5),
        CornerRadius::same(12),
        Stroke::new(1.0, pal.primary_border),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink(14.0);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

    // 1. Header: Brand Logo + title + edge-hide & collapse buttons
    child.horizontal(|ui| {
        let (logo_r, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        paint_brand_logo(ui.painter(), logo_r);
        ui.label(
            RichText::new(if snap.is_preview {
                "被控安全浮窗（预览）"
            } else {
                "正在被远程控制"
            })
            .size(13.5)
            .strong()
            .color(pal.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (close_r, close_resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
            if close_resp.hovered() {
                ui.painter().rect_filled(close_r, 6.0, pal.bg_elevated);
            }
            paint_icon(
                ui.painter(),
                close_r.shrink(5.0),
                Icon::Close,
                pal.text_secondary,
            );
            if close_resp.clicked() {
                *collapse_requested = true;
            }

            let (hide_r, hide_resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
            if hide_resp.hovered() {
                ui.painter().rect_filled(hide_r, 6.0, pal.bg_elevated);
            }
            paint_icon(
                ui.painter(),
                hide_r.shrink(5.0),
                Icon::CaretRight,
                pal.text_secondary,
            );
            if hide_resp.on_hover_text("贴边半隐藏").clicked() {
                *hide_edge_requested = true;
            }
        });
    });

    // 2. Peer summary & local-only security badge
    Frame::new()
        .fill(pal.bg_input)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(&mut child, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.painter().circle_filled(
                    egui::pos2(ui.cursor().left() + 4.0, ui.cursor().top() + 8.0),
                    3.5,
                    pal.green,
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new(&snap.peer_name)
                        .size(13.0)
                        .strong()
                        .color(pal.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mins = snap.connected_secs / 60;
                    let secs = snap.connected_secs % 60;
                    ui.label(
                        RichText::new(format!("{mins:02}:{secs:02}"))
                            .monospace()
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                });
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                let path_text = match snap.path_mode {
                    PathMode::DirectP2p => "直连 P2P",
                    PathMode::RelayFallback => "中继转发",
                };
                ui.label(
                    RichText::new(format!("{} · {}", snap.peer_os, path_text))
                        .size(11.0)
                        .color(pal.text_secondary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("仅本机可点").size(10.5).color(pal.green));
                });
            });
        });

    // 3. Quick live permission switches (host owner override)
    child.label(
        RichText::new("快捷授权控制")
            .size(11.5)
            .color(pal.text_muted),
    );
    let mut input_on = snap.input_allowed;
    let mut clip_on = snap.clipboard_allowed;
    let mut file_on = snap.file_allowed;
    let mut term_on = snap.terminal_allowed;

    if orb_toggle_row(&mut child, pal, "允许远程操作键鼠", &mut input_on) {
        actions.set_input_allowed = Some(input_on);
    }
    if orb_toggle_row(&mut child, pal, "允许同步剪贴板", &mut clip_on) {
        actions.set_clipboard_allowed = Some(clip_on);
    }
    if orb_toggle_row(&mut child, pal, "允许文件传输", &mut file_on) {
        actions.set_file_allowed = Some(file_on);
    }
    if orb_toggle_row(&mut child, pal, "允许远程终端", &mut term_on) {
        actions.set_terminal_allowed = Some(term_on);
    }

    if snap.privacy_active {
        let (btn_r, resp) =
            child.allocate_exact_size(Vec2::new(child.available_width(), 30.0), Sense::click());
        let bg = if resp.hovered() {
            pal.amber_soft.linear_multiply(1.3)
        } else {
            pal.amber_soft
        };
        child.painter().rect_filled(btn_r, 8.0, bg);
        child.painter().rect_stroke(
            btn_r,
            8.0,
            Stroke::new(1.0, pal.amber.linear_multiply(0.5)),
            egui::StrokeKind::Inside,
        );
        child.painter().text(
            btn_r.center(),
            Align2::CENTER_CENTER,
            "紧急解除防窥屏",
            FontId::proportional(12.0),
            pal.amber,
        );
        if resp.clicked() {
            actions.disable_privacy = true;
        }
    }

    child.add_space(2.0);

    // 4. Primary danger CTA: Force Disconnect immediately
    let (cta_r, cta_resp) =
        child.allocate_exact_size(Vec2::new(child.available_width(), 36.0), Sense::click());
    let cta_bg = if cta_resp.hovered() {
        Color32::from_rgb(220, 38, 38)
    } else {
        Color32::from_rgb(239, 68, 68)
    };
    child.painter().rect_filled(cta_r, 9.0, cta_bg);
    child.painter().text(
        cta_r.center(),
        Align2::CENTER_CENTER,
        if snap.is_preview {
            "关闭预览浮窗"
        } else {
            "强制断开远程连接"
        },
        FontId::proportional(13.0),
        Color32::WHITE,
    );
    if cta_resp.clicked() {
        if snap.is_preview {
            actions.close_preview = true;
        } else {
            actions.force_disconnect = true;
        }
    }

    // 5. Footer quick links
    child.horizontal(|ui| {
        if ui
            .add(
                egui::Button::new(
                    RichText::new("打开主界面")
                        .size(11.5)
                        .color(pal.text_secondary),
                )
                .fill(pal.bg_input)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(7)),
            )
            .clicked()
        {
            actions.show_main_window = true;
            *collapse_requested = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("设置中关闭").size(11.5).color(pal.text_muted))
                        .frame(false),
                )
                .clicked()
            {
                actions.disable_orb_in_settings = true;
            }
        });
    });
}

fn orb_toggle_row(ui: &mut egui::Ui, pal: &AetherPalette, label: &str, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.5).color(pal.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(34.0, 18.0), Sense::click());
            if resp.clicked() {
                *value = !*value;
                changed = true;
            }
            let track = if *value { pal.primary } else { pal.bg_input };
            ui.painter().rect_filled(r, 9.0, track);
            ui.painter().rect_stroke(
                r,
                9.0,
                Stroke::new(1.0, if *value { pal.primary } else { pal.border }),
                egui::StrokeKind::Inside,
            );
            let knob_x = if *value {
                r.right() - 9.0
            } else {
                r.left() + 9.0
            };
            ui.painter()
                .circle_filled(egui::pos2(knob_x, r.center().y), 6.5, Color32::WHITE);
        });
    });
    changed
}
