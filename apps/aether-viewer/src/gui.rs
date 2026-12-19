//! Native desktop Viewer window backed by `winit 0.30` + `aether-renderer` (`wgpu 30`)
//! + Windows Media Foundation D3D11 hardware decoder + cross-OS HID input capture.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::config::ViewerConfig;
use aether_core::desktop_session::{
    spawn_pointer_coalescer, spawn_reliable_input_sender, spawn_viewer_direct_upgrade,
    LatestFrameSlot,
};
use aether_core::media::traits::EncodedFrame;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use aether_core::media::traits::VideoDecoder;
use aether_core::platform::current_os;
use aether_core::platform::input_map::{
    adjust_scroll_delta, is_cursor_inside_video_rect, normalize_cursor_point_in_letterbox,
    scale_cursor_rgba_proportional, translate_modifier_hid, HeldKeyTracker,
};
#[cfg(target_os = "macos")]
use aether_core::platform::macos::MacVideoDecoder;
#[cfg(target_os = "windows")]
use aether_core::platform::windows::{LowLevelKeyboardHook, MfD3d11VideoDecoder};
use aether_core::protocol::control::{
    ClientCapabilities, ControlMessage, KeyframeReason, TelemetrySnapshot,
};
use aether_core::protocol::input::{
    KeyState, MouseButton as AetherMouseButton, PointerMoveDatagram, ReliableInputEvent,
};
use aether_core::protocol::media::{
    BitDepth, ChromaSubsampling, CursorShapeUpdate, StillRefinementFrame, VideoCodec,
};
use aether_core::protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_core::protocol::PROTOCOL_VERSION;
use aether_core::session::viewer_perform_handshake;
use aether_core::transport::fec::{FecReassembler, ReassembleOutcome};
use aether_core::transport::iroh_backend::{read_uni_channel, AetherEndpoint, IncomingUniChannel};
use aether_core::transport::EndpointAddr;
use aether_renderer::WindowPresenter;
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Cursor, CursorIcon, CustomCursor, Window, WindowAttributes, WindowId};

#[derive(Debug)]
enum GuiEvent {
    // reason: emitted by Windows/macOS hardware decode pipelines
    #[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
    VideoFrameReady,
    StillRefinement(StillRefinementFrame),
    CursorUpdate(CursorShapeUpdate),
    HostDisplayDims(u32, u32),
    HudTitle(String),
    SessionEnded(String),
}

/// Launch the interactive native desktop Viewer window and stream a remote Host session.
pub fn run_gui_session(
    rt_handle: tokio::runtime::Handle,
    endpoint: AetherEndpoint,
    viewer_cfg: ViewerConfig,
    target_addr: EndpointAddr,
) -> anyhow::Result<()> {
    let event_loop = EventLoop::<GuiEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();

    let (reliable_tx, reliable_rx) = mpsc::unbounded_channel::<ReliableInputEvent>();
    let (pointer_tx, pointer_rx) = mpsc::unbounded_channel::<PointerMoveDatagram>();
    let latest_frame = LatestFrameSlot::new();

    let modifier_mode = viewer_cfg.default_preference.modifier_map;
    let invert_scroll = viewer_cfg.default_preference.invert_scroll;

    #[cfg(target_os = "windows")]
    let ll_hook = match LowLevelKeyboardHook::install(modifier_mode, reliable_tx.clone()) {
        Ok(hook) => Some(hook),
        Err(e) => {
            warn!(error = %e, "could not install WH_KEYBOARD_LL hotkey hook; continuing without global hotkey capture");
            None
        }
    };

    let proxy_net = proxy.clone();
    let cfg_net = viewer_cfg.clone();
    let latest_frame_net = latest_frame.clone();
    rt_handle.spawn(async move {
        if let Err(err) = run_network_and_decode_pipeline(
            endpoint,
            cfg_net,
            target_addr,
            reliable_rx,
            pointer_rx,
            latest_frame_net,
            proxy_net.clone(),
        )
        .await
        {
            error!(error = %err, "viewer network/decode pipeline exited with error");
            let _ = proxy_net.send_event(GuiEvent::SessionEnded(err.to_string()));
        }
    });

    let mut app = ViewerApp {
        rt_handle,
        window: None,
        presenter: None,
        latest_frame,
        reliable_tx,
        pointer_tx,
        held_keys: HeldKeyTracker::default(),
        modifier_mode,
        invert_scroll,
        last_cursor_px: (0.0, 0.0),
        window_size: (1280, 720),
        host_display_dims: None,
        remote_cursor_raw: None,
        remote_cursor_cache: None,
        cursor_in_video: false,
        #[cfg(target_os = "windows")]
        ll_hook,
    };

    event_loop.run_app(&mut app)?;
    Ok(())
}

struct ViewerApp {
    rt_handle: tokio::runtime::Handle,
    window: Option<Arc<Window>>,
    presenter: Option<WindowPresenter>,
    latest_frame: LatestFrameSlot,
    reliable_tx: mpsc::UnboundedSender<ReliableInputEvent>,
    pointer_tx: mpsc::UnboundedSender<PointerMoveDatagram>,
    held_keys: HeldKeyTracker,
    modifier_mode: aether_core::protocol::input::ModifierMapMode,
    invert_scroll: bool,
    last_cursor_px: (f64, f64),
    window_size: (u32, u32),
    host_display_dims: Option<(u32, u32)>,
    remote_cursor_raw: Option<CursorShapeUpdate>,
    remote_cursor_cache: Option<(u64, u16, u16, CustomCursor)>,
    cursor_in_video: bool,
    #[cfg(target_os = "windows")]
    ll_hook: Option<LowLevelKeyboardHook>,
}

impl ViewerApp {
    fn active_dims(&self) -> ((u32, u32), (u32, u32), (u32, u32)) {
        let view = self
            .presenter
            .as_ref()
            .map(|p| p.size())
            .unwrap_or(self.window_size);
        let host_disp = self.host_display_dims.filter(|&(w, h)| w > 1 && h > 1);
        let video = self
            .presenter
            .as_ref()
            .map(|p| p.renderer.video_dimensions())
            .filter(|&(w, h)| w > 1 && h > 1)
            .or(host_disp)
            .unwrap_or(view);
        (view, video, host_disp.unwrap_or(video))
    }

    fn rebuild_remote_cursor_if_needed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(raw) = &self.remote_cursor_raw else {
            self.remote_cursor_cache = None;
            return;
        };
        if !raw.visible || raw.width == 0 || raw.height == 0 {
            self.remote_cursor_cache = None;
            return;
        }
        let ((view_w, view_h), (video_w, video_h), (host_w, host_h)) = self.active_dims();
        let unit_divisor = if cfg!(target_os = "macos") {
            self.window
                .as_ref()
                .map(|w| w.scale_factor())
                .unwrap_or(1.0)
                .max(1.0)
        } else {
            1.0
        };
        let Some((scaled_rgba, dst_w, dst_h, dst_hx, dst_hy)) = scale_cursor_rgba_proportional(
            &raw.rgba,
            raw.width,
            raw.height,
            raw.hotspot_x,
            raw.hotspot_y,
            view_w,
            view_h,
            video_w,
            video_h,
            host_w,
            host_h,
            unit_divisor,
        ) else {
            return;
        };
        if let Some((h, cw, ch, _)) = &self.remote_cursor_cache {
            if *h == raw.cursor_hash && *cw == dst_w && *ch == dst_h {
                return;
            }
        }
        if let Ok(src) = CustomCursor::from_rgba(scaled_rgba, dst_w, dst_h, dst_hx, dst_hy) {
            let custom = event_loop.create_custom_cursor(src);
            self.remote_cursor_cache = Some((raw.cursor_hash, dst_w, dst_h, custom));
        }
    }

    fn apply_cursor(&self) {
        let Some(w) = &self.window else {
            return;
        };
        if self.cursor_in_video {
            if let Some(raw) = &self.remote_cursor_raw {
                if !raw.visible {
                    w.set_cursor_visible(false);
                } else if let Some((_, _, _, custom)) = &self.remote_cursor_cache {
                    w.set_cursor_visible(true);
                    w.set_cursor(Cursor::Custom(custom.clone()));
                } else {
                    w.set_cursor_visible(true);
                }
            } else {
                w.set_cursor_visible(true);
            }
        } else {
            w.set_cursor_visible(true);
            w.set_cursor(Cursor::Icon(CursorIcon::Default));
        }
    }
}

impl ApplicationHandler<GuiEvent> for ViewerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("AetherDesk Viewer (Route A2) — Connecting...")
            .with_inner_size(LogicalSize::new(1280.0, 720.0));
        match event_loop.create_window(attrs) {
            Ok(win) => {
                let win = Arc::new(win);
                let size = win.inner_size();
                self.window_size = (size.width.max(1), size.height.max(1));
                match self.rt_handle.block_on(WindowPresenter::new(
                    win.clone(),
                    size.width,
                    size.height,
                )) {
                    Ok(presenter) => {
                        info!(
                            adapter = %presenter.renderer.adapter_name(),
                            "wgpu viewer window initialized"
                        );
                        self.presenter = Some(presenter);
                    }
                    Err(e) => {
                        error!(error = %e, "failed to initialize wgpu WindowPresenter");
                        event_loop.exit();
                        return;
                    }
                }
                self.window = Some(win);
            }
            Err(e) => {
                error!(error = %e, "failed to create viewer window");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: GuiEvent) {
        match event {
            GuiEvent::VideoFrameReady => {
                if let Some(frame) = self.latest_frame.take() {
                    let prev_dims = self
                        .presenter
                        .as_ref()
                        .map(|p| p.renderer.video_dimensions());
                    if let Some(p) = &mut self.presenter {
                        if let Err(e) = p.renderer.upload_video_frame(&frame) {
                            warn!(error = %e, "failed uploading decoded video frame to wgpu");
                        } else {
                            let new_dims = Some(p.renderer.video_dimensions());
                            if new_dims != prev_dims {
                                self.rebuild_remote_cursor_if_needed(event_loop);
                                self.apply_cursor();
                            }
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                }
            }
            GuiEvent::StillRefinement(still) => {
                if let Some(p) = &mut self.presenter {
                    if let Err(e) = p.renderer.apply_still_refinement(&still) {
                        warn!(error = %e, "failed applying StillRefinementFrame");
                    } else if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            GuiEvent::CursorUpdate(cursor) => {
                self.remote_cursor_raw = Some(cursor);
                self.rebuild_remote_cursor_if_needed(event_loop);
                self.apply_cursor();
            }
            GuiEvent::HostDisplayDims(w, h) => {
                self.host_display_dims = Some((w, h));
                self.rebuild_remote_cursor_if_needed(event_loop);
                self.apply_cursor();
            }
            GuiEvent::HudTitle(title) => {
                if let Some(w) = &self.window {
                    w.set_title(&title);
                }
            }
            GuiEvent::SessionEnded(reason) => {
                if let Some(w) = &self.window {
                    w.set_title(&format!("AetherDesk Viewer — Disconnected ({reason})"));
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                for ev in self.held_keys.drain_release_events() {
                    let _ = self.reliable_tx.send(ev);
                }
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                self.window_size = (new_size.width.max(1), new_size.height.max(1));
                if let Some(p) = &mut self.presenter {
                    p.resize(new_size.width, new_size.height);
                }
                self.rebuild_remote_cursor_if_needed(event_loop);
                self.apply_cursor();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.rebuild_remote_cursor_if_needed(event_loop);
                self.apply_cursor();
            }
            WindowEvent::CursorLeft { .. } => {
                if self.cursor_in_video {
                    self.cursor_in_video = false;
                    self.apply_cursor();
                }
            }
            WindowEvent::Focused(focused) => {
                #[cfg(target_os = "windows")]
                if let Some(hook) = &self.ll_hook {
                    hook.set_focused(focused);
                }
                if !focused {
                    for ev in self.held_keys.drain_release_events() {
                        let _ = self.reliable_tx.send(ev);
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let dx = (position.x - self.last_cursor_px.0).clamp(-32767.0, 32767.0) as i16;
                let dy = (position.y - self.last_cursor_px.1).clamp(-32767.0, 32767.0) as i16;
                self.last_cursor_px = (position.x, position.y);
                let ((view_w, view_h), (video_w, video_h), _) = self.active_dims();
                let now_in_video = is_cursor_inside_video_rect(
                    position.x,
                    position.y,
                    view_w as f64,
                    view_h as f64,
                    video_w as f64,
                    video_h as f64,
                );
                if now_in_video != self.cursor_in_video {
                    self.cursor_in_video = now_in_video;
                    self.apply_cursor();
                }
                let point = normalize_cursor_point_in_letterbox(
                    position.x,
                    position.y,
                    view_w as f64,
                    view_h as f64,
                    video_w as f64,
                    video_h as f64,
                    0,
                );
                let _ = self.pointer_tx.send(PointerMoveDatagram {
                    point,
                    relative_dx: dx,
                    relative_dy: dy,
                });
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(btn) = map_winit_mouse_button(button) {
                    let (view_w, view_h) = self
                        .presenter
                        .as_ref()
                        .map(|p| p.size())
                        .unwrap_or(self.window_size);
                    let (video_w, video_h) = self
                        .presenter
                        .as_ref()
                        .map(|p| p.renderer.video_dimensions())
                        .filter(|&(w, h)| w > 1 && h > 1)
                        .unwrap_or((view_w, view_h));
                    let point = normalize_cursor_point_in_letterbox(
                        self.last_cursor_px.0,
                        self.last_cursor_px.1,
                        view_w as f64,
                        view_h as f64,
                        video_w as f64,
                        video_h as f64,
                        0,
                    );
                    let ks = match state {
                        ElementState::Pressed => KeyState::Pressed,
                        ElementState::Released => KeyState::Released,
                    };
                    let _ = self.reliable_tx.send(ReliableInputEvent::MouseButton {
                        point,
                        button: btn,
                        state: ks,
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (raw_dx, raw_dy, pixel_precise) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y, false),
                    MouseScrollDelta::PixelDelta(pos) => (pos.x as f32, pos.y as f32, true),
                };
                let (delta_x, delta_y) = adjust_scroll_delta(raw_dx, raw_dy, self.invert_scroll);
                let ((view_w, view_h), (video_w, video_h), _) = self.active_dims();
                let point = normalize_cursor_point_in_letterbox(
                    self.last_cursor_px.0,
                    self.last_cursor_px.1,
                    view_w as f64,
                    view_h as f64,
                    video_w as f64,
                    video_h as f64,
                    0,
                );
                let _ = self.reliable_tx.send(ReliableInputEvent::MouseWheel {
                    point,
                    delta_x,
                    delta_y,
                    pixel_precise,
                });
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    if let Some(raw_hid) = winit_keycode_to_hid(code) {
                        let hid = translate_modifier_hid(raw_hid, self.modifier_mode);
                        let ks = match event.state {
                            ElementState::Pressed => KeyState::Pressed,
                            ElementState::Released => KeyState::Released,
                        };
                        self.held_keys.record(hid, ks);
                        let _ = self.reliable_tx.send(ReliableInputEvent::Key {
                            hid_usage: hid,
                            state: ks,
                        });
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(p) = &mut self.presenter {
                    p.present();
                }
            }
            _ => {}
        }
    }
}

async fn run_network_and_decode_pipeline(
    endpoint: AetherEndpoint,
    viewer_cfg: ViewerConfig,
    target_addr: EndpointAddr,
    reliable_rx: mpsc::UnboundedReceiver<ReliableInputEvent>,
    pointer_rx: mpsc::UnboundedReceiver<PointerMoveDatagram>,
    latest_frame: LatestFrameSlot,
    proxy: EventLoopProxy<GuiEvent>,
) -> anyhow::Result<()> {
    let conn = endpoint.connect(target_addr).await?;
    let supported_codecs = if cfg!(target_os = "macos") {
        vec![VideoCodec::Hevc, VideoCodec::H264]
    } else {
        vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264]
    };
    let caps = ClientCapabilities {
        protocol_version: PROTOCOL_VERSION,
        os: current_os(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        supported_codecs,
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
        supports_still_rgb_refinement: true,
        max_width: 3840,
        max_height: 2400,
        max_fps: 120,
    };

    let session = viewer_perform_handshake(&conn, &viewer_cfg, caps, None).await?;
    let host_name = session.host_name.clone();
    let negotiated = session.negotiated;
    let disp_w = session.displays.first().map(|d| d.width).unwrap_or(1920);
    let disp_h = session.displays.first().map(|d| d.height).unwrap_or(1080);
    let _ = proxy.send_event(GuiEvent::HostDisplayDims(disp_w, disp_h));

    let _ = proxy.send_event(GuiEvent::HudTitle(format!(
        "AetherDesk | {host_name} | {:?} {:?} {:?} | StillRGB={}",
        negotiated.codec,
        negotiated.bit_depth,
        negotiated.chroma,
        negotiated.still_rgb_refinement_enabled
    )));

    let input_tx = conn.open_reliable_input_stream().await?;
    let input_task = spawn_reliable_input_sender(conn.clone(), input_tx, reliable_rx);

    let ptr_task = spawn_pointer_coalescer(conn.clone(), pointer_rx);

    let (mut ctrl_sender, mut ctrl_receiver) = session.control.split();
    let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::channel::<ControlMessage>(32);
    let direct_offer_tx = spawn_viewer_direct_upgrade(conn.clone(), ctrl_out_tx.clone());
    let clipboard_sync = aether_core::clipboard::spawn_clipboard_sync(
        viewer_cfg.default_preference.enable_clipboard_sync,
        ctrl_out_tx.clone(),
    );
    let audio_player = aether_core::audio_out::RemoteAudioPlayer::start(
        !viewer_cfg.default_preference.enable_audio,
    );
    let ctrl_tx_task = tokio::spawn(async move {
        while let Some(msg) = ctrl_out_rx.recv().await {
            if ctrl_sender.send(&msg).await.is_err() {
                break;
            }
        }
    });

    // Dedicated blocking hardware decoder channel so decode work never stalls Tokio I/O.
    let (decode_tx, mut decode_rx) = mpsc::channel::<EncodedFrame>(8);
    let proxy_dec = proxy.clone();
    let ctrl_out_dec = ctrl_out_tx.clone();
    let latest_frame_dec = latest_frame.clone();
    std::thread::Builder::new()
        .name("aether-hw-decoder".to_string())
        .spawn(move || {
            #[cfg(target_os = "windows")]
            let mut decoder =
                MfD3d11VideoDecoder::new(negotiated.codec, negotiated.bit_depth, disp_w, disp_h)
                    .ok();
            #[cfg(target_os = "macos")]
            let mut decoder = MacVideoDecoder::new(negotiated.codec, negotiated.bit_depth).ok();

            let mut last_dec_pli = Instant::now() - Duration::from_secs(1);
            let mut consecutive_none = 0u32;
            while let Some(enc) = decode_rx.blocking_recv() {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                if let Some(dec) = &mut decoder {
                    match dec.decode(&enc) {
                        Ok(Some(handle)) => {
                            consecutive_none = 0;
                            if latest_frame_dec.push(handle) {
                                let _ = proxy_dec.send_event(GuiEvent::VideoFrameReady);
                            }
                            #[cfg(target_os = "windows")]
                            while let Ok(Some(extra)) = dec.drain_next_frame() {
                                if latest_frame_dec.push(extra) {
                                    let _ = proxy_dec.send_event(GuiEvent::VideoFrameReady);
                                }
                            }
                        }
                        Ok(None) => {
                            consecutive_none = consecutive_none.saturating_add(1);
                            if consecutive_none >= 2
                                && last_dec_pli.elapsed() >= Duration::from_millis(400)
                            {
                                last_dec_pli = Instant::now();
                                let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                    display_id: enc.display_id,
                                    reason: KeyframeReason::PacketLoss,
                                });
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, frame_id = enc.frame_id, "hardware decode error; requesting PLI");
                            if last_dec_pli.elapsed() >= Duration::from_millis(300) {
                                last_dec_pli = Instant::now();
                                let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                    display_id: enc.display_id,
                                    reason: KeyframeReason::PacketLoss,
                                });
                            }
                        }
                    }
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    let _ = (
                        &enc,
                        &proxy_dec,
                        &ctrl_out_dec,
                        &latest_frame_dec,
                        &mut last_dec_pli,
                        &mut consecutive_none,
                        disp_w,
                        disp_h,
                    );
                }
            }
        })?;

    let (uni_tx, mut uni_rx) = mpsc::channel::<IncomingUniChannel>(32);
    let conn_uni = conn.clone();
    let uni_rx_task = tokio::spawn(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(16));
        while let Ok(recv) = conn_uni.accept_raw_uni().await {
            let Ok(permit) = sem.clone().acquire_owned().await else {
                break;
            };
            let tx = uni_tx.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(ch) = read_uni_channel(recv).await {
                    let _ = tx.send(ch).await;
                }
            });
        }
    });

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Option<ControlMessage>>(16);
    let ctrl_rx_task = tokio::spawn(async move {
        loop {
            match ctrl_receiver.recv().await {
                Ok(Some(msg)) => {
                    if ctrl_tx.send(Some(msg)).await.is_err() {
                        break;
                    }
                }
                Ok(None) | Err(_) => {
                    let _ = ctrl_tx.send(None).await;
                    break;
                }
            }
        }
    });

    let mut reassembler = FecReassembler::default();
    let mut ping_interval = tokio::time::interval(Duration::from_millis(500));
    let mut ping_seq = 0u32;
    let mut frame_count = 0u32;
    let mut fec_recoveries = 0u32;
    let mut fps_window_start = Instant::now();
    let mut last_rtt_ms = 0.0f32;
    let mut queue_delay_tracker = aether_core::media::adaptive::DelayGradientTracker::default();
    let mut last_pli_sent = Instant::now() - Duration::from_secs(1);

    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                ping_seq = ping_seq.wrapping_add(1);
                let now = now_us();
                let _ = conn.send_ping_probe(ping_seq, now, &PingProbePayload {
                    probe_id: ping_seq,
                    is_reply: false,
                    sender_timestamp_us: now,
                    echoed_timestamp_us: 0,
                });

                let elapsed = fps_window_start.elapsed().as_secs_f32();
                if elapsed >= 1.0 {
                    let fps = (frame_count as f32) / elapsed;
                    let loss_pct = reassembler.take_window_loss_pct();
                    let metrics = conn.link_metrics(loss_pct);
                    let rtt = if last_rtt_ms > 0.0 { last_rtt_ms } else { metrics.rtt_ms };
                    let _ = ctrl_out_tx.try_send(ControlMessage::Telemetry(TelemetrySnapshot {
                        path_mode: metrics.path_mode,
                        delivery_mode: metrics.delivery_mode,
                        rtt_ms: rtt,
                        queuing_delay_ms: queue_delay_tracker.queuing_delay_ms(),
                        packet_loss_pct: loss_pct,
                        encode_ms: 0.0,
                        decode_ms: 0.0,
                        fps,
                        bitrate_kbps: 0,
                    }));
                    let _ = proxy.send_event(GuiEvent::HudTitle(format!(
                        "AetherDesk | {host_name} | {:?} ({:?}) | {:?} {:?} | RTT {:.1}ms | {:.1} fps | FEC {}",
                        metrics.path_mode,
                        metrics.delivery_mode,
                        negotiated.codec,
                        negotiated.bit_depth,
                        rtt,
                        fps,
                        fec_recoveries
                    )));
                    frame_count = 0;
                    fps_window_start = Instant::now();
                }
            }
            dg = conn.read_datagram() => {
                let raw = dg?;
                let Ok((hdr, body)) = DatagramHeader::decode(raw.clone()) else { continue };
                match hdr.kind {
                    DatagramKind::AudioFrame => {
                        if let Some(player) = &audio_player {
                            player.push_encoded_packet(&body);
                        }
                    }
                    DatagramKind::VideoShard => {
                        match reassembler.push_datagram(raw, Instant::now()) {
                            Ok(ReassembleOutcome::Completed { frame, lost_frames }) => {
                                if !lost_frames.is_empty() && last_pli_sent.elapsed() >= Duration::from_millis(250) {
                                    last_pli_sent = Instant::now();
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: frame.display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                                frame_count += 1;
                                if frame.recovered_with_fec {
                                    fec_recoveries += 1;
                                }
                                if decode_tx.try_send(EncodedFrame {
                                    frame_id: frame.frame_id,
                                    display_id: frame.display_id,
                                    codec: frame.codec,
                                    chroma: frame.chroma,
                                    bit_depth: frame.bit_depth,
                                    is_keyframe: frame.is_keyframe,
                                    timestamp_us: frame.timestamp_us,
                                    encode_us: 0,
                                    payload: frame.payload,
                                }).is_err() && last_pli_sent.elapsed() >= Duration::from_millis(300) {
                                    last_pli_sent = Instant::now();
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: frame.display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                            Ok(ReassembleOutcome::Incomplete { lost_frames }) if !lost_frames.is_empty()
                                && last_pli_sent.elapsed() >= Duration::from_millis(250) => {
                                    last_pli_sent = Instant::now();
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: lost_frames[0].display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            _ => {}
                        }
                    }
                    DatagramKind::PingProbe => {
                        if let Ok((_, probe)) = decode_datagram_payload::<PingProbePayload>(raw) {
                            if probe.is_reply {
                                let receive_us = now_us();
                                last_rtt_ms =
                                    receive_us.saturating_sub(probe.echoed_timestamp_us) as f32
                                        / 1000.0;
                                if probe.sender_timestamp_us > 0 {
                                    queue_delay_tracker.update(
                                        receive_us as i64 - probe.sender_timestamp_us as i64,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            maybe_uni = uni_rx.recv() => {
                let Some(uni) = maybe_uni else { break };
                match uni {
                    IncomingUniChannel::VideoFrame { header, payload } => {
                        frame_count += 1;
                        let _ = decode_tx.try_send(EncodedFrame {
                            frame_id: header.frame_id,
                            display_id: header.display_id,
                            codec: header.codec,
                            chroma: header.chroma,
                            bit_depth: header.bit_depth,
                            is_keyframe: header.is_keyframe,
                            timestamp_us: header.timestamp_us,
                            encode_us: header.encode_us,
                            payload,
                        });
                    }
                    IncomingUniChannel::StillRefinement(still) => {
                        let _ = proxy.send_event(GuiEvent::StillRefinement(still));
                    }
                    IncomingUniChannel::CancelledVideoFrame | IncomingUniChannel::ReliableInput(_) => {}
                }
            }
            maybe_ctrl = ctrl_rx.recv() => {
                match maybe_ctrl {
                    Some(Some(ControlMessage::DirectUpgradeOffer(host_offer))) => {
                        let _ = direct_offer_tx.try_send(host_offer);
                    }
                    Some(Some(ControlMessage::CursorUpdate(cursor))) => {
                        let _ = proxy.send_event(GuiEvent::CursorUpdate(cursor));
                    }
                    Some(Some(clip @ (ControlMessage::ClipboardText(_) | ControlMessage::ClipboardImage(_)))) => {
                        clipboard_sync.apply_remote(clip);
                    }
                    Some(Some(ControlMessage::Telemetry(_))) => {}
                    Some(Some(_)) => {}
                    Some(None) | None => break,
                }
            }
        }
    }

    uni_rx_task.abort();
    ctrl_rx_task.abort();
    ctrl_tx_task.abort();
    input_task.abort();
    ptr_task.abort();
    endpoint.close().await;
    Ok(())
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn map_winit_mouse_button(btn: MouseButton) -> Option<AetherMouseButton> {
    match btn {
        MouseButton::Left => Some(AetherMouseButton::Left),
        MouseButton::Right => Some(AetherMouseButton::Right),
        MouseButton::Middle => Some(AetherMouseButton::Middle),
        MouseButton::Back => Some(AetherMouseButton::Back),
        MouseButton::Forward => Some(AetherMouseButton::Forward),
        MouseButton::Other(_) => None,
    }
}

fn winit_keycode_to_hid(code: KeyCode) -> Option<u16> {
    Some(match code {
        KeyCode::KeyA => 0x04,
        KeyCode::KeyB => 0x05,
        KeyCode::KeyC => 0x06,
        KeyCode::KeyD => 0x07,
        KeyCode::KeyE => 0x08,
        KeyCode::KeyF => 0x09,
        KeyCode::KeyG => 0x0A,
        KeyCode::KeyH => 0x0B,
        KeyCode::KeyI => 0x0C,
        KeyCode::KeyJ => 0x0D,
        KeyCode::KeyK => 0x0E,
        KeyCode::KeyL => 0x0F,
        KeyCode::KeyM => 0x10,
        KeyCode::KeyN => 0x11,
        KeyCode::KeyO => 0x12,
        KeyCode::KeyP => 0x13,
        KeyCode::KeyQ => 0x14,
        KeyCode::KeyR => 0x15,
        KeyCode::KeyS => 0x16,
        KeyCode::KeyT => 0x17,
        KeyCode::KeyU => 0x18,
        KeyCode::KeyV => 0x19,
        KeyCode::KeyW => 0x1A,
        KeyCode::KeyX => 0x1B,
        KeyCode::KeyY => 0x1C,
        KeyCode::KeyZ => 0x1D,
        KeyCode::Digit1 => 0x1E,
        KeyCode::Digit2 => 0x1F,
        KeyCode::Digit3 => 0x20,
        KeyCode::Digit4 => 0x21,
        KeyCode::Digit5 => 0x22,
        KeyCode::Digit6 => 0x23,
        KeyCode::Digit7 => 0x24,
        KeyCode::Digit8 => 0x25,
        KeyCode::Digit9 => 0x26,
        KeyCode::Digit0 => 0x27,
        KeyCode::Enter => 0x28,
        KeyCode::Escape => 0x29,
        KeyCode::Backspace => 0x2A,
        KeyCode::Tab => 0x2B,
        KeyCode::Space => 0x2C,
        KeyCode::Minus => 0x2D,
        KeyCode::Equal => 0x2E,
        KeyCode::BracketLeft => 0x2F,
        KeyCode::BracketRight => 0x30,
        KeyCode::Backslash => 0x31,
        KeyCode::Semicolon => 0x33,
        KeyCode::Quote => 0x34,
        KeyCode::Backquote => 0x35,
        KeyCode::Comma => 0x36,
        KeyCode::Period => 0x37,
        KeyCode::Slash => 0x38,
        KeyCode::CapsLock => 0x39,
        KeyCode::F1 => 0x3A,
        KeyCode::F2 => 0x3B,
        KeyCode::F3 => 0x3C,
        KeyCode::F4 => 0x3D,
        KeyCode::F5 => 0x3E,
        KeyCode::F6 => 0x3F,
        KeyCode::F7 => 0x40,
        KeyCode::F8 => 0x41,
        KeyCode::F9 => 0x42,
        KeyCode::F10 => 0x43,
        KeyCode::F11 => 0x44,
        KeyCode::F12 => 0x45,
        KeyCode::Insert => 0x49,
        KeyCode::Home => 0x4A,
        KeyCode::PageUp => 0x4B,
        KeyCode::Delete => 0x4C,
        KeyCode::End => 0x4D,
        KeyCode::PageDown => 0x4E,
        KeyCode::ArrowRight => 0x4F,
        KeyCode::ArrowLeft => 0x50,
        KeyCode::ArrowDown => 0x51,
        KeyCode::ArrowUp => 0x52,
        KeyCode::NumpadEnter => 0x58,
        KeyCode::ControlLeft => 0xE0,
        KeyCode::ShiftLeft => 0xE1,
        KeyCode::AltLeft => 0xE2,
        KeyCode::SuperLeft => 0xE3,
        KeyCode::ControlRight => 0xE4,
        KeyCode::ShiftRight => 0xE5,
        KeyCode::AltRight => 0xE6,
        KeyCode::SuperRight => 0xE7,
        _ => return None,
    })
}
