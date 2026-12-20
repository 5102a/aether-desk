#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod agent_hub_ui;
mod autostart;
mod backend;
mod diagnostics;
mod fonts;
mod icons;
mod input;
mod safety_orb;
mod storage;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tray;
mod tunnel_backend;
mod ui_panels;
mod vt100;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::audit::{read_recent_audit_entries, send_wol_magic_packet, AssistCodeManager};
use aether_core::daemon_ipc::{
    acquire_single_instance, send_daemon_request, DaemonMode, DaemonRequest, DaemonResponse,
    DaemonStatusInfo, SingleInstanceAcquire,
};
use aether_core::platform::input_map::{
    adjust_scroll_delta, is_cursor_inside_video_rect, normalize_cursor_point_in_letterbox,
    scale_cursor_rgba_proportional, translate_modifier_hid, HeldKeyTracker,
};
use aether_core::platform::privacy::PrivacyCurtainController;
#[cfg(target_os = "windows")]
use aether_core::platform::windows::LowLevelKeyboardHook;
use aether_core::protocol::control::{ControlMessage, PathMode, RemotePowerAction, SystemShortcut};
use aether_core::protocol::input::{
    KeyState, ModifierMapMode, NormalizedPoint, PointerMoveDatagram, ReliableInputEvent,
};
use aether_core::protocol::media::{CursorShapeUpdate, QualityPreset};
use aether_core::protocol::tunnel::{AuditLogEntry, FsEntry};
use aether_core::service_install::{install_host_service, uninstall_host_service};
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::SecretKey;
use aether_core::updater::UpdateRelaunchMode;
use aether_core::version::GIT_SHA;
use aether_desk_runtime::reconnect::{
    tunnel_reconnect_delay, viewer_reconnect_delay, ReconnectGate,
};
use aether_renderer::{DisplayScaleMode, SecondarySurface, WindowPresenter};
use backend::{
    spawn_desktop_file_drop_upload, spawn_saved_hosts_online_probe, start_host_service,
    start_viewer_session, AppEvent, DesktopDropUploadRequest, HostHandle, HostStatus,
    ViewerLiveTelemetry, ViewerSessionHandle, ViewerSessionInfo,
};
use diagnostics::{export_sanitized_diagnostic_bundle, TelemetryHistory};
use fonts::{AetherPalette, ThemePreference};
use input::{map_winit_mouse_button, winit_keycode_to_hid};
use storage::{short_id, AppConfig};
use tracing::{error, info, warn};
use tunnel_backend::{
    start_tunnel_workspace, GuiForwardEntry, TunnelConnectedInfo, TunnelWorkspaceCmd,
    TunnelWorkspaceHandle,
};
use ui_panels::path_label;
use vt100::Vt100Screen;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
#[cfg(target_os = "windows")]
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{
    Cursor, CursorIcon, CustomCursor, Fullscreen, ResizeDirection, Theme as WinitTheme, Window,
    WindowAttributes, WindowId,
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REMOTE_TOP_BAR_HEIGHT_PT: f32 = 36.0;
pub const DASHBOARD_CHROME_HEIGHT_PT: f32 = 36.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    Dashboard,
    RemoteSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavTab {
    Devices,
    Host,
    Workspace,
    AgentHub,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostSubTab {
    Access,
    Privacy,
    Options,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsSubTab {
    RemoteControl,
    HostAndService,
    AppGeneral,
    Diagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlCenterTab {
    DisplayAndHud,
    InputAndMedia,
    ActionsAndPower,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceSubTab {
    Terminal,
    PortsAndSocks5,
    FileManager,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalSubTab {
    PtyShell,
    QuickExec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceFilter {
    All,
    Connected,
    Online,
    History,
}

#[derive(Debug, Clone)]
pub(crate) struct ToastItem {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
    pub expires_at: Instant,
}

pub(crate) struct TerminalSessionEntry {
    pub id: u64,
    pub title: String,
    pub host_id: String,
    pub host_label: String,
    pub cwd: String,
    pub active: bool,
    pub direct_focus: bool,
    pub vt100: Vt100Screen,
    pub input_line: String,
    pub status_note: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LocalFsEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size_bytes: u64,
}

pub(crate) struct PopoutTerminalWindow {
    pub pty_id: u64,
    pub window: Arc<Window>,
    pub surface: SecondarySurface,
    pub egui_ctx: egui::Context,
    pub egui_state: egui_winit::State,
    pub egui_renderer: egui_wgpu::Renderer,
    pub size: (u32, u32),
    pub is_maximized: bool,
    pub last_cursor_px: (f64, f64),
    pub resize_cursor_active: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct HostOnlineState {
    pub online: bool,
    pub rtt_ms: Option<f32>,
    pub os: Option<String>,
    pub path_mode: Option<PathMode>,
    pub privacy_active: bool,
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    #[cfg(all(target_os = "windows", not(debug_assertions)))]
    {
        let log_path = AppConfig::log_file_path();
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(file) = std::fs::File::create(&log_path) {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .try_init();
            return;
        }
    }

    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn main() -> anyhow::Result<()> {
    init_logging();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    // Cross-platform strict single-instance guard + authenticated local IPC (`daemon.ipc`).
    // Guarantees GUI and headless daemon never collide on `device.key` or `iroh-relay`:
    // - If a privileged `SystemService` (Windows `NT AUTHORITY\SYSTEM`, Lock/UAC capable) is
    //   already running, GUI opens as a thin control panel + Viewer without stopping it!
    // - Relaunching same/older GUI focuses the live window and exits cleanly.
    // - Launching newer version or upgrading from non-privileged headless daemon gracefully hands off!
    let mut system_service_status: Option<DaemonStatusInfo> = None;
    let ipc_guard = match rt.block_on(acquire_single_instance(
        AppConfig::daemon_ipc_file_path(),
        DaemonMode::Gui,
    )) {
        Ok(SingleInstanceAcquire::Acquired(guard)) => Some(guard),
        Ok(SingleInstanceAcquire::CoexistWithSystemService(st)) => {
            info!(
                pid = st.pid,
                version = %st.app_version,
                endpoint_id = %st.endpoint_id,
                "detected running SYSTEM AetherDeskService; opening GUI in control-panel + viewer mode"
            );
            system_service_status = Some(st);
            None
        }
        Ok(SingleInstanceAcquire::AlreadyRunning(st)) => {
            info!(
                pid = st.pid,
                mode = ?st.mode,
                version = %st.app_version,
                "existing AetherDesk instance focused; exiting duplicate launch"
            );
            return Ok(());
        }
        Err(e) => {
            warn!(error = %e, "daemon IPC guard unavailable; continuing startup");
            None
        }
    };

    let config_path = AppConfig::config_file_path();
    let key_path = AppConfig::key_file_path();
    let config = AppConfig::load_or_default(&config_path);
    let secret_key = AppConfig::load_or_create_device_key(&key_path)?;
    let local_endpoint_id = secret_key.public().to_string();

    info!(
        version = APP_VERSION,
        git_sha = GIT_SHA,
        endpoint_id = %local_endpoint_id,
        config = %config_path.display(),
        "launching AetherDesk desktop application"
    );

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let event_loop = EventLoop::<AppEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    tray::install_event_handlers(proxy.clone());

    if let Some(guard) = ipc_guard {
        let proxy_ipc = proxy.clone();
        rt.spawn(async move {
            guard
                .serve(move |req| {
                    let p = proxy_ipc.clone();
                    async move {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if p.send_event(AppEvent::DaemonIpcCommand(req, tx)).is_err() {
                            return DaemonResponse::Error("GUI event loop closed".into());
                        }
                        match tokio::time::timeout(Duration::from_secs(4), rx).await {
                            Ok(Ok(resp)) => resp,
                            _ => DaemonResponse::Error("GUI IPC response timeout".into()),
                        }
                    }
                })
                .await;
        });
    }

    let mut app = AetherDeskApp::new(
        rt.handle().clone(),
        proxy,
        config,
        config_path,
        secret_key,
        local_endpoint_id,
        start_minimized,
        system_service_status,
    );

    event_loop.run_app(&mut app)?;
    drop(app);
    rt.shutdown_timeout(Duration::from_millis(500));
    Ok(())
}

// AppKit owns the frame of regular macOS windows. The safety orb is a separate overlay.
const NATIVE_WINDOW_CHROME: bool = cfg!(target_os = "macos");

fn desktop_window_attributes() -> WindowAttributes {
    WindowAttributes::default().with_decorations(NATIVE_WINDOW_CHROME)
}

pub(crate) struct AetherDeskApp {
    pub(crate) rt_handle: tokio::runtime::Handle,
    pub(crate) proxy: EventLoopProxy<AppEvent>,

    // Persistent config & identity
    pub(crate) config: AppConfig,
    pub(crate) config_path: PathBuf,
    pub(crate) secret_key: SecretKey,
    pub(crate) local_endpoint_id: String,
    pub(crate) shared_endpoint: Option<AetherEndpoint>,

    // Shared Host controllers (Privacy Curtain + One-Time Assist Codes)
    pub(crate) privacy_controller: PrivacyCurtainController,
    pub(crate) assist_codes: AssistCodeManager,

    // Window & GPU / egui state
    pub(crate) window: Option<Arc<Window>>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub(crate) tray: Option<tray::DesktopTray>,
    pub(crate) start_minimized: bool,
    pub(crate) presenter: Option<WindowPresenter>,
    pub(crate) egui_ctx: egui::Context,
    pub(crate) egui_state: Option<egui_winit::State>,
    pub(crate) egui_renderer: Option<egui_wgpu::Renderer>,
    pub(crate) window_size: (u32, u32),
    pub(crate) window_focused: bool,
    pub(crate) is_fullscreen: bool,
    pub(crate) is_maximized: bool,
    pub(crate) resize_cursor_active: bool,

    // Navigation & minimalist UI state
    pub(crate) view_mode: ViewMode,
    pub(crate) active_tab: NavTab,
    pub(crate) device_filter: DeviceFilter,
    pub(crate) selected_device_id: Option<String>,
    pub(crate) host_sub_tab: HostSubTab,
    pub(crate) workspace_sub_tab: WorkspaceSubTab,
    pub(crate) settings_sub_tab: SettingsSubTab,
    pub(crate) system_is_dark: bool,
    pub(crate) palette: AetherPalette,
    pub(crate) show_relay_token: bool,
    pub(crate) backup_relays_draft: String,
    pub(crate) show_add_device_drawer: bool,
    pub(crate) show_add_peer_drawer: bool,
    pub(crate) show_share_qr_modal: bool,
    pub(crate) share_qr_include_token: bool,
    pub(crate) share_qr_include_code: bool,
    pub(crate) add_device_auto_connect: bool,
    pub(crate) cached_qr: Option<(String, aether_core::audit::QrMatrix)>,
    pub(crate) local_primary_mac: String,
    pub(crate) pending_power_confirm: Option<(String, String, String, RemotePowerAction)>,
    pub(crate) expanded_peer_acl_id: Option<String>,
    pub(crate) show_quick_palette: bool,
    pub(crate) quick_palette_query: String,
    pub(crate) toast_queue: Vec<ToastItem>,
    pub(crate) next_toast_id: u64,

    // Saved host live online status cache
    pub(crate) host_online_status: HashMap<String, HostOnlineState>,

    // Dashboard input buffers
    pub(crate) new_peer_id: String,
    pub(crate) new_peer_label: String,
    pub(crate) connect_host_id: String,
    pub(crate) connect_host_label: String,
    pub(crate) connect_direct_addr: String,
    pub(crate) connect_mac_addr: String,

    // Host service state
    pub(crate) system_service_active: bool,
    pub(crate) host_handle: Option<HostHandle>,
    pub(crate) host_status: HostStatus,
    pub(crate) host_connected_at: Option<Instant>,
    pub(crate) safety_orb: Option<safety_orb::HostSafetyOrbWindow>,
    pub(crate) preview_safety_orb: bool,
    pub(crate) host_logs: VecDeque<String>,
    pub(crate) host_config_dirty: bool,
    #[cfg(target_os = "macos")]
    pub(crate) mac_perms: aether_core::platform::macos::MacPermissionStatus,
    #[cfg(target_os = "macos")]
    pub(crate) mac_perms_last_refresh: Instant,

    // Viewer session state
    pub(crate) viewer_handle: Option<ViewerSessionHandle>,
    pub(crate) viewer_connecting_target: Option<String>,
    pub(crate) viewer_last_target: Option<(String, String, String)>,
    pub(crate) viewer_reconnect_attempt: u32,
    pub(crate) viewer_reconnect_gate: ReconnectGate,
    pub(crate) viewer_reconnect_reason: Option<String>,
    pub(crate) viewer_user_disconnected: bool,
    pub(crate) viewer_session_info: Option<ViewerSessionInfo>,
    pub(crate) viewer_session_started_at: Option<Instant>,
    pub(crate) viewer_telemetry: Option<ViewerLiveTelemetry>,
    pub(crate) telemetry_history: TelemetryHistory,
    pub(crate) has_video_frame: bool,
    pub(crate) viewer_host_notice: Option<(u8, String)>,
    pub(crate) hud_expanded: bool,
    pub(crate) control_center_open: bool,
    pub(crate) control_center_tab: ControlCenterTab,
    pub(crate) hud_auto_collapse_at: Option<Instant>,
    pub(crate) hud_user_interacted: bool,
    pub(crate) remote_privacy_active: bool,
    pub(crate) viewer_read_only: bool,
    pub(crate) hovered_drop_file: Option<PathBuf>,
    pub(crate) last_viewport_resize_sent: Instant,
    pub(crate) held_keys: HeldKeyTracker,
    pub(crate) local_modifiers: ModifiersState,
    pub(crate) last_cursor_px: (f64, f64),
    pub(crate) remote_cursor_raw: Option<CursorShapeUpdate>,
    pub(crate) remote_cursor_cache: Option<(u64, u16, u16, CustomCursor)>,
    pub(crate) cursor_in_video: bool,
    pub(crate) active_display_id: u32,
    #[cfg(target_os = "windows")]
    pub(crate) ll_hook: Option<LowLevelKeyboardHook>,

    // Diagnostics & audit viewer
    pub(crate) audit_entries: Vec<AuditLogEntry>,
    pub(crate) cached_service_status: Option<aether_core::service_install::ServiceStatus>,
    pub(crate) last_window_title: String,

    // Update checker state
    pub(crate) update_checking: bool,
    pub(crate) update_installing: bool,
    pub(crate) update_info: Option<aether_core::updater::UpdateCheckResult>,

    // Headless Tunnel Workspace state
    pub(crate) tunnel_handle: Option<TunnelWorkspaceHandle>,
    pub(crate) tunnel_connecting: bool,
    pub(crate) tunnel_last_target: Option<(String, String, String)>,
    pub(crate) tunnel_saved_forwards: Vec<TunnelWorkspaceCmd>,
    pub(crate) tunnel_reconnect_attempt: u32,
    pub(crate) tunnel_reconnect_gate: ReconnectGate,
    pub(crate) tunnel_user_disconnected: bool,
    pub(crate) tunnel_info: Option<TunnelConnectedInfo>,
    pub(crate) tunnel_forwards: Vec<GuiForwardEntry>,
    pub(crate) active_forward_map: HashMap<String, u64>,
    pub(crate) selected_forward_id: Option<String>,
    pub(crate) socks5_active_addr: Option<String>,
    pub(crate) next_forward_rule_id: u64,
    pub(crate) terminal_sub_tab: TerminalSubTab,
    pub(crate) terminal_sessions: Vec<TerminalSessionEntry>,
    pub(crate) active_terminal_id: Option<u64>,
    pub(crate) next_terminal_id: u64,
    pub(crate) show_new_term_drawer: bool,
    pub(crate) new_term_title: String,
    pub(crate) new_term_cwd: String,
    pub(crate) popout_terminals: HashMap<WindowId, PopoutTerminalWindow>,
    pub(crate) exec_command: String,
    pub(crate) exec_cwd: String,
    pub(crate) exec_running: bool,
    pub(crate) exec_output: String,
    pub(crate) exec_last_exit: Option<i32>,
    pub(crate) file_local_path: String,
    pub(crate) file_overwrite: bool,
    pub(crate) file_progress: Option<(String, u64, u64)>,
    pub(crate) local_fs_path: PathBuf,
    pub(crate) local_fs_path_input: String,
    pub(crate) local_fs_entries: Vec<LocalFsEntry>,
    pub(crate) local_fs_initial_refresh: bool,
    pub(crate) local_fs_selected: Option<PathBuf>,
    pub(crate) remote_fs_selected: Option<String>,
    pub(crate) dragging_local_file: Option<PathBuf>,
    pub(crate) fs_current_path: String,
    pub(crate) fs_parent_path: Option<String>,
    pub(crate) fs_entries: Vec<FsEntry>,
    pub(crate) fs_new_dir_name: String,

    // Built-in P2P A2A Agent Hub runtime & UI state
    pub(crate) agent_hub: Arc<aether_core::agent_hub::AgentHubService>,
    pub(crate) agent_gateway: Option<aether_core::agent_hub::gateway::AgentHubGatewayHandle>,
    pub(crate) agent_discovering: bool,
    pub(crate) agent_dispatch_target: String,
    pub(crate) agent_dispatch_prompt: String,
    pub(crate) agent_dispatch_file: String,
    pub(crate) agent_dispatch_running: bool,
    pub(crate) agent_dispatch_output: String,
    pub(crate) show_add_agent_modal: bool,
    pub(crate) new_agent_adapter: aether_core::app_config::LocalAgentAdapter,
    pub(crate) new_agent_id: String,
    pub(crate) new_agent_name: String,
    pub(crate) new_agent_exe: String,
    pub(crate) new_agent_url: String,
    pub(crate) new_agent_cwd: String,
    pub(crate) new_agent_skills: String,
    pub(crate) new_agent_expose: bool,
}

impl AetherDeskApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        rt_handle: tokio::runtime::Handle,
        proxy: EventLoopProxy<AppEvent>,
        config: AppConfig,
        config_path: PathBuf,
        secret_key: SecretKey,
        local_endpoint_id: String,
        start_minimized: bool,
        system_service_status: Option<DaemonStatusInfo>,
    ) -> Self {
        let egui_ctx = egui::Context::default();
        fonts::install_cjk_fonts(&egui_ctx);
        let initial_pref = ThemePreference::from_str_key(&config.theme_mode);
        let initial_dark = initial_pref.resolve_dark(true);
        let palette = fonts::apply_aether_theme(&egui_ctx, initial_dark);

        let connect_host_id = config
            .saved_hosts
            .first()
            .map(|h| h.id.clone())
            .unwrap_or_default();
        let connect_host_label = config
            .saved_hosts
            .first()
            .map(|h| h.label.clone())
            .unwrap_or_default();
        let connect_direct_addr = config
            .saved_hosts
            .first()
            .map(|h| h.direct_addr.clone())
            .unwrap_or_default();
        let connect_mac_addr = config
            .saved_hosts
            .first()
            .map(|h| h.mac_address.clone())
            .unwrap_or_default();

        let mut config = config;
        for (i, tpl) in config.saved_forwards.iter_mut().enumerate() {
            if tpl.id.trim().is_empty() {
                tpl.id = format!("fwd-init-{}-{}", i + 1, tpl.local_port);
            }
        }
        let initial_local_dir = default_local_fs_dir();
        let initial_local_input = initial_local_dir.to_string_lossy().to_string();
        let backup_relays_draft = config.backup_relay_urls.join(", ");
        let agent_hub = aether_core::agent_hub::AgentHubService::new(
            local_endpoint_id.clone(),
            &config,
            Some(secret_key.clone()),
            AppConfig::agent_artifacts_dir(),
            Some(aether_core::audit::AuditLogger::new(
                AppConfig::audit_log_file_path(),
            )),
        );
        let mut app = Self {
            rt_handle,
            proxy,
            config,
            config_path,
            secret_key,
            local_endpoint_id,
            shared_endpoint: None,
            privacy_controller: PrivacyCurtainController::new(),
            assist_codes: AssistCodeManager::default(),
            window: None,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            tray: None,
            start_minimized,
            presenter: None,
            egui_ctx,
            egui_state: None,
            egui_renderer: None,
            window_size: (1200, 780),
            window_focused: true,
            is_fullscreen: false,
            is_maximized: false,
            resize_cursor_active: false,
            view_mode: ViewMode::Dashboard,
            active_tab: NavTab::Devices,
            device_filter: DeviceFilter::All,
            selected_device_id: None,
            host_sub_tab: HostSubTab::Access,
            workspace_sub_tab: WorkspaceSubTab::Terminal,
            settings_sub_tab: SettingsSubTab::RemoteControl,
            system_is_dark: true,
            palette,
            show_relay_token: false,
            backup_relays_draft,
            show_add_device_drawer: false,
            show_add_peer_drawer: false,
            show_share_qr_modal: false,
            share_qr_include_token: false,
            share_qr_include_code: false,
            add_device_auto_connect: false,
            cached_qr: None,
            local_primary_mac: aether_core::audit::detect_local_primary_mac().unwrap_or_default(),
            pending_power_confirm: None,
            expanded_peer_acl_id: None,
            show_quick_palette: false,
            quick_palette_query: String::new(),
            toast_queue: Vec::new(),
            next_toast_id: 1,
            host_online_status: HashMap::new(),
            new_peer_id: String::new(),
            new_peer_label: String::new(),
            connect_host_id,
            connect_host_label,
            connect_direct_addr,
            connect_mac_addr,
            system_service_active: system_service_status.is_some(),
            host_handle: None,
            host_status: match &system_service_status {
                Some(st) if st.host_running => HostStatus::Listening {
                    relay_online: st.relay_online,
                    direct_addrs: st.direct_addrs.clone(),
                },
                _ => HostStatus::Stopped,
            },
            host_connected_at: None,
            safety_orb: None,
            preview_safety_orb: false,
            host_logs: VecDeque::with_capacity(64),
            host_config_dirty: false,
            #[cfg(target_os = "macos")]
            mac_perms: aether_core::platform::macos::check_permissions(),
            #[cfg(target_os = "macos")]
            mac_perms_last_refresh: Instant::now(),
            viewer_handle: None,
            viewer_connecting_target: None,
            viewer_last_target: None,
            viewer_reconnect_attempt: 0,
            viewer_reconnect_gate: ReconnectGate::new(),
            viewer_reconnect_reason: None,
            viewer_user_disconnected: false,
            viewer_session_info: None,
            viewer_session_started_at: None,
            viewer_telemetry: None,
            telemetry_history: TelemetryHistory::default(),
            has_video_frame: false,
            viewer_host_notice: None,
            hud_expanded: true,
            control_center_open: false,
            control_center_tab: ControlCenterTab::DisplayAndHud,
            hud_auto_collapse_at: None,
            hud_user_interacted: false,
            remote_privacy_active: false,
            viewer_read_only: false,
            hovered_drop_file: None,
            last_viewport_resize_sent: Instant::now(),
            held_keys: HeldKeyTracker::default(),
            local_modifiers: ModifiersState::empty(),
            last_cursor_px: (0.0, 0.0),
            remote_cursor_raw: None,
            remote_cursor_cache: None,
            cursor_in_video: false,
            active_display_id: 0,
            #[cfg(target_os = "windows")]
            ll_hook: None,
            audit_entries: Vec::new(),
            cached_service_status: None,
            last_window_title: String::new(),
            update_checking: false,
            update_installing: false,
            update_info: None,
            tunnel_handle: None,
            tunnel_connecting: false,
            tunnel_last_target: None,
            tunnel_saved_forwards: Vec::new(),
            tunnel_reconnect_attempt: 0,
            tunnel_reconnect_gate: ReconnectGate::new(),
            tunnel_user_disconnected: false,
            tunnel_info: None,
            tunnel_forwards: Vec::new(),
            active_forward_map: HashMap::new(),
            selected_forward_id: None,
            socks5_active_addr: None,
            next_forward_rule_id: 1,
            terminal_sub_tab: TerminalSubTab::PtyShell,
            terminal_sessions: Vec::new(),
            active_terminal_id: None,
            next_terminal_id: 1,
            show_new_term_drawer: false,
            new_term_title: String::new(),
            new_term_cwd: String::new(),
            popout_terminals: HashMap::new(),
            exec_command: String::new(),
            exec_cwd: String::new(),
            exec_running: false,
            exec_output: String::new(),
            exec_last_exit: None,
            file_local_path: String::new(),
            file_overwrite: true,
            file_progress: None,
            local_fs_path: initial_local_dir,
            local_fs_path_input: initial_local_input,
            local_fs_entries: Vec::new(),
            local_fs_initial_refresh: NATIVE_WINDOW_CHROME,
            local_fs_selected: None,
            remote_fs_selected: None,
            dragging_local_file: None,
            fs_current_path: "~".to_string(),
            fs_parent_path: None,
            fs_entries: Vec::new(),
            fs_new_dir_name: String::new(),
            agent_hub,
            agent_gateway: None,
            agent_discovering: false,
            agent_dispatch_target: "local:codex".to_string(),
            agent_dispatch_prompt: String::new(),
            agent_dispatch_file: String::new(),
            agent_dispatch_running: false,
            agent_dispatch_output: String::new(),
            show_add_agent_modal: false,
            new_agent_adapter: aether_core::app_config::LocalAgentAdapter::CodexCli,
            new_agent_id: String::new(),
            new_agent_name: String::new(),
            new_agent_exe: String::new(),
            new_agent_url: String::new(),
            new_agent_cwd: String::new(),
            new_agent_skills: String::new(),
            new_agent_expose: true,
        };

        app.sync_agent_gateway();

        app.refresh_local_audit_entries();
        if !NATIVE_WINDOW_CHROME {
            app.refresh_local_fs();
        }
        if app.system_service_active {
            app.push_host_log(
                "已连接运行中的 AetherDesk SYSTEM 系统服务（全程支持锁屏、UAC 弹窗与管理员窗口）"
                    .to_string(),
            );
        } else if app.config.auto_start_host {
            app.start_host();
        }
        app.trigger_update_check(false);
        app.trigger_saved_hosts_probe();
        app
    }

    pub(crate) fn refresh_local_audit_entries(&mut self) {
        self.audit_entries = read_recent_audit_entries(&AppConfig::audit_log_file_path(), 100);
    }

    pub(crate) fn refresh_local_fs(&mut self) {
        self.local_fs_initial_refresh = false;
        let mut entries = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.local_fs_path) {
            for item in rd.flatten() {
                let path = item.path();
                let name = item.file_name().to_string_lossy().to_string();
                let meta = item.metadata().ok();
                let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                let size_bytes = if is_dir {
                    0
                } else {
                    meta.as_ref().map(|m| m.len()).unwrap_or(0)
                };
                entries.push(LocalFsEntry {
                    name,
                    path,
                    is_dir,
                    size_bytes,
                });
            }
        }
        entries.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });
        self.local_fs_path_input = self.local_fs_path.to_string_lossy().to_string();
        self.local_fs_entries = entries;
    }

    pub(crate) fn is_terminal_popped_out(&self, pty_id: u64) -> bool {
        self.popout_terminals.values().any(|w| w.pty_id == pty_id)
    }

    fn request_redraw_for_pty(&self, pty_id: u64) {
        self.request_redraw();
        for pop in self.popout_terminals.values() {
            if pop.pty_id == pty_id {
                pop.window.request_redraw();
            }
        }
    }

    fn open_popout_terminal_window(&mut self, event_loop: &ActiveEventLoop, pty_id: u64) {
        if let Some(existing) = self.popout_terminals.values().find(|w| w.pty_id == pty_id) {
            existing.window.set_visible(true);
            existing.window.focus_window();
            existing.window.request_redraw();
            return;
        }
        let Some(sess) = self.terminal_sessions.iter().find(|s| s.id == pty_id) else {
            return;
        };
        let win_title = if sess.host_label.trim().is_empty() {
            format!("{} · AetherDesk 终端", sess.title)
        } else {
            format!("{} ({}) · AetherDesk", sess.title, sess.host_label)
        };
        let pref = ThemePreference::from_str_key(&self.config.theme_mode);
        let mut attrs = desktop_window_attributes()
            .with_title(win_title)
            .with_visible(!NATIVE_WINDOW_CHROME)
            .with_inner_size(LogicalSize::new(920.0, 580.0))
            .with_min_inner_size(LogicalSize::new(560.0, 360.0));
        if NATIVE_WINDOW_CHROME {
            attrs = attrs.with_theme(pref.window_theme());
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.set_toast(format!("打开独立终端窗口失败：{e}"), true);
                return;
            }
        };
        apply_rounded_window_corners(&window);
        let sz = window.inner_size();
        let (w, h) = (sz.width.max(1), sz.height.max(1));
        let Some(presenter) = &self.presenter else {
            self.set_toast("图形渲染尚未就绪", true);
            return;
        };
        let surface = match presenter.create_secondary_surface(window.clone(), w, h) {
            Ok(s) => s,
            Err(e) => {
                self.set_toast(format!("初始化终端窗口渲染失败：{e}"), true);
                return;
            }
        };
        let egui_ctx = egui::Context::default();
        fonts::install_cjk_fonts(&egui_ctx);
        let dark = pref.resolve_dark(self.system_is_dark);
        fonts::apply_aether_theme(&egui_ctx, dark);
        let mut egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        if NATIVE_WINDOW_CHROME {
            egui_state.init_accesskit(event_loop, &window, self.proxy.clone());
            window.set_visible(true);
        }
        let egui_renderer = egui_wgpu::Renderer::new(
            presenter.renderer.device(),
            surface.format(),
            egui_wgpu::RendererOptions::default(),
        );
        let wid = window.id();
        window.focus_window();
        window.request_redraw();
        self.popout_terminals.insert(
            wid,
            PopoutTerminalWindow {
                pty_id,
                window,
                surface,
                egui_ctx,
                egui_state,
                egui_renderer,
                size: (w, h),
                is_maximized: false,
                last_cursor_px: (0.0, 0.0),
                resize_cursor_active: false,
            },
        );
        if self.active_terminal_id == Some(pty_id) {
            self.active_terminal_id = None;
        }
        self.set_toast("已在新窗口打开终端", false);
        self.request_redraw();
    }

    fn close_popout_for_pty(&mut self, pty_id: u64, focus_inline: bool) {
        self.popout_terminals.retain(|_, w| w.pty_id != pty_id);
        if focus_inline {
            self.active_tab = NavTab::Workspace;
            self.workspace_sub_tab = WorkspaceSubTab::Terminal;
            self.active_terminal_id = Some(pty_id);
            if let Some(w) = &self.window {
                w.set_visible(true);
                w.focus_window();
            }
            self.set_toast("终端已回到应用内", false);
        }
        self.request_redraw();
    }

    fn hit_test_resize_for_size(
        is_maximized: bool,
        size: (u32, u32),
        scale: f64,
        x: f64,
        y: f64,
    ) -> Option<ResizeDirection> {
        if NATIVE_WINDOW_CHROME || is_maximized {
            return None;
        }
        let b = (6.0 * scale).max(5.0);
        let w = size.0 as f64;
        let h = size.1 as f64;
        if w <= b * 2.0 || h <= b * 2.0 {
            return None;
        }
        let left = x <= b;
        let right = x >= w - b;
        let top = y <= b;
        let bottom = y >= h - b;
        match (left, right, top, bottom) {
            (true, _, true, _) => Some(ResizeDirection::NorthWest),
            (_, true, true, _) => Some(ResizeDirection::NorthEast),
            (true, _, _, true) => Some(ResizeDirection::SouthWest),
            (_, true, _, true) => Some(ResizeDirection::SouthEast),
            (true, _, _, _) => Some(ResizeDirection::West),
            (_, true, _, _) => Some(ResizeDirection::East),
            (_, _, true, _) => Some(ResizeDirection::North),
            (_, _, _, true) => Some(ResizeDirection::South),
            _ => None,
        }
    }

    fn handle_popout_terminal_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        win_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(mut pop) = self.popout_terminals.remove(&win_id) else {
            return;
        };
        let pty_id = pop.pty_id;
        let resp = pop.egui_state.on_window_event(&pop.window, &event);
        let mut keep_open = true;

        match event {
            WindowEvent::CloseRequested => {
                keep_open = false;
            }
            WindowEvent::Resized(new_size) => {
                pop.size = (new_size.width.max(1), new_size.height.max(1));
                pop.is_maximized = pop.window.is_maximized();
                if let Some(p) = &self.presenter {
                    pop.surface
                        .resize(p.renderer.device(), pop.size.0, pop.size.1);
                }
                pop.window.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                pop.last_cursor_px = (position.x, position.y);
                let dir = Self::hit_test_resize_for_size(
                    pop.is_maximized,
                    pop.size,
                    pop.window.scale_factor(),
                    position.x,
                    position.y,
                );
                if let Some(d) = dir {
                    pop.resize_cursor_active = true;
                    pop.window.set_cursor(Cursor::Icon(match d {
                        ResizeDirection::East | ResizeDirection::West => CursorIcon::EwResize,
                        ResizeDirection::North | ResizeDirection::South => CursorIcon::NsResize,
                        ResizeDirection::NorthWest | ResizeDirection::SouthEast => {
                            CursorIcon::NwseResize
                        }
                        ResizeDirection::NorthEast | ResizeDirection::SouthWest => {
                            CursorIcon::NeswResize
                        }
                    }));
                } else if pop.resize_cursor_active {
                    pop.resize_cursor_active = false;
                    pop.window.set_cursor(Cursor::Icon(CursorIcon::Default));
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if let Some(dir) = Self::hit_test_resize_for_size(
                    pop.is_maximized,
                    pop.size,
                    pop.window.scale_factor(),
                    pop.last_cursor_px.0,
                    pop.last_cursor_px.1,
                ) {
                    let _ = pop.window.drag_resize_window(dir);
                }
            }
            WindowEvent::RedrawRequested => {
                let raw_input = pop.egui_state.take_egui_input(&pop.window);
                let egui_ctx = pop.egui_ctx.clone();
                let mut actions = UiActions::default();
                let mut win_drag = false;
                let mut win_min = false;
                let mut win_max = false;
                let mut win_close = false;
                let mut dock_back = false;
                let is_max = pop.is_maximized;

                let full_output = egui_ctx.run_ui(raw_input, |ui| {
                    self.build_popout_terminal_window_ui(
                        ui,
                        pty_id,
                        is_max,
                        &mut actions,
                        &mut win_drag,
                        &mut win_min,
                        &mut win_max,
                        &mut win_close,
                        &mut dock_back,
                    );
                });

                let pixels_per_point = full_output.pixels_per_point;
                let paint_jobs = egui_ctx.tessellate(full_output.shapes, pixels_per_point);
                pop.egui_state
                    .handle_platform_output(&pop.window, full_output.platform_output);

                let mut textures_delta = full_output.textures_delta;
                if let Some(presenter) = &self.presenter {
                    let device = presenter.renderer.device();
                    let queue = presenter.renderer.queue();
                    let (width, height) = pop.surface.size();
                    let screen_descriptor = egui_wgpu::ScreenDescriptor {
                        size_in_pixels: [width.max(1), height.max(1)],
                        pixels_per_point,
                    };
                    for (id, deltas) in textures_delta.set.drain() {
                        for image_delta in &deltas {
                            pop.egui_renderer
                                .update_texture(device, queue, id, image_delta);
                        }
                    }
                    let clear_col = self.palette.clear_wgpu_color();
                    let egui_renderer = &mut pop.egui_renderer;
                    pop.surface.present_overlay(
                        device,
                        queue,
                        |device, queue, encoder, target_view, _, _| {
                            let user_cmds = egui_renderer.update_buffers(
                                device,
                                queue,
                                encoder,
                                &paint_jobs,
                                &screen_descriptor,
                            );
                            let render_pass =
                                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("aether-popout-egui-pass"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: target_view,
                                        depth_slice: None,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: wgpu::LoadOp::Clear(clear_col),
                                            store: wgpu::StoreOp::Store,
                                        },
                                    })],
                                    depth_stencil_attachment: None,
                                    timestamp_writes: None,
                                    occlusion_query_set: None,
                                    multiview_mask: None,
                                });
                            let mut render_pass = render_pass.forget_lifetime();
                            egui_renderer.render(&mut render_pass, &paint_jobs, &screen_descriptor);
                            drop(render_pass);
                            user_cmds
                        },
                    );
                    for id in textures_delta.free.drain() {
                        pop.egui_renderer.free_texture(&id);
                    }
                } else {
                    textures_delta.clear();
                }

                if win_drag {
                    let _ = pop.window.drag_window();
                }
                if win_min {
                    pop.window.set_minimized(true);
                }
                if win_max {
                    let next = !pop.is_maximized;
                    pop.window.set_maximized(next);
                    pop.is_maximized = next;
                }
                if win_close {
                    keep_open = false;
                }
                if dock_back {
                    keep_open = false;
                    self.active_tab = NavTab::Workspace;
                    self.workspace_sub_tab = WorkspaceSubTab::Terminal;
                    self.active_terminal_id = Some(pty_id);
                    if let Some(w) = &self.window {
                        w.set_visible(true);
                        w.focus_window();
                    }
                    self.set_toast("终端已回到应用内", false);
                }
                self.apply_ui_actions(actions, event_loop);
            }
            _ => {}
        }

        if keep_open && self.terminal_sessions.iter().any(|s| s.id == pty_id) {
            if resp.repaint {
                pop.window.request_redraw();
            }
            self.popout_terminals.insert(win_id, pop);
        } else {
            self.request_redraw();
        }
    }

    fn trigger_saved_hosts_probe(&mut self) {
        if self.config.saved_hosts.is_empty() {
            return;
        }
        spawn_saved_hosts_online_probe(
            &self.rt_handle,
            self.secret_key.clone(),
            self.shared_endpoint.clone(),
            self.config.clone(),
            self.proxy.clone(),
        );
    }

    fn trigger_update_check(&mut self, manual: bool) {
        if self.update_checking || self.update_installing {
            return;
        }
        self.update_checking = true;
        if manual {
            self.set_toast("正在检查 GitHub Release 新版本...", false);
        }
        let proxy = self.proxy.clone();
        self.rt_handle.spawn(async move {
            let res = aether_core::updater::check_for_update(None)
                .await
                .map_err(|e| e.to_string());
            let _ = proxy.send_event(AppEvent::UpdateCheckFinished(res.map(Box::new)));
        });
    }

    fn trigger_update_install(&mut self) {
        if self.update_installing {
            return;
        }
        let Some(info) = self.update_info.clone() else {
            return;
        };
        let Some(asset) = info.asset else {
            self.set_toast(
                format!(
                    "当前平台 ({}) 暂无便携更新包，请前往 Release 页面下载安装包",
                    info.release_target
                ),
                true,
            );
            return;
        };
        self.update_installing = true;
        self.set_toast(
            format!(
                "正在下载并校验 v{} ({})...",
                info.latest_version, asset.archive_name
            ),
            false,
        );
        let proxy = self.proxy.clone();
        let tag = info.latest_tag;
        let ver = info.latest_version;
        self.rt_handle.spawn(async move {
            let stage_dir = std::env::temp_dir().join(format!(
                "aether-gui-update-{}-{}",
                tag,
                std::process::id()
            ));
            let res =
                match aether_core::updater::download_and_stage_release(&asset, &stage_dir).await {
                    Ok(_) => aether_core::updater::spawn_self_update_helper_with_mode(
                        &stage_dir,
                        UpdateRelaunchMode::Gui,
                    )
                    .map(|_| ver)
                    .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
            let _ = proxy.send_event(AppEvent::UpdateInstallResult(res));
        });
    }

    pub(crate) fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        let message = msg.into();
        let now = Instant::now();
        let ttl = if is_error {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(3)
        };
        if let Some(last) = self.toast_queue.last_mut() {
            if last.message == message && last.is_error == is_error {
                last.expires_at = now + ttl;
                return;
            }
        }
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        self.toast_queue.push(ToastItem {
            id,
            message,
            is_error,
            expires_at: now + ttl,
        });
        if self.toast_queue.len() > 4 {
            let overflow = self.toast_queue.len() - 4;
            self.toast_queue.drain(..overflow);
        }
    }

    pub(crate) fn create_terminal_session(
        &mut self,
        title: String,
        host_id: String,
        host_label: String,
        cwd: String,
        open_immediately: bool,
        actions: &mut UiActions,
    ) -> u64 {
        let id = self.next_terminal_id;
        self.next_terminal_id = self.next_terminal_id.saturating_add(1);
        let final_title = if title.trim().is_empty() {
            format!("终端 #{id}")
        } else {
            title.trim().to_string()
        };
        let entry = TerminalSessionEntry {
            id,
            title: final_title,
            host_id,
            host_label,
            cwd: cwd.clone(),
            active: false,
            direct_focus: false,
            vt100: Vt100Screen::new(110, 28),
            input_line: String::new(),
            status_note: Some(if open_immediately {
                "正在启动远端 Shell…".into()
            } else {
                "已创建，连接隧道后即可启动".into()
            }),
        };
        self.terminal_sessions.push(entry);
        self.active_terminal_id = Some(id);
        if open_immediately {
            let cwd_opt = (!cwd.trim().is_empty()).then(|| cwd.trim().to_string());
            actions.tunnel_cmds.push(TunnelWorkspaceCmd::OpenPty {
                pty_id: id,
                cols: 110,
                rows: 28,
                cwd: cwd_opt,
            });
        }
        id
    }

    pub(crate) fn sync_theme(&mut self) {
        let pref = ThemePreference::from_str_key(&self.config.theme_mode);
        // An explicitly themed NSWindow reports its override through Window::theme.
        // Clear the override before reading the actual system appearance again.
        if NATIVE_WINDOW_CHROME {
            if let Some(window) = &self.window {
                window.set_theme(pref.window_theme());
                if pref == ThemePreference::System {
                    if let Some(theme) = window.theme() {
                        self.system_is_dark = theme == WinitTheme::Dark;
                    }
                }
            }
        }
        let dark = pref.resolve_dark(self.system_is_dark);
        self.palette = fonts::apply_aether_theme(&self.egui_ctx, dark);
        for pop in self.popout_terminals.values() {
            fonts::apply_aether_theme(&pop.egui_ctx, dark);
            if NATIVE_WINDOW_CHROME {
                pop.window.set_theme(pref.window_theme());
            }
            pop.window.request_redraw();
        }
        if let Some(orb) = &self.safety_orb {
            fonts::apply_aether_theme(&orb.egui_ctx, dark);
            orb.window.request_redraw();
        }
        if !NATIVE_WINDOW_CHROME {
            if let Some(w) = &self.window {
                w.set_theme(pref.window_theme());
            }
        }
        self.request_redraw();
    }

    fn save_config(&mut self, notify: bool) {
        self.agent_hub.sync_app_config(&self.config);
        match self.config.save_to(&self.config_path) {
            Ok(()) => {
                if self.system_service_active {
                    let ipc_path = AppConfig::daemon_ipc_file_path();
                    let cfg_clone = self.config.clone();
                    self.rt_handle.spawn(async move {
                        let _ = send_daemon_request(
                            &ipc_path,
                            DaemonRequest::UpdateConfig(Box::new(cfg_clone)),
                        )
                        .await;
                    });
                }
                if notify {
                    self.set_toast("配置已保存到本地", false);
                }
            }
            Err(e) => {
                self.set_toast(format!("保存配置失败：{e}"), true);
            }
        }
    }

    fn push_host_log(&mut self, line: String) {
        if self.host_logs.len() >= 120 {
            self.host_logs.pop_front();
        }
        self.host_logs.push_back(line);
    }

    fn outbound_client_key(&self) -> SecretKey {
        if self.system_service_active {
            let cli_key_path = AppConfig::config_dir().join("cli.key");
            if let Ok(k) = AppConfig::load_or_create_device_key(&cli_key_path) {
                return k;
            }
        }
        self.secret_key.clone()
    }

    fn ensure_shared_endpoint(&mut self) -> anyhow::Result<AetherEndpoint> {
        if let Some(ep) = &self.shared_endpoint {
            return Ok(ep.clone());
        }
        let transport = self
            .config
            .build_transport_config(self.host_handle.is_some());
        let ep = self.rt_handle.block_on(AetherEndpoint::bind(
            transport,
            Some(self.outbound_client_key()),
        ))?;
        self.shared_endpoint = Some(ep.clone());
        Ok(ep)
    }

    fn sync_live_allowlist(&self) {
        let peers = self.config.active_allowed_peer_ids();
        if let Some(handle) = &self.host_handle {
            handle.set_allowed_peer_ids(peers);
            handle.set_peer_permissions(&self.config.allowed_peers);
        } else if let Some(ep) = &self.shared_endpoint {
            ep.set_allowed_peer_ids(Vec::new());
        }
    }

    fn close_shared_endpoint_if_idle(&mut self) {
        if self.host_handle.is_none()
            && self.viewer_handle.is_none()
            && self.tunnel_handle.is_none()
        {
            if let Some(ep) = self.shared_endpoint.take() {
                self.rt_handle.spawn(async move {
                    ep.close().await;
                });
            }
        }
    }

    fn start_host(&mut self) {
        if self.system_service_active {
            let ipc_path = AppConfig::daemon_ipc_file_path();
            self.rt_handle.spawn(async move {
                let _ = send_daemon_request(&ipc_path, DaemonRequest::StartHost).await;
            });
            self.set_toast("已通知 SYSTEM 系统服务启动被控端", false);
            return;
        }
        if self.host_handle.is_some() {
            return;
        }
        self.save_config(false);
        self.host_config_dirty = false;
        let existing_ep = match self.ensure_shared_endpoint() {
            Ok(ep) => Some(ep),
            Err(e) => {
                self.set_toast(format!("初始化网络端点失败：{e}"), true);
                return;
            }
        };
        let handle = start_host_service(
            &self.rt_handle,
            self.secret_key.clone(),
            existing_ep,
            self.config.clone(),
            self.privacy_controller.clone(),
            self.assist_codes.clone(),
            Arc::clone(&self.agent_hub),
            self.proxy.clone(),
        );
        self.host_handle = Some(handle);
        self.host_status = HostStatus::Starting;
    }

    fn stop_host(&mut self) {
        if self.system_service_active {
            let ipc_path = AppConfig::daemon_ipc_file_path();
            self.rt_handle.spawn(async move {
                let _ = send_daemon_request(&ipc_path, DaemonRequest::StopHost).await;
            });
            self.host_status = HostStatus::Stopped;
            self.set_toast("已通知 SYSTEM 系统服务暂停被控端", false);
            return;
        }
        if let Some(handle) = self.host_handle.take() {
            handle.stop();
        }
        self.agent_hub.set_shared_endpoint(None);
        self.privacy_controller.disable();
        self.host_status = HostStatus::Stopped;
        self.host_config_dirty = false;
        self.close_shared_endpoint_if_idle();
    }

    fn sync_agent_gateway(&mut self) {
        if self.system_service_active {
            return;
        }
        self.agent_hub.sync_app_config(&self.config);
        if self.config.agent_hub.enabled {
            let need_restart = match &self.agent_gateway {
                None => true,
                Some(gw) => {
                    let configured_port = self.config.agent_hub.local_http_port;
                    configured_port != 0
                        && !gw
                            .descriptor
                            .bind_addr
                            .ends_with(&format!(":{configured_port}"))
                }
            };
            if need_restart {
                self.agent_gateway = None;
                let hub = Arc::clone(&self.agent_hub);
                let desc_path = AppConfig::agent_hub_descriptor_file_path();
                match self.rt_handle.block_on(hub.start_local_gateway(desc_path)) {
                    Ok(gw) => {
                        self.push_host_log(format!(
                            "A2A Agent Hub 本地网关已就绪 ({})",
                            gw.descriptor.base_url
                        ));
                        self.agent_gateway = Some(gw);
                    }
                    Err(e) => {
                        self.push_host_log(format!("A2A Agent Hub 网关启动失败：{e}"));
                    }
                }
            }
        } else if self.agent_gateway.take().is_some() {
            self.push_host_log("A2A Agent Hub 本地网关已停用".to_string());
        }
    }

    fn trigger_agent_peer_discovery(&mut self) {
        if self.agent_discovering {
            return;
        }
        self.agent_discovering = true;
        self.agent_hub.sync_app_config(&self.config);
        let hub = Arc::clone(&self.agent_hub);
        let proxy = self.proxy.clone();
        self.rt_handle.spawn(async move {
            let peers = hub.discover_all_peers().await;
            let total_agents: usize = peers.iter().map(|p| p.agents.len()).sum();
            let _ = proxy.send_event(AppEvent::AgentDiscoveryFinished(total_agents));
        });
    }

    fn trigger_agent_task_dispatch(&mut self, target: String, prompt: String, file_path: String) {
        if self.agent_dispatch_running {
            return;
        }
        self.agent_dispatch_running = true;
        self.agent_dispatch_output.clear();
        let hub = Arc::clone(&self.agent_hub);
        let proxy = self.proxy.clone();
        self.rt_handle.spawn(async move {
            let mut file_parts = Vec::new();
            if !file_path.is_empty() {
                match hub.stage_local_file(std::path::Path::new(&file_path), None) {
                    Ok((staged, uri)) => {
                        file_parts.push(aether_core::agent_hub::a2a::A2aFileContent {
                            name: Some(staged.name),
                            mime_type: Some(staged.mime_type),
                            bytes: None,
                            uri: Some(uri),
                        });
                    }
                    Err(e) => {
                        let _ = proxy.send_event(AppEvent::AgentTaskFinished {
                            ok: false,
                            text: format!("附带文件暂存失败：{e}"),
                        });
                        return;
                    }
                }
            }

            let (peer_opt, agent_id) = if let Some((p, a)) = target.split_once(':') {
                let pt = p.trim();
                if pt.is_empty() || pt.eq_ignore_ascii_case("local") {
                    (None, a.trim().to_string())
                } else {
                    (Some(pt.to_string()), a.trim().to_string())
                }
            } else {
                (None, target.trim().to_string())
            };

            let rpc_body = aether_core::agent_hub::a2a::build_message_rpc_request(
                "gui-1",
                "message/stream",
                &prompt,
                file_parts,
                None,
                None,
            );

            match peer_opt {
                None => {
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                    let p_stream = proxy.clone();
                    let pump = tokio::spawn(async move {
                        while let Some(ev) = rx.recv().await {
                            if let Some(txt) = extract_a2a_stream_delta(&ev) {
                                let _ = p_stream.send_event(AppEvent::AgentTaskStreamDelta(txt));
                            }
                        }
                    });
                    let final_json = hub
                        .handle_local_a2a_rpc_v2(
                            &agent_id,
                            &rpc_body,
                            Some("aether-desk-gui"),
                            None,
                            0,
                            None,
                            Some(tx),
                        )
                        .await
                        .jsonrpc_body;
                    let _ = pump.await;
                    let summary = extract_a2a_text(&final_json).unwrap_or(final_json);
                    let _ = proxy.send_event(AppEvent::AgentTaskFinished {
                        ok: true,
                        text: summary,
                    });
                }
                Some(peer) => {
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<
                        aether_core::protocol::agent::AgentStreamFrame,
                    >();
                    let p_stream = proxy.clone();
                    let mut collected = String::new();
                    let worker_hub = Arc::clone(&hub);
                    let peer_c = peer.clone();
                    let agent_c = agent_id.clone();
                    let worker = tokio::spawn(async move {
                        worker_hub
                            .call_remote_agent_stream(
                                &peer_c,
                                &agent_c,
                                rpc_body,
                                Some("aether-desk-gui".into()),
                                None,
                                0,
                                tx,
                            )
                            .await
                    });
                    let mut err_msg: Option<String> = None;
                    while let Some(frame) = rx.recv().await {
                        match frame {
                            aether_core::protocol::agent::AgentStreamFrame::Event { data_json } => {
                                if let Some(txt) = extract_a2a_text(&data_json) {
                                    collected = txt;
                                }
                                if let Some(delta) = extract_a2a_stream_delta(&data_json) {
                                    let _ =
                                        p_stream.send_event(AppEvent::AgentTaskStreamDelta(delta));
                                }
                            }
                            aether_core::protocol::agent::AgentStreamFrame::End => break,
                            aether_core::protocol::agent::AgentStreamFrame::Error { message } => {
                                err_msg = Some(message);
                                break;
                            }
                        }
                    }
                    let join_res = worker.await;
                    if let Some(e) = err_msg {
                        hub.record_outbound_task_summary(
                            &format!("out-{}", aether_core::app_config::now_unix_secs()),
                            "gui",
                            &peer,
                            &agent_id,
                            &prompt,
                            aether_core::agent_hub::a2a::TaskState::Failed,
                            &e,
                        );
                        let _ =
                            proxy.send_event(AppEvent::AgentTaskFinished { ok: false, text: e });
                    } else if let Ok(Err(e)) = join_res {
                        let msg = e.to_string();
                        hub.record_outbound_task_summary(
                            &format!("out-{}", aether_core::app_config::now_unix_secs()),
                            "gui",
                            &peer,
                            &agent_id,
                            &prompt,
                            aether_core::agent_hub::a2a::TaskState::Failed,
                            &msg,
                        );
                        let _ = proxy.send_event(AppEvent::AgentTaskFinished {
                            ok: false,
                            text: msg,
                        });
                    } else {
                        hub.record_outbound_task_summary(
                            &format!("out-{}", aether_core::app_config::now_unix_secs()),
                            "gui",
                            &peer,
                            &agent_id,
                            &prompt,
                            aether_core::agent_hub::a2a::TaskState::Completed,
                            &collected,
                        );
                        let _ = proxy.send_event(AppEvent::AgentTaskFinished {
                            ok: true,
                            text: collected,
                        });
                    }
                }
            }
        });
    }

    fn connect_to_host(&mut self, host_id: String, label: String, direct_addr: String) {
        self.connect_to_host_inner(host_id, label, direct_addr, false);
    }

    fn connect_to_host_inner(
        &mut self,
        host_id: String,
        label: String,
        direct_addr: String,
        is_reconnect: bool,
    ) -> bool {
        self.viewer_reconnect_gate.invalidate();
        if let Some(handle) = self.viewer_handle.take() {
            for ev in self.held_keys.drain_release_events() {
                let _ = handle.reliable_tx.send(ev);
            }
            handle.disconnect();
        }
        #[cfg(target_os = "windows")]
        {
            self.ll_hook = None;
        }

        let shared_ep = match self.ensure_shared_endpoint() {
            Ok(ep) => Some(ep),
            Err(e) => {
                self.set_toast(format!("初始化网络端点失败：{e}"), true);
                return false;
            }
        };

        match start_viewer_session(
            &self.rt_handle,
            self.outbound_client_key(),
            shared_ep,
            self.config.clone(),
            host_id.clone(),
            direct_addr.clone(),
            self.proxy.clone(),
        ) {
            Ok(handle) => {
                if !is_reconnect {
                    self.config
                        .upsert_saved_host(&host_id, &label, &direct_addr);
                    self.save_config(false);
                    self.viewer_reconnect_attempt = 0;
                    self.viewer_reconnect_reason = None;
                    self.has_video_frame = false;
                    self.viewer_host_notice = None;
                    self.remote_privacy_active = false;
                    self.viewer_read_only = false;
                }
                self.viewer_user_disconnected = false;
                self.viewer_last_target =
                    Some((host_id.clone(), label.clone(), direct_addr.clone()));

                #[cfg(target_os = "windows")]
                {
                    self.ll_hook = LowLevelKeyboardHook::install(
                        self.config.modifier_map,
                        handle.reliable_tx.clone(),
                    )
                    .ok();
                    if let Some(hook) = &self.ll_hook {
                        hook.set_focused(self.window_focused);
                    }
                }

                let display_name = if label.trim().is_empty() {
                    short_id(&host_id)
                } else {
                    label.trim().to_string()
                };
                self.viewer_handle = Some(handle);
                self.viewer_connecting_target = Some(display_name);
                self.viewer_session_info = None;
                self.viewer_session_started_at = None;
                self.viewer_telemetry = None;
                self.hud_expanded = true;
                self.control_center_open = false;
                self.hud_auto_collapse_at = None;
                self.hud_user_interacted = false;
                self.view_mode = ViewMode::RemoteSession;
                if let Some(p) = &mut self.presenter {
                    p.renderer.set_scale_mode(DisplayScaleMode::from_str_key(
                        &self.config.display_scale_mode,
                    ));
                }
                self.update_window_title();
                true
            }
            Err(e) => {
                self.set_toast(format!("{e}"), true);
                false
            }
        }
    }

    fn disconnect_viewer(&mut self) {
        self.viewer_user_disconnected = true;
        self.viewer_reconnect_gate.invalidate();
        self.viewer_reconnect_attempt = 0;
        self.viewer_reconnect_reason = None;
        self.viewer_host_notice = None;
        self.viewer_last_target = None;
        if let Some(handle) = self.viewer_handle.take() {
            for ev in self.held_keys.drain_release_events() {
                let _ = handle.reliable_tx.send(ev);
            }
            handle.disconnect();
        }
        #[cfg(target_os = "windows")]
        {
            self.ll_hook = None;
        }
        self.viewer_connecting_target = None;
        self.viewer_session_info = None;
        self.viewer_session_started_at = None;
        self.viewer_telemetry = None;
        self.has_video_frame = false;
        self.control_center_open = false;
        self.hud_auto_collapse_at = None;
        self.hud_user_interacted = false;
        if let Some(p) = &mut self.presenter {
            p.renderer.set_top_inset_px(0);
        }
        self.remote_privacy_active = false;
        self.viewer_read_only = false;
        self.hovered_drop_file = None;
        self.remote_cursor_raw = None;
        self.remote_cursor_cache = None;
        self.cursor_in_video = false;
        self.active_display_id = 0;
        if let Some(w) = &self.window {
            w.set_cursor_visible(true);
            w.set_cursor(Cursor::Icon(CursorIcon::Default));
        }
        self.view_mode = ViewMode::Dashboard;
        if self.is_fullscreen {
            self.set_fullscreen(false);
        }
        self.close_shared_endpoint_if_idle();
        self.update_window_title();
    }

    fn schedule_viewer_reconnect(&mut self, reason: String) {
        if self.viewer_reconnect_gate.is_pending() {
            return;
        }
        if let Some(handle) = self.viewer_handle.take() {
            for ev in self.held_keys.drain_release_events() {
                let _ = handle.reliable_tx.send(ev);
            }
            handle.disconnect();
        }
        #[cfg(target_os = "windows")]
        {
            self.ll_hook = None;
        }
        self.viewer_session_info = None;
        self.viewer_telemetry = None;
        self.cursor_in_video = false;
        if let Some(w) = &self.window {
            w.set_cursor_visible(true);
            w.set_cursor(Cursor::Icon(CursorIcon::Default));
        }
        self.viewer_reconnect_attempt = self.viewer_reconnect_attempt.saturating_add(1);
        self.viewer_reconnect_reason = Some(reason);
        let delay = viewer_reconnect_delay(self.viewer_reconnect_attempt);
        let generation = self.viewer_reconnect_gate.schedule();
        let proxy = self.proxy.clone();
        self.rt_handle.spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = proxy.send_event(AppEvent::ViewerReconnectTick(generation));
        });
        self.update_window_title();
        self.request_redraw();
    }

    fn connect_tunnel(&mut self, host_id: String, label: String, direct_addr: String) {
        self.connect_tunnel_inner(host_id, label, direct_addr, false);
    }

    fn connect_tunnel_inner(
        &mut self,
        host_id: String,
        label: String,
        direct_addr: String,
        is_reconnect: bool,
    ) -> bool {
        self.tunnel_reconnect_gate.invalidate();
        if let Some(handle) = self.tunnel_handle.take() {
            handle.disconnect();
        }
        let shared_ep = match self.ensure_shared_endpoint() {
            Ok(ep) => Some(ep),
            Err(e) => {
                self.set_toast(format!("初始化网络端点失败：{e}"), true);
                return false;
            }
        };

        match start_tunnel_workspace(
            &self.rt_handle,
            self.secret_key.clone(),
            shared_ep,
            self.config.clone(),
            host_id.clone(),
            direct_addr.clone(),
            self.proxy.clone(),
        ) {
            Ok(handle) => {
                if !is_reconnect {
                    self.config
                        .upsert_saved_host(&host_id, &label, &direct_addr);
                    self.save_config(false);
                    self.tunnel_saved_forwards.clear();
                    self.tunnel_reconnect_attempt = 0;
                    self.fs_entries.clear();
                    self.fs_current_path = "~".to_string();
                }
                self.tunnel_user_disconnected = false;
                self.tunnel_last_target =
                    Some((host_id.clone(), label.clone(), direct_addr.clone()));
                self.connect_host_id = host_id;
                self.connect_host_label = label;
                self.connect_direct_addr = direct_addr;
                self.tunnel_handle = Some(handle);
                self.tunnel_connecting = true;
                self.tunnel_info = None;
                self.tunnel_forwards.clear();
                self.active_forward_map.clear();
                self.socks5_active_addr = None;
                for s in &mut self.terminal_sessions {
                    s.active = false;
                }
                self.exec_running = false;
                if !is_reconnect {
                    self.active_tab = NavTab::Workspace;
                    self.view_mode = ViewMode::Dashboard;
                }
                self.update_window_title();
                true
            }
            Err(e) => {
                self.set_toast(format!("{e}"), true);
                false
            }
        }
    }

    fn disconnect_tunnel(&mut self) {
        self.tunnel_user_disconnected = true;
        self.tunnel_reconnect_gate.invalidate();
        self.tunnel_reconnect_attempt = 0;
        self.tunnel_last_target = None;
        self.tunnel_saved_forwards.clear();
        if let Some(handle) = self.tunnel_handle.take() {
            handle.disconnect();
        }
        self.tunnel_connecting = false;
        self.tunnel_info = None;
        self.tunnel_forwards.clear();
        self.active_forward_map.clear();
        self.socks5_active_addr = None;
        for s in &mut self.terminal_sessions {
            s.active = false;
            s.status_note = Some("隧道已断开".into());
        }
        self.exec_running = false;
        self.close_shared_endpoint_if_idle();
        self.update_window_title();
    }

    fn schedule_tunnel_reconnect(&mut self, reason: String) {
        if self.tunnel_reconnect_gate.is_pending() {
            return;
        }
        self.tunnel_reconnect_attempt = self.tunnel_reconnect_attempt.saturating_add(1);
        let delay = tunnel_reconnect_delay(self.tunnel_reconnect_attempt);
        let generation = self.tunnel_reconnect_gate.schedule();
        self.set_toast(
            format!(
                "隧道中断，{}s 后自动重连（第 {} 次）：{reason}",
                delay.as_secs(),
                self.tunnel_reconnect_attempt
            ),
            true,
        );
        let proxy = self.proxy.clone();
        self.rt_handle.spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = proxy.send_event(AppEvent::TunnelReconnectTick(generation));
        });
    }

    fn set_fullscreen(&mut self, fullscreen: bool) {
        self.is_fullscreen = fullscreen;
        if let Some(w) = &self.window {
            w.set_fullscreen(if fullscreen {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
        }
    }

    fn update_window_title(&mut self) {
        let Some(w) = &self.window else { return };
        let next_title = match self.view_mode {
            ViewMode::Dashboard => format!("AetherDesk v{APP_VERSION}"),
            ViewMode::RemoteSession => {
                if let Some(info) = &self.viewer_session_info {
                    if NATIVE_WINDOW_CHROME {
                        format!("{} · AetherDesk", info.host_name)
                    } else if let Some(t) = &self.viewer_telemetry {
                        format!(
                            "AetherDesk · {} · {} · {:.0}ms · {:.0} FPS",
                            info.host_name,
                            path_label(t.path_mode),
                            t.rtt_ms,
                            t.fps
                        )
                    } else {
                        format!("AetherDesk · {}", info.host_name)
                    }
                } else if let Some(target) = &self.viewer_connecting_target {
                    format!("AetherDesk · 正在连接 {target}…")
                } else {
                    return;
                }
            }
        };
        if self.last_window_title != next_title {
            w.set_title(&next_title);
            self.last_window_title = next_title;
        }
    }

    fn request_redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(crate) fn remote_top_bar_docked(&self) -> bool {
        self.view_mode == ViewMode::RemoteSession
            && self.config.remote_hud_style != "floating"
            && self.hud_expanded
    }

    pub(crate) fn remote_top_bar_inset_px(&self) -> u32 {
        if !self.remote_top_bar_docked() {
            return 0;
        }
        let sf = self
            .window
            .as_ref()
            .map(|w| w.scale_factor())
            .unwrap_or(1.0);
        (REMOTE_TOP_BAR_HEIGHT_PT as f64 * sf).round().max(0.0) as u32
    }

    fn hit_test_resize_direction(&self, x: f64, y: f64) -> Option<ResizeDirection> {
        if NATIVE_WINDOW_CHROME || self.is_fullscreen || self.is_maximized {
            return None;
        }
        let sf = self
            .window
            .as_ref()
            .map(|w| w.scale_factor())
            .unwrap_or(1.0);
        let edge = (6.0 * sf).max(5.0);
        let w = self.window_size.0 as f64;
        let h = self.window_size.1 as f64;
        if w < edge * 4.0 || h < edge * 4.0 {
            return None;
        }
        let left = x <= edge;
        let right = x >= (w - edge);
        let top = y <= edge;
        let bottom = y >= (h - edge);
        match (left, right, top, bottom) {
            (true, false, true, false) => Some(ResizeDirection::NorthWest),
            (false, true, true, false) => Some(ResizeDirection::NorthEast),
            (true, false, false, true) => Some(ResizeDirection::SouthWest),
            (false, true, false, true) => Some(ResizeDirection::SouthEast),
            (true, false, false, false) => Some(ResizeDirection::West),
            (false, true, false, false) => Some(ResizeDirection::East),
            (false, false, true, false) => Some(ResizeDirection::North),
            (false, false, false, true) => Some(ResizeDirection::South),
            _ => None,
        }
    }

    fn active_video_and_host_dims(&self) -> ((u32, u32), (u32, u32), (u32, u32)) {
        let raw_view = self
            .presenter
            .as_ref()
            .map(|p| p.size())
            .unwrap_or(self.window_size);
        let inset = self.remote_top_bar_inset_px();
        let view = (raw_view.0, raw_view.1.saturating_sub(inset).max(1));
        let host_disp = self
            .viewer_session_info
            .as_ref()
            .and_then(|info| {
                info.displays
                    .iter()
                    .find(|d| d.display_id == self.active_display_id)
                    .map(|d| (d.width, d.height))
                    .or(Some((info.display_width, info.display_height)))
            })
            .filter(|&(w, h)| w > 1 && h > 1);
        let video = self
            .presenter
            .as_ref()
            .map(|p| p.renderer.video_dimensions())
            .filter(|&(w, h)| w > 1 && h > 1)
            .or(host_disp)
            .unwrap_or(view);
        (view, video, host_disp.unwrap_or(video))
    }

    fn is_point_in_video(&self, x: f64, y: f64) -> bool {
        let inset = self.remote_top_bar_inset_px() as f64;
        if y < inset {
            return false;
        }
        let ((view_w, view_h), (video_w, video_h), _) = self.active_video_and_host_dims();
        is_cursor_inside_video_rect(
            x,
            y - inset,
            view_w as f64,
            view_h as f64,
            video_w as f64,
            video_h as f64,
        )
    }

    fn normalized_remote_cursor(&self, x: f64, y: f64) -> NormalizedPoint {
        let inset = self.remote_top_bar_inset_px() as f64;
        let ((view_w, view_h), (video_w, video_h), _) = self.active_video_and_host_dims();
        normalize_cursor_point_in_letterbox(
            x,
            (y - inset).max(0.0),
            view_w as f64,
            view_h as f64,
            video_w as f64,
            video_h as f64,
            self.active_display_id,
        )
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
        let ((view_w, view_h), (video_w, video_h), (host_w, host_h)) =
            self.active_video_and_host_dims();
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
        if let Some((cached_hash, cw, ch, _)) = &self.remote_cursor_cache {
            if *cached_hash == raw.cursor_hash && *cw == dst_w && *ch == dst_h {
                return;
            }
        }
        match CustomCursor::from_rgba(scaled_rgba, dst_w, dst_h, dst_hx, dst_hy) {
            Ok(src) => {
                let custom = event_loop.create_custom_cursor(src);
                self.remote_cursor_cache = Some((raw.cursor_hash, dst_w, dst_h, custom));
            }
            Err(e) => {
                warn!(error = %e, dst_w, dst_h, "failed building remote CustomCursor");
            }
        }
    }

    fn should_show_remote_cursor(&self) -> bool {
        self.view_mode == ViewMode::RemoteSession
            && self.viewer_session_info.is_some()
            && self.cursor_in_video
            && !self.egui_ctx.egui_wants_pointer_input()
    }

    fn apply_remote_cursor_to_window(&self, window: &Window) {
        if let Some(raw) = &self.remote_cursor_raw {
            if !raw.visible {
                window.set_cursor_visible(false);
            } else if let Some((_, _, _, custom)) = &self.remote_cursor_cache {
                window.set_cursor_visible(true);
                window.set_cursor(Cursor::Custom(custom.clone()));
            } else {
                window.set_cursor_visible(true);
            }
        } else {
            window.set_cursor_visible(true);
        }
    }

    fn toggle_remote_privacy_action(&mut self) {
        let next = !self.remote_privacy_active;
        // Send generic toggle so Host honors its OWN configured wallpaper/screensaver instead of
        // overwriting with Viewer's local wallpaper. Persist override ONLY on Viewer for this Host!
        let cfg = aether_core::protocol::control::PrivacyScreenConfig {
            enabled: next,
            mode: aether_core::protocol::control::PrivacyScreenMode::SolidBlack,
            block_local_input: false,
        };
        if let Some(h) = &self.viewer_handle {
            h.send_control(ControlMessage::SetPrivacyScreen(cfg));
        }
        if let Some(info) = &self.viewer_session_info {
            let hid = info.host_id.clone();
            self.config
                .update_host_overrides(&hid, |ov| ov.privacy_screen = Some(next));
            self.save_config(false);
        }
    }

    fn toggle_view_only_action(&mut self) {
        self.viewer_read_only = !self.viewer_read_only;
        if let Some(h) = &self.viewer_handle {
            h.send_control(ControlMessage::SetInputMode {
                relative_mouse: false,
                view_only: self.viewer_read_only,
            });
            if self.viewer_read_only {
                for ev in self.held_keys.drain_release_events() {
                    let _ = h.reliable_tx.send(ev);
                }
            }
        }
        if let Some(info) = &self.viewer_session_info {
            let hid = info.host_id.clone();
            let ro = self.viewer_read_only;
            self.config
                .update_host_overrides(&hid, |ov| ov.view_only = Some(ro));
            self.save_config(false);
        }
        self.set_toast(
            if self.viewer_read_only {
                "已切换为只读观摩模式（Ctrl+Alt+Shift+R 恢复操控）"
            } else {
                "已恢复正常操控模式"
            },
            false,
        );
    }

    fn save_remote_screenshot(&mut self) {
        let Some(p) = &self.presenter else {
            self.set_toast("当前无画面可截图", true);
            return;
        };
        let Some((w, h, rgba)) = p.renderer.capture_screenshot_rgba8() else {
            self.set_toast("当前尚无已解码画面", true);
            return;
        };
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let out_dir = default_screenshots_dir();
        let _ = std::fs::create_dir_all(&out_dir);
        let path = out_dir.join(format!("AetherDesk-{ts}.png"));
        match image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8) {
            Ok(()) => self.set_toast(format!("已保存无损截图：{}", path.display()), false),
            Err(e) => self.set_toast(format!("保存截图失败：{e}"), true),
        }
    }

    fn render_frame(&mut self, event_loop: &ActiveEventLoop) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if self.presenter.is_none() || self.egui_state.is_none() || self.egui_renderer.is_none() {
            return;
        }

        let raw_input = self
            .egui_state
            .as_mut()
            .expect("egui_state checked above")
            .take_egui_input(&window);

        let egui_ctx = self.egui_ctx.clone();
        let mut actions = UiActions::default();
        let full_output = egui_ctx.run_ui(raw_input, |ui| match self.view_mode {
            ViewMode::Dashboard => self.build_main_shell_ui(ui, &mut actions),
            ViewMode::RemoteSession => self.build_remote_hud_ui(ui, &mut actions),
        });

        let pixels_per_point = full_output.pixels_per_point;
        let paint_jobs = egui_ctx.tessellate(full_output.shapes, pixels_per_point);

        if let Some(egui_state) = self.egui_state.as_mut() {
            egui_state.handle_platform_output(&window, full_output.platform_output);
        }
        // If any UI widget (e.g. sidebar tab click or toggle switch) requested an immediate
        // follow-up repaint during this frame, schedule a redraw so active highlights never lag.
        if full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay.is_zero())
        {
            window.request_redraw();
        }
        if self.should_show_remote_cursor() {
            self.apply_remote_cursor_to_window(&window);
        } else {
            window.set_cursor_visible(true);
        }

        let mut textures_delta = full_output.textures_delta;
        let draw_video = self.view_mode == ViewMode::RemoteSession && self.has_video_frame;
        let top_inset_px = self.remote_top_bar_inset_px();
        if let (Some(presenter), Some(egui_renderer)) =
            (self.presenter.as_mut(), self.egui_renderer.as_mut())
        {
            presenter.renderer.set_top_inset_px(top_inset_px);
            let (width, height) = presenter.size();
            let screen_descriptor = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [width.max(1), height.max(1)],
                pixels_per_point,
            };

            for (id, deltas) in textures_delta.set.drain() {
                for image_delta in &deltas {
                    egui_renderer.update_texture(
                        presenter.renderer.device(),
                        presenter.renderer.queue(),
                        id,
                        image_delta,
                    );
                }
            }

            presenter.present_with_overlay(
                draw_video,
                |device, queue, encoder, target_view, _, _| {
                    let user_cmds = egui_renderer.update_buffers(
                        device,
                        queue,
                        encoder,
                        &paint_jobs,
                        &screen_descriptor,
                    );

                    let load_op = if draw_video {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(self.palette.clear_wgpu_color())
                    };

                    let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("aether-egui-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: load_op,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    let mut render_pass = render_pass.forget_lifetime();
                    egui_renderer.render(&mut render_pass, &paint_jobs, &screen_descriptor);
                    drop(render_pass);

                    user_cmds
                },
            );

            for id in textures_delta.free.drain() {
                egui_renderer.free_texture(&id);
            }
        } else {
            textures_delta.clear();
        }

        self.apply_ui_actions(actions, event_loop);
    }

    fn apply_ui_actions(&mut self, actions: UiActions, event_loop: &ActiveEventLoop) {
        if let Some((text, toast_msg)) = actions.copy_text {
            if let Some(state) = &mut self.egui_state {
                state.set_clipboard_text(text);
            }
            self.set_toast(toast_msg, false);
        }
        if let Some(pref) = actions.set_theme_mode {
            self.config.theme_mode = pref.as_str_key().to_string();
            self.save_config(false);
            self.sync_theme();
        }
        if actions.save_config {
            self.save_config(true);
            self.sync_live_allowlist();
            if self.host_handle.is_some() {
                self.host_config_dirty = true;
            }
        }
        if actions.start_host {
            self.start_host();
        }
        if actions.stop_host {
            self.stop_host();
        }
        if actions.restart_host {
            self.stop_host();
            if let Some(ep) = self.shared_endpoint.take() {
                self.rt_handle.spawn(async move {
                    ep.close().await;
                });
            }
            self.start_host();
            self.set_toast("已应用最新网络设置并重启被控服务", false);
        }
        if let Some((id, label, direct)) = actions.connect_host {
            self.connect_to_host(id, label, direct);
        }
        if let Some((id, label, direct)) = actions.connect_tunnel {
            self.connect_tunnel(id, label, direct);
        }
        if actions.disconnect_tunnel {
            self.disconnect_tunnel();
        }
        if actions.update_host_tunnel_caps {
            if let Some(h) = &self.host_handle {
                h.set_tunnel_capabilities(self.config.tunnel_capabilities);
            }
            self.save_config(false);
        }
        if actions.update_host_power_policy {
            if let Some(h) = &self.host_handle {
                h.set_allow_power_control(self.config.allow_power_control);
            }
        }
        if actions.update_host_peer_perms {
            self.sync_live_allowlist();
        }
        if actions.update_host_privacy_settings {
            if let Some(h) = &self.host_handle {
                h.update_privacy_settings(&self.config.privacy_screensaver);
            } else if self.privacy_controller.is_active() {
                let cfg = self.config.privacy_screensaver.to_privacy_config(true);
                let _ = self.privacy_controller.apply(cfg);
            }
        }
        if actions.pick_privacy_wallpaper {
            spawn_native_file_picker(
                self.proxy.clone(),
                "选择防窥屏壁纸（图片或视频）",
                "壁纸文件 (*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif;*.mp4;*.mov;*.mkv;*.webm)|*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif;*.mp4;*.mov;*.mkv;*.webm|所有文件 (*.*)|*.*",
                PickerTarget::PrivacyWallpaper,
            );
        }
        if actions.pick_qr_image_for_device {
            spawn_native_file_picker(
                self.proxy.clone(),
                "选择包含 AetherDesk 二维码的图片",
                "图片文件 (*.png;*.jpg;*.jpeg;*.webp;*.bmp)|*.png;*.jpg;*.jpeg;*.webp;*.bmp|所有文件 (*.*)|*.*",
                PickerTarget::QrDevice,
            );
        }
        if actions.pick_qr_image_for_peer {
            spawn_native_file_picker(
                self.proxy.clone(),
                "选择对方设备的二维码图片",
                "图片文件 (*.png;*.jpg;*.jpeg;*.webp;*.bmp)|*.png;*.jpg;*.jpeg;*.webp;*.bmp|所有文件 (*.*)|*.*",
                PickerTarget::QrPeer,
            );
        }
        if actions.paste_share_link_for_device {
            if let Some(text) = read_system_clipboard_text() {
                let trimmed = text.trim().to_string();
                if !trimmed.is_empty() {
                    self.fill_add_device_from_text(&trimmed);
                } else {
                    self.set_toast("剪贴板为空，请先复制共享链接或设备 ID", true);
                }
            } else {
                self.set_toast("无法读取剪贴板文本", true);
            }
        }
        if actions.paste_share_link_for_peer {
            if let Some(text) = read_system_clipboard_text() {
                let trimmed = text.trim().to_string();
                if !trimmed.is_empty() {
                    self.fill_add_peer_from_text(&trimmed);
                } else {
                    self.set_toast("剪贴板为空，请先复制对方共享链接或设备 ID", true);
                }
            } else {
                self.set_toast("无法读取剪贴板文本", true);
            }
        }
        if let Some(preview) = actions.toggle_safety_orb_preview {
            self.preview_safety_orb = preview;
            self.sync_safety_orb_window(event_loop);
        }
        if actions.sync_safety_orb {
            self.sync_safety_orb_window(event_loop);
        }
        if let Some((host_id, host_label, direct_addr, act)) = actions.send_device_power_action {
            let act_label = match act {
                RemotePowerAction::Restart => "重启电脑",
                RemotePowerAction::Shutdown => "关闭电脑",
                RemotePowerAction::Sleep => "休眠",
                RemotePowerAction::LockScreen => "锁屏",
            };
            // Prefer active viewer session if connected to this host, else send over lightweight tunnel!
            if self
                .viewer_session_info
                .as_ref()
                .is_some_and(|v| v.host_id.eq_ignore_ascii_case(&host_id))
            {
                if let Some(h) = &self.viewer_handle {
                    h.send_control(ControlMessage::PowerAction(act));
                    self.set_toast(format!("已向 {host_label} 发送「{act_label}」指令"), false);
                }
            } else if self.tunnel_info.is_some()
                && self
                    .tunnel_last_target
                    .as_ref()
                    .is_some_and(|(tid, _, _)| tid.eq_ignore_ascii_case(&host_id))
            {
                if let Some(th) = &self.tunnel_handle {
                    th.send(TunnelWorkspaceCmd::RemotePower(act));
                    self.set_toast(format!("已向 {host_label} 发送「{act_label}」指令"), false);
                }
            } else {
                // One-shot tunnel power command in background
                let transport = self.config.build_transport_config(false);
                let secret = self.secret_key.clone();
                let proxy = self.proxy.clone();
                let all_relays = self.config.all_relay_urls();
                let host_label_bg = host_label.clone();
                self.rt_handle.spawn(async move {
                    let res: anyhow::Result<String> = async {
                        let endpoint_id =
                            aether_core::transport::identity::parse_endpoint_id(&host_id)?;
                        let mut addr = aether_core::transport::EndpointAddr::new(endpoint_id);
                        if !direct_addr.trim().is_empty() {
                            if let Ok(sa) = direct_addr.trim().parse::<std::net::SocketAddr>() {
                                addr = addr.with_ip_addr(sa);
                            }
                        }
                        for relay_s in &all_relays {
                            if let Ok(ru) = relay_s.parse::<aether_core::transport::RelayUrl>() {
                                addr = addr.with_relay_url(ru);
                            }
                        }
                        let ep = aether_core::transport::iroh_backend::AetherEndpoint::bind(
                            transport,
                            Some(secret),
                        )
                        .await?;
                        let conn =
                            tokio::time::timeout(Duration::from_secs(15), ep.connect_tunnel(addr))
                                .await
                                .map_err(|_| anyhow::anyhow!("连接超时"))??;
                        let client = aether_core::tunnel::TunnelClient::new(conn);
                        let msg =
                            tokio::time::timeout(Duration::from_secs(10), client.power_action(act))
                                .await
                                .map_err(|_| anyhow::anyhow!("响应超时"))??;
                        client.close();
                        ep.close().await;
                        Ok(msg)
                    }
                    .await;
                    match res {
                        Ok(msg) => {
                            let _ = proxy.send_event(AppEvent::TunnelFsOpResult {
                                ok: true,
                                message: format!("{host_label_bg} 已执行「{act_label}」：{msg}"),
                            });
                        }
                        Err(e) => {
                            let _ = proxy.send_event(AppEvent::TunnelFsOpResult {
                                ok: false,
                                message: format!("向 {host_label_bg} 发送「{act_label}」失败：{e}"),
                            });
                        }
                    }
                });
                self.set_toast(
                    format!("正在向 {host_label} 发送「{act_label}」指令…"),
                    false,
                );
            }
        }
        if let Some(enable) = actions.toggle_local_privacy_preview {
            let cfg = self.config.privacy_screensaver.to_privacy_config(enable);
            let st = self.privacy_controller.apply(cfg);
            if let Some(err) = st.error {
                self.set_toast(format!("防窥屏错误：{err}"), true);
            } else {
                self.set_toast(
                    format!(
                        "本机防窥屏：{} ({})",
                        if st.active { "已开启" } else { "已关闭" },
                        st.mode_summary
                    ),
                    false,
                );
            }
        }
        if actions.toggle_remote_privacy {
            self.toggle_remote_privacy_action();
        }
        if let Some(sc) = actions.send_system_shortcut {
            if let Some(h) = &self.viewer_handle {
                h.send_control(ControlMessage::SendSystemShortcut(sc));
                self.set_toast(format!("已发送系统快捷键 {:?}", sc), false);
            }
        }
        if let Some(act) = actions.send_remote_power {
            if let Some(h) = &self.viewer_handle {
                h.send_control(ControlMessage::PowerAction(act));
                self.set_toast(format!("已发送远端电源指令 {:?}", act), false);
            }
        }
        if actions.capture_screenshot {
            self.save_remote_screenshot();
        }
        if actions.toggle_view_only {
            self.toggle_view_only_action();
        }
        if let Some(preset) = actions.set_live_quality {
            self.config.quality_preset = preset;
            if let Some(info) = &self.viewer_session_info {
                let hid = info.host_id.clone();
                self.config
                    .update_host_overrides(&hid, |ov| ov.quality_preset = Some(preset));
            }
            self.save_config(false);
            if let Some(h) = &self.viewer_handle {
                h.send_control(ControlMessage::UpdatePreference(
                    self.config.build_viewer_config().default_preference,
                ));
            }
        }
        if let Some(fps) = actions.set_live_fps {
            self.config.target_fps = fps;
            if let Some(info) = &self.viewer_session_info {
                let hid = info.host_id.clone();
                self.config
                    .update_host_overrides(&hid, |ov| ov.target_fps = Some(fps));
            }
            self.save_config(false);
            if let Some(h) = &self.viewer_handle {
                h.send_control(ControlMessage::UpdatePreference(
                    self.config.build_viewer_config().default_preference,
                ));
            }
        }
        if let Some(mode) = actions.set_scale_mode {
            self.config.display_scale_mode = mode.as_str_key().to_string();
            self.save_config(false);
            if let Some(p) = &mut self.presenter {
                p.renderer.set_scale_mode(mode);
            }
        }
        if actions.probe_saved_hosts {
            self.set_toast("正在并发探测所有常用设备在线状态与 RTT...", false);
            self.trigger_saved_hosts_probe();
        }
        if let Some(mac) = actions.send_wol_mac {
            match send_wol_magic_packet(&mac) {
                Ok(()) => {
                    self.set_toast(format!("已向 {mac} 广播局域网 Wake-on-LAN 唤醒包"), false)
                }
                Err(e) => self.set_toast(format!("WOL 唤醒失败：{e}"), true),
            }
        }
        if actions.export_diagnostics {
            let logs: Vec<String> = self.host_logs.iter().cloned().collect();
            match export_sanitized_diagnostic_bundle(
                &self.config,
                &self.local_endpoint_id,
                &self.telemetry_history,
                &logs,
            ) {
                Ok(path) => self.set_toast(format!("已导出脱敏诊断包：{}", path.display()), false),
                Err(e) => self.set_toast(format!("导出诊断包失败：{e}"), true),
            }
        }
        if actions.install_bg_service {
            let host_exe = std::env::current_exe()
                .ok()
                .and_then(|e| {
                    e.parent().map(|d| {
                        d.join(if cfg!(target_os = "windows") {
                            "aether-host.exe"
                        } else {
                            "aether-host"
                        })
                    })
                })
                .unwrap_or_else(|| PathBuf::from("aether-host"));
            match install_host_service(&host_exe) {
                Ok(msg) => self.set_toast(msg, false),
                Err(e) => self.set_toast(format!("安装后台服务失败：{e}"), true),
            }
            self.cached_service_status = None;
        }
        if actions.uninstall_bg_service {
            match uninstall_host_service() {
                Ok(msg) => self.set_toast(msg, false),
                Err(e) => self.set_toast(format!("卸载后台服务失败：{e}"), true),
            }
            self.cached_service_status = None;
        }
        if actions.disconnect_viewer {
            self.disconnect_viewer();
        }
        if actions.reconnect_viewer_now {
            if let Some((id, label, direct)) = self.viewer_last_target.clone() {
                self.connect_to_host_inner(id, label, direct, true);
            }
        }
        if actions.toggle_fullscreen {
            self.set_fullscreen(!self.is_fullscreen);
        }
        if actions.window_drag {
            if let Some(w) = &self.window {
                let _ = w.drag_window();
            }
        }
        if actions.window_minimize {
            if let Some(w) = &self.window {
                w.set_minimized(true);
            }
        }
        if actions.window_toggle_maximize {
            if self.is_fullscreen {
                self.set_fullscreen(false);
            } else if let Some(w) = &self.window {
                let next = !w.is_maximized();
                w.set_maximized(next);
                self.is_maximized = next;
                self.request_redraw();
            }
        }
        if actions.window_close {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            if self.config.minimize_to_tray_on_close && self.tray.is_some() {
                if self.view_mode == ViewMode::RemoteSession {
                    self.disconnect_viewer();
                }
                if let Some(w) = &self.window {
                    w.set_visible(false);
                }
            } else {
                let _ = self.proxy.send_event(AppEvent::RequestAppExit);
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                let _ = self.proxy.send_event(AppEvent::RequestAppExit);
            }
        }
        if actions.toggle_live_stats_overlay {
            self.config.show_live_stats_overlay = !self.config.show_live_stats_overlay;
            self.save_config(false);
        }
        if let Some(style) = actions.set_remote_hud_style {
            self.config.remote_hud_style = style.to_string();
            self.hud_expanded = true;
            self.hud_auto_collapse_at = None;
            self.save_config(false);
        }
        if actions.toggle_invert_scroll {
            self.config.invert_scroll = !self.config.invert_scroll;
            self.save_config(false);
            if let Some(handle) = &self.viewer_handle {
                handle.send_control(ControlMessage::UpdatePreference(
                    self.config.build_viewer_config().default_preference,
                ));
            }
        }
        if let Some(disp_id) = actions.select_display {
            self.active_display_id = disp_id;
            if let Some(handle) = &self.viewer_handle {
                handle.send_control(ControlMessage::SelectDisplay {
                    display_id: disp_id,
                });
            }
            self.set_toast(format!("已切换至远端显示器 #{disp_id}"), false);
        }
        if actions.toggle_clipboard_sync {
            self.config.enable_clipboard_sync = !self.config.enable_clipboard_sync;
            self.save_config(false);
            if let Some(handle) = &self.viewer_handle {
                handle.set_clipboard_sync(self.config.enable_clipboard_sync);
                handle.send_control(ControlMessage::UpdatePreference(
                    self.config.build_viewer_config().default_preference,
                ));
            }
        }
        if actions.toggle_audio {
            self.config.enable_audio = !self.config.enable_audio;
            self.save_config(false);
            if let Some(handle) = &self.viewer_handle {
                handle.set_audio_enabled(self.config.enable_audio);
                handle.send_control(ControlMessage::UpdatePreference(
                    self.config.build_viewer_config().default_preference,
                ));
            }
        }
        if actions.toggle_modifier_map {
            self.config.modifier_map = match self.config.modifier_map {
                ModifierMapMode::OfficeProductivity => ModifierMapMode::Native,
                ModifierMapMode::Native => ModifierMapMode::OfficeProductivity,
            };
            self.save_config(false);
            #[cfg(target_os = "windows")]
            if let Some(handle) = &self.viewer_handle {
                self.ll_hook = LowLevelKeyboardHook::install(
                    self.config.modifier_map,
                    handle.reliable_tx.clone(),
                )
                .ok();
                if let Some(hook) = &self.ll_hook {
                    hook.set_focused(self.window_focused);
                }
            }
        }
        if actions.check_update {
            self.trigger_update_check(true);
        }
        if actions.install_update {
            self.trigger_update_install();
        }
        if let Some(enable) = actions.toggle_launch_at_startup {
            match autostart::set_launch_at_startup(enable) {
                Ok(()) => {
                    self.config.launch_at_startup = enable;
                    self.save_config(false);
                    self.set_toast(
                        if enable {
                            "已开启开机自启动"
                        } else {
                            "已关闭开机自启动"
                        },
                        false,
                    );
                }
                Err(e) => self.set_toast(format!("设置开机自启失败：{e}"), true),
            }
        }
        if actions.refresh_local_fs {
            self.refresh_local_fs();
            self.request_redraw();
        }
        if let Some(pty_id) = actions.popout_terminal_id {
            self.open_popout_terminal_window(event_loop, pty_id);
        }
        if let Some(pty_id) = actions.dock_terminal_id {
            self.close_popout_for_pty(pty_id, true);
        }
        for cmd in actions.tunnel_cmds {
            if let Some(h) = &self.tunnel_handle {
                h.send(cmd);
            }
        }
        if actions.agent_sync_config {
            self.agent_hub.sync_app_config(&self.config);
        }
        if actions.agent_sync_gateway {
            self.sync_agent_gateway();
        }
        if actions.agent_discover_peers {
            self.trigger_agent_peer_discovery();
        }
        if let Some((target, prompt, file_path)) = actions.agent_dispatch_task {
            self.trigger_agent_task_dispatch(target, prompt, file_path);
        }
        if let Some(tid) = actions.agent_cancel_task {
            let _ = self.agent_hub.cancel_local_task(&tid);
            self.set_toast(format!("已取消本地任务 {tid}"), false);
        }

        #[cfg(target_os = "macos")]
        {
            if actions.refresh_mac_perms {
                self.mac_perms = aether_core::platform::macos::check_permissions();
                self.mac_perms_last_refresh = Instant::now();
            }
            if let Some(kind) = actions.request_mac_perm {
                if kind == 0 {
                    aether_core::platform::macos::request_screen_capture_permission();
                } else {
                    aether_core::platform::macos::request_accessibility_permission();
                }
            }
            if let Some(url) = actions.open_mac_privacy_url {
                let _ = std::process::Command::new("open").arg(url).spawn();
            }
        }
    }

    fn handle_daemon_ipc(
        &mut self,
        event_loop: &ActiveEventLoop,
        req: DaemonRequest,
    ) -> DaemonResponse {
        match req {
            DaemonRequest::Status => {
                let (host_running, relay_online, direct_addrs, active_peer) =
                    match &self.host_status {
                        HostStatus::Listening {
                            relay_online,
                            direct_addrs,
                        } => (true, *relay_online, direct_addrs.clone(), None),
                        HostStatus::Connected { peer_id, .. } => {
                            (true, true, Vec::new(), Some(peer_id.clone()))
                        }
                        HostStatus::Starting => (true, false, Vec::new(), None),
                        _ => (false, false, Vec::new(), None),
                    };
                DaemonResponse::Status(DaemonStatusInfo {
                    pid: std::process::id(),
                    mode: DaemonMode::Gui,
                    app_version: APP_VERSION.to_string(),
                    git_sha: GIT_SHA.to_string(),
                    device_name: self.config.effective_device_name(),
                    endpoint_id: self.local_endpoint_id.clone(),
                    host_running,
                    relay_online,
                    direct_addrs,
                    active_peer,
                    allowed_peers_count: self.config.allowed_peers.len(),
                    saved_hosts_count: self.config.saved_hosts.len(),
                })
            }
            DaemonRequest::FocusWindow => {
                if let Some(w) = &self.window {
                    w.set_visible(true);
                    w.set_minimized(false);
                    w.focus_window();
                }
                self.request_redraw();
                DaemonResponse::Ok("GUI window focused".into())
            }
            DaemonRequest::StartHost => {
                self.start_host();
                self.request_redraw();
                DaemonResponse::Ok("Host started".into())
            }
            DaemonRequest::StopHost => {
                self.stop_host();
                self.request_redraw();
                DaemonResponse::Ok("Host stopped".into())
            }
            DaemonRequest::RestartHost => {
                self.stop_host();
                self.start_host();
                self.request_redraw();
                DaemonResponse::Ok("Host restarted".into())
            }
            DaemonRequest::GetConfig => DaemonResponse::Config(Box::new(self.config.clone())),
            DaemonRequest::UpdateConfig(mut new_cfg) => {
                if new_cfg.relay_token.trim().is_empty()
                    && (!new_cfg.relay_url.trim().is_empty()
                        || new_cfg
                            .backup_relay_urls
                            .iter()
                            .any(|u| !u.trim().is_empty()))
                    && !self.config.relay_token.trim().is_empty()
                {
                    new_cfg.relay_token = self.config.relay_token.clone();
                }
                self.config = *new_cfg;
                self.save_config(false);
                self.sync_live_allowlist();
                if let Some(h) = &self.host_handle {
                    h.set_tunnel_capabilities(self.config.tunnel_capabilities);
                    h.set_allow_power_control(self.config.allow_power_control);
                }
                self.request_redraw();
                DaemonResponse::Ok("Config updated".into())
            }
            DaemonRequest::AddPeer { id, label } => {
                if self.config.add_allowed_peer(&id, &label) {
                    self.save_config(false);
                    self.sync_live_allowlist();
                    self.request_redraw();
                    DaemonResponse::Ok(format!("Peer added ({id})"))
                } else {
                    DaemonResponse::Error("invalid peer id".into())
                }
            }
            DaemonRequest::RemovePeer { id_or_label } => {
                if self.config.remove_allowed_peer(&id_or_label) {
                    self.save_config(false);
                    self.sync_live_allowlist();
                    self.request_redraw();
                    DaemonResponse::Ok(format!("Peer removed ({id_or_label})"))
                } else {
                    DaemonResponse::Error("peer not found".into())
                }
            }
            DaemonRequest::AddSavedHost {
                id,
                label,
                direct_addr,
            } => {
                self.config.upsert_saved_host(&id, &label, &direct_addr);
                self.save_config(false);
                self.request_redraw();
                DaemonResponse::Ok("Saved host added".into())
            }
            DaemonRequest::RemoveSavedHost { id_or_label } => {
                if self.config.remove_saved_host(&id_or_label) {
                    self.save_config(false);
                    self.request_redraw();
                    DaemonResponse::Ok("Saved host removed".into())
                } else {
                    DaemonResponse::Error("saved host not found".into())
                }
            }
            DaemonRequest::GetLogs => {
                DaemonResponse::Logs(self.host_logs.iter().cloned().collect())
            }
            DaemonRequest::Shutdown { reason } => {
                info!(%reason, "AetherDesk GUI received graceful shutdown over daemon.ipc");
                self.disconnect_viewer();
                self.disconnect_tunnel();
                self.stop_host();
                if let Some(ep) = self.shared_endpoint.take() {
                    self.rt_handle.block_on(ep.close());
                }
                event_loop.exit();
                DaemonResponse::Ok("shutting down".into())
            }
        }
    }
}

impl ApplicationHandler<AppEvent> for AetherDeskApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        event_loop.set_control_flow(ControlFlow::Wait);

        // Create the window initially hidden so `accesskit_winit::Adapter` attaches native
        // macOS NSAccessibility (AXTree) / Windows UIA before the window is first mapped.
        let mut attrs = desktop_window_attributes()
            .with_title(format!("AetherDesk v{APP_VERSION}"))
            .with_inner_size(LogicalSize::new(1200.0, 780.0))
            .with_min_inner_size(if NATIVE_WINDOW_CHROME {
                LogicalSize::new(860.0, 560.0)
            } else {
                LogicalSize::new(960.0, 640.0)
            })
            .with_visible(false);
        if let Some(icon) = load_winit_window_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if self.tray.is_none() {
            match tray::DesktopTray::create() {
                Ok(t) => self.tray = Some(t),
                Err(e) => warn!(error = %e, "failed creating system tray icon"),
            }
        }

        match event_loop.create_window(attrs) {
            Ok(win) => {
                let win = Arc::new(win);
                apply_rounded_window_corners(&win);
                let size = win.inner_size();
                self.window_size = (size.width.max(1), size.height.max(1));

                match self.rt_handle.block_on(WindowPresenter::new(
                    win.clone(),
                    size.width,
                    size.height,
                )) {
                    Ok(mut presenter) => {
                        presenter
                            .renderer
                            .set_scale_mode(DisplayScaleMode::from_str_key(
                                &self.config.display_scale_mode,
                            ));
                        let scale_factor = win.scale_factor() as f32;
                        let max_tex_side = presenter
                            .renderer
                            .device()
                            .limits()
                            .max_texture_dimension_2d
                            as usize;
                        let mut egui_state = egui_winit::State::new(
                            self.egui_ctx.clone(),
                            egui::ViewportId::ROOT,
                            win.as_ref(),
                            Some(scale_factor),
                            None,
                            Some(max_tex_side),
                        );
                        egui_state.init_accesskit(event_loop, win.as_ref(), self.proxy.clone());
                        if !self.start_minimized {
                            win.set_visible(true);
                        }
                        let egui_renderer = egui_wgpu::Renderer::new(
                            presenter.renderer.device(),
                            presenter.format(),
                            egui_wgpu::RendererOptions::default(),
                        );

                        info!(
                            adapter = %presenter.renderer.adapter_name(),
                            format = ?presenter.format(),
                            "AetherDesk wgpu + egui window initialized"
                        );
                        self.presenter = Some(presenter);
                        self.egui_state = Some(egui_state);
                        self.egui_renderer = Some(egui_renderer);
                        if let Some(os_theme) = win.theme() {
                            self.system_is_dark = os_theme == WinitTheme::Dark;
                        }
                        self.window = Some(win);
                        self.sync_theme();
                        self.request_redraw();
                    }
                    Err(e) => {
                        error!(error = %e, "failed to initialize wgpu WindowPresenter");
                        event_loop.exit();
                    }
                }
            }
            Err(e) => {
                error!(error = %e, "failed to create application window");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::AccessKit(ak_ev) => {
                if let Some(pop) = self.popout_terminals.get_mut(&ak_ev.window_id) {
                    match ak_ev.window_event {
                        egui_winit::accesskit_winit::WindowEvent::InitialTreeRequested => {
                            pop.egui_ctx.enable_accesskit();
                            pop.window.request_redraw();
                        }
                        egui_winit::accesskit_winit::WindowEvent::ActionRequested(req) => {
                            pop.egui_state.on_accesskit_action_request(req);
                            pop.window.request_redraw();
                        }
                        egui_winit::accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                            pop.egui_ctx.disable_accesskit();
                        }
                    }
                    return;
                }
                if self
                    .window
                    .as_ref()
                    .is_none_or(|window| window.id() != ak_ev.window_id)
                {
                    return;
                }
                match ak_ev.window_event {
                    egui_winit::accesskit_winit::WindowEvent::InitialTreeRequested => {
                        self.egui_ctx.enable_accesskit();
                        self.render_frame(event_loop);
                    }
                    egui_winit::accesskit_winit::WindowEvent::ActionRequested(req) => {
                        if let Some(st) = &mut self.egui_state {
                            st.on_accesskit_action_request(req);
                        }
                        self.request_redraw();
                    }
                    egui_winit::accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                        self.egui_ctx.disable_accesskit();
                    }
                }
            }
            AppEvent::DaemonIpcCommand(req, reply_tx) => {
                let resp = self.handle_daemon_ipc(event_loop, req);
                let _ = reply_tx.send(resp);
            }
            AppEvent::HostStateChanged(status) => {
                if matches!(status, HostStatus::Stopped | HostStatus::Error(_)) {
                    self.host_handle = None;
                }
                if let HostStatus::Connected {
                    ref peer_id,
                    ref client_name,
                    ref client_os,
                    ..
                } = status
                {
                    let os_label = match client_os.as_str() {
                        "MacOs" => "macOS",
                        "Ios" => "iOS",
                        other => other,
                    };
                    self.config
                        .record_host_connected(peer_id, client_name, Some(os_label));
                    self.save_config(false);
                    if self.host_connected_at.is_none() {
                        self.host_connected_at = Some(Instant::now());
                    }
                } else {
                    self.host_connected_at = None;
                }
                self.host_status = status;
                self.sync_safety_orb_window(event_loop);
                self.request_redraw();
            }
            AppEvent::PickedPrivacyWallpaper(path) => {
                self.import_privacy_wallpaper_file(&path);
                self.request_redraw();
            }
            AppEvent::PickedQrImage { for_peer, path } => {
                match aether_core::audit::decode_qr_from_image_file(&path) {
                    Ok(payload) => {
                        if for_peer {
                            self.fill_add_peer_from_text(&payload);
                        } else {
                            self.fill_add_device_from_text(&payload);
                        }
                    }
                    Err(e) => {
                        self.set_toast(format!("二维码识别失败：{e}"), true);
                    }
                }
                self.request_redraw();
            }
            AppEvent::HostLog(line) => {
                self.push_host_log(line);
                self.request_redraw();
            }
            AppEvent::HostOnlineProbeResult {
                id,
                online,
                rtt_ms,
                os,
                path_mode,
                privacy_active,
            } => {
                self.host_online_status.insert(
                    id,
                    HostOnlineState {
                        online,
                        rtt_ms,
                        os,
                        path_mode,
                        privacy_active,
                    },
                );
                self.request_redraw();
            }
            AppEvent::ViewerConnected(info) => {
                let was_reconnect = self.viewer_reconnect_attempt > 0;
                self.viewer_reconnect_gate.invalidate();
                let prev_disp = self.active_display_id;
                let primary_disp = info.displays.first().map(|d| d.display_id).unwrap_or(0);
                self.active_display_id =
                    if was_reconnect && info.displays.iter().any(|d| d.display_id == prev_disp) {
                        prev_disp
                    } else {
                        primary_disp
                    };
                if was_reconnect && self.active_display_id != primary_disp {
                    if let Some(handle) = &self.viewer_handle {
                        handle.send_control(ControlMessage::SelectDisplay {
                            display_id: self.active_display_id,
                        });
                    }
                }
                self.viewer_reconnect_attempt = 0;
                // Apply any per-host Viewer overrides saved locally on this controller (while
                // leaving un-overridden settings to honor the Host's own defaults!).
                let host_ov = self.config.host_overrides(&info.host_id);
                if let Some(ro) = host_ov.view_only {
                    self.viewer_read_only = ro;
                    if let Some(h) = &self.viewer_handle {
                        h.send_control(ControlMessage::SetInputMode {
                            relative_mouse: false,
                            view_only: ro,
                        });
                    }
                }
                if let Some(desired_priv) = host_ov.privacy_screen {
                    if let Some(h) = &self.viewer_handle {
                        h.send_control(ControlMessage::SetPrivacyScreen(
                            aether_core::protocol::control::PrivacyScreenConfig {
                                enabled: desired_priv,
                                mode: aether_core::protocol::control::PrivacyScreenMode::SolidBlack,
                                block_local_input: false,
                            },
                        ));
                    }
                }
                if let Some(q) = host_ov.quality_preset {
                    self.config.quality_preset = q;
                }
                if let Some(f) = host_ov.target_fps {
                    self.config.target_fps = f;
                }
                if host_ov.quality_preset.is_some() || host_ov.target_fps.is_some() {
                    if let Some(h) = &self.viewer_handle {
                        h.send_control(ControlMessage::UpdatePreference(
                            self.config.build_viewer_config().default_preference,
                        ));
                    }
                }
                self.viewer_reconnect_reason = None;
                let host_name = info.host_name.clone();
                if let Some((ref target_id, _, _)) = self.viewer_last_target {
                    self.config
                        .record_host_connected(target_id, &host_name, None);
                    self.save_config(false);
                }
                self.viewer_session_info = Some(info);
                if self.viewer_session_started_at.is_none() {
                    self.viewer_session_started_at = Some(Instant::now());
                }
                if self.config.match_viewer_resolution {
                    if let Some(handle) = &self.viewer_handle {
                        let scale = self
                            .window
                            .as_ref()
                            .map(|w| (w.scale_factor() * 1000.0) as u32)
                            .unwrap_or(1000);
                        handle.send_control(ControlMessage::ViewerViewportResize {
                            width: self.window_size.0,
                            height: self
                                .window_size
                                .1
                                .saturating_sub(self.remote_top_bar_inset_px())
                                .max(1),
                            scale_factor_milli: scale,
                        });
                    }
                }
                self.rebuild_remote_cursor_if_needed(event_loop);
                if self.should_show_remote_cursor() {
                    if let Some(w) = &self.window {
                        self.apply_remote_cursor_to_window(w);
                    }
                }
                if was_reconnect {
                    self.set_toast(format!("已自动重连到 {host_name}"), false);
                }
                self.update_window_title();
                self.request_redraw();
            }
            AppEvent::ViewerTelemetry(tel) => {
                self.telemetry_history.push(&tel);
                self.viewer_telemetry = Some(tel);
                self.update_window_title();
                self.request_redraw();
            }
            AppEvent::ViewerPrivacyState(st) => {
                self.remote_privacy_active = st.active;
                if let Some(err) = st.error {
                    self.set_toast(format!("远端防窥屏错误：{err}"), true);
                } else {
                    self.set_toast(
                        format!(
                            "远端防窥屏：{} ({})",
                            if st.active { "已开启" } else { "已关闭" },
                            st.mode_summary
                        ),
                        false,
                    );
                }
                self.request_redraw();
            }
            AppEvent::ViewerDisplaysUpdated(displays) => {
                if let Some(info) = &mut self.viewer_session_info {
                    info.displays = displays;
                }
                self.request_redraw();
            }
            AppEvent::ViewerHostNotice(level, message) => {
                if level == 0 && message.is_empty() {
                    self.viewer_host_notice = None;
                } else {
                    self.viewer_host_notice = Some((level, message));
                }
                self.request_redraw();
            }
            AppEvent::ViewerVideoFrameReady => {
                if let Some(frame) = self
                    .viewer_handle
                    .as_ref()
                    .and_then(|h| h.take_latest_frame())
                {
                    let prev_dims = self
                        .presenter
                        .as_ref()
                        .map(|p| p.renderer.video_dimensions());
                    if let Some(p) = &mut self.presenter {
                        if let Err(e) = p.renderer.upload_video_frame(&frame) {
                            warn!(error = %e, "failed uploading decoded frame to wgpu");
                        } else {
                            let new_dims = Some(p.renderer.video_dimensions());
                            let first_frame = !self.has_video_frame;
                            self.has_video_frame = true;
                            if first_frame
                                && !self.hud_user_interacted
                                && self.config.remote_hud_style == "floating"
                            {
                                self.hud_auto_collapse_at =
                                    Some(Instant::now() + Duration::from_secs(3));
                            }
                            if new_dims != prev_dims {
                                self.rebuild_remote_cursor_if_needed(event_loop);
                            }
                            self.request_redraw();
                        }
                    }
                }
            }
            AppEvent::ViewerStillRefinement(still) => {
                if let Some(p) = &mut self.presenter {
                    if let Err(e) = p.renderer.apply_still_refinement(&still) {
                        warn!(error = %e, "failed applying StillRefinementFrame");
                    } else {
                        self.request_redraw();
                    }
                }
            }
            AppEvent::ViewerCursorUpdate(cursor) => {
                self.remote_cursor_raw = Some(cursor);
                self.rebuild_remote_cursor_if_needed(event_loop);
                if self.should_show_remote_cursor() {
                    if let Some(w) = &self.window {
                        self.apply_remote_cursor_to_window(w);
                    }
                }
            }
            AppEvent::ViewerDisconnected(reason) => {
                let fatal_or_user = self.viewer_user_disconnected
                    || reason.contains("主动断开")
                    || reason.contains("取消")
                    || reason.contains("拒绝")
                    || reason.contains("白名单")
                    || self.viewer_last_target.is_none()
                    || self.view_mode != ViewMode::RemoteSession;
                if fatal_or_user {
                    let is_err = !reason.contains("主动断开") && !reason.contains("取消");
                    self.disconnect_viewer();
                    self.set_toast(reason, is_err);
                    self.request_redraw();
                } else {
                    self.schedule_viewer_reconnect(reason);
                }
            }
            AppEvent::ViewerReconnectTick(generation) => {
                if !self.viewer_reconnect_gate.accept(generation) {
                    return;
                }
                if self.viewer_user_disconnected
                    || self.view_mode != ViewMode::RemoteSession
                    || self.viewer_handle.is_some()
                    || self.viewer_last_target.is_none()
                {
                    return;
                }
                if let Some((id, label, direct)) = self.viewer_last_target.clone() {
                    if !self.connect_to_host_inner(id, label, direct, true) {
                        self.schedule_viewer_reconnect(
                            self.viewer_reconnect_reason
                                .clone()
                                .unwrap_or_else(|| "自动重连启动失败".to_string()),
                        );
                    }
                }
            }
            AppEvent::TunnelConnected(info) => {
                let was_reconnect = self.tunnel_reconnect_attempt > 0;
                self.tunnel_reconnect_gate.invalidate();
                self.tunnel_connecting = false;
                self.tunnel_reconnect_attempt = 0;
                let dev_name = info.info.device_name.clone();
                let os_label = format!("{:?}", info.info.os);
                if let Some((ref target_id, _, _)) = self.tunnel_last_target {
                    self.config
                        .record_host_connected(target_id, &dev_name, Some(&os_label));
                    self.save_config(false);
                }
                self.tunnel_info = Some(info);
                if let Some(handle) = &self.tunnel_handle {
                    if was_reconnect {
                        for saved in self.tunnel_saved_forwards.clone() {
                            handle.send(saved);
                        }
                    } else {
                        // Auto-start persistent port forward templates marked `auto_start`.
                        for tpl in self.config.saved_forwards.clone() {
                            if tpl.auto_start {
                                let rule_id = self.next_forward_rule_id;
                                self.next_forward_rule_id += 1;
                                self.active_forward_map.insert(tpl.id.clone(), rule_id);
                                let cmd = if tpl.is_reverse {
                                    let local_target =
                                        format!("{}:{}", tpl.local_bind, tpl.local_port)
                                            .parse()
                                            .unwrap_or_else(|_| {
                                                std::net::SocketAddr::from((
                                                    [127, 0, 0, 1],
                                                    tpl.local_port,
                                                ))
                                            });
                                    TunnelWorkspaceCmd::AddReverseForward {
                                        rule_id,
                                        remote_port: tpl.remote_port,
                                        local_target,
                                    }
                                } else {
                                    let listen_addr =
                                        format!("{}:{}", tpl.local_bind, tpl.local_port)
                                            .parse()
                                            .unwrap_or_else(|_| {
                                                std::net::SocketAddr::from((
                                                    [127, 0, 0, 1],
                                                    tpl.local_port,
                                                ))
                                            });
                                    TunnelWorkspaceCmd::AddLocalForward {
                                        rule_id,
                                        listen_addr,
                                        target_host: tpl.remote_host,
                                        target_port: tpl.remote_port,
                                    }
                                };
                                handle.send(cmd);
                            }
                        }
                    }
                }
                if was_reconnect {
                    self.set_toast(format!("无画面隧道已自动重连至 {dev_name}"), false);
                }
                self.update_window_title();
                self.request_redraw();
            }
            AppEvent::TunnelDisconnected(reason) => {
                let fatal_or_user = self.tunnel_user_disconnected
                    || reason.contains("主动断开")
                    || reason.contains("取消")
                    || reason.contains("拒绝")
                    || reason.contains("白名单")
                    || self.tunnel_last_target.is_none();
                self.tunnel_handle = None;
                self.tunnel_connecting = false;
                self.tunnel_info = None;
                self.tunnel_forwards.clear();
                self.active_forward_map.clear();
                self.socks5_active_addr = None;
                for s in &mut self.terminal_sessions {
                    s.active = false;
                    s.status_note = Some("隧道已断开".into());
                }
                self.exec_running = false;
                if fatal_or_user {
                    self.tunnel_reconnect_gate.invalidate();
                    self.tunnel_reconnect_attempt = 0;
                    self.tunnel_saved_forwards.clear();
                    self.tunnel_last_target = None;
                    let is_err = !reason.contains("主动断开");
                    self.close_shared_endpoint_if_idle();
                    self.set_toast(reason, is_err);
                } else {
                    self.schedule_tunnel_reconnect(reason);
                }
                self.update_window_title();
                self.request_redraw();
            }
            AppEvent::TunnelReconnectTick(generation) => {
                if !self.tunnel_reconnect_gate.accept(generation) {
                    return;
                }
                if self.tunnel_user_disconnected
                    || self.tunnel_handle.is_some()
                    || self.tunnel_last_target.is_none()
                {
                    return;
                }
                if let Some((id, label, direct)) = self.tunnel_last_target.clone() {
                    if !self.connect_tunnel_inner(id, label, direct, true) {
                        self.schedule_tunnel_reconnect("隧道自动重连启动失败".to_string());
                    }
                }
            }
            AppEvent::TunnelForwardAdded(entry) => {
                self.set_toast(format!("已启用：{}", entry.summary), false);
                self.tunnel_forwards.push(entry);
                self.request_redraw();
            }
            AppEvent::TunnelForwardRemoved(id) => {
                self.tunnel_forwards.retain(|e| e.id != id);
                self.active_forward_map.retain(|_, &mut v| v != id);
                self.request_redraw();
            }
            AppEvent::TunnelForwardError(err) => {
                self.set_toast(err, true);
                self.request_redraw();
            }
            AppEvent::TunnelSocks5State {
                active,
                bind_addr,
                error,
            } => {
                self.socks5_active_addr = if active { bind_addr.clone() } else { None };
                if let Some(err) = error {
                    self.set_toast(err, true);
                } else if let Some(addr) = bind_addr {
                    self.set_toast(format!("SOCKS5 动态代理已启动：{addr}"), false);
                } else {
                    self.set_toast("SOCKS5 动态代理已停止", false);
                }
                self.request_redraw();
            }
            AppEvent::TunnelExecChunk { is_stderr, text } => {
                if is_stderr && !self.exec_output.ends_with('\n') && !self.exec_output.is_empty() {
                    self.exec_output.push('\n');
                }
                append_capped(&mut self.exec_output, &text, 128 * 1024);
                self.request_redraw();
            }
            AppEvent::TunnelExecFinished { exit_code, error } => {
                self.exec_running = false;
                self.exec_last_exit = Some(exit_code);
                if let Some(err) = error {
                    append_capped(
                        &mut self.exec_output,
                        &format!("\n[error] {err}\n"),
                        128 * 1024,
                    );
                }
                self.request_redraw();
            }
            AppEvent::TunnelPtyStarted { pty_id } => {
                if let Some(sess) = self.terminal_sessions.iter_mut().find(|s| s.id == pty_id) {
                    sess.active = true;
                    sess.direct_focus = true;
                    sess.status_note = None;
                }
                self.request_redraw_for_pty(pty_id);
            }
            AppEvent::TunnelPtyRawBytes { pty_id, bytes } => {
                if let Some(sess) = self.terminal_sessions.iter_mut().find(|s| s.id == pty_id) {
                    sess.vt100.feed_bytes(&bytes);
                }
                self.request_redraw_for_pty(pty_id);
            }
            AppEvent::TunnelPtyExited { pty_id, message } => {
                if let Some(sess) = self.terminal_sessions.iter_mut().find(|s| s.id == pty_id) {
                    sess.active = false;
                    sess.status_note = Some(message.clone());
                    sess.vt100
                        .feed_bytes(format!("\r\n[{message}]\r\n").as_bytes());
                }
                self.request_redraw_for_pty(pty_id);
            }
            AppEvent::TunnelFsListed(listing) => {
                self.fs_current_path = listing.resolved_path;
                self.fs_parent_path = listing.parent_path;
                self.fs_entries = listing.entries;
                self.request_redraw();
            }
            AppEvent::TunnelFsOpResult { ok, message } => {
                self.set_toast(message, !ok);
                if ok {
                    if let Some(h) = &self.tunnel_handle {
                        h.send(TunnelWorkspaceCmd::FsList(self.fs_current_path.clone()));
                    }
                }
                self.request_redraw();
            }
            AppEvent::TunnelRemoteUpdateResult(res) => match res {
                Ok(msg) => {
                    self.set_toast(msg, false);
                    self.request_redraw();
                }
                Err(err) => {
                    self.set_toast(err, true);
                    self.request_redraw();
                }
            },
            AppEvent::TunnelFileProgress { label, done, total } => {
                self.file_progress = Some((label, done, total));
                self.request_redraw();
            }
            AppEvent::TunnelFileFinished { ok, message } => {
                self.file_progress = None;
                self.set_toast(message, !ok);
                self.refresh_local_fs();
                if ok {
                    if let Some(h) = &self.tunnel_handle {
                        h.send(TunnelWorkspaceCmd::FsList(self.fs_current_path.clone()));
                    }
                }
                self.request_redraw();
            }
            AppEvent::DesktopDropUploadResult { ok, message } => {
                self.set_toast(message, !ok);
                self.request_redraw();
            }
            AppEvent::UpdateCheckFinished(res) => {
                self.update_checking = false;
                match res {
                    Ok(info) => {
                        let had_prev = self.update_info.is_some();
                        if info.update_available {
                            self.set_toast(
                                format!(
                                    "发现新版本 v{}（当前 v{}），点击左下角即可一键更新",
                                    info.latest_version, info.current_version
                                ),
                                false,
                            );
                        } else if had_prev {
                            self.set_toast(
                                format!("当前已是最新版本 v{}", info.current_version),
                                false,
                            );
                        }
                        self.update_info = Some(*info);
                    }
                    Err(err) => {
                        if self.toast_queue.iter().any(|t| t.message.contains("检查")) {
                            self.set_toast(format!("检查更新失败：{err}"), true);
                        }
                    }
                }
                self.request_redraw();
            }
            AppEvent::UpdateInstallResult(res) => {
                self.update_installing = false;
                match res {
                    Ok(ver) => {
                        self.set_toast(format!("v{ver} 校验通过，正在自动替换并重启..."), false);
                        self.disconnect_viewer();
                        self.disconnect_tunnel();
                        self.stop_host();
                        if let Some(ep) = self.shared_endpoint.take() {
                            self.rt_handle.block_on(ep.close());
                        }
                        event_loop.exit();
                    }
                    Err(err) => {
                        self.set_toast(format!("更新失败：{err}"), true);
                    }
                }
                self.request_redraw();
            }
            AppEvent::AgentDiscoveryFinished(count) => {
                self.agent_discovering = false;
                self.set_toast(
                    format!("对端 Agent 发现完成，共发现 {count} 个远端 Agent"),
                    false,
                );
                self.request_redraw();
            }
            AppEvent::AgentTaskStreamDelta(delta) => {
                if !delta.is_empty() {
                    if !self.agent_dispatch_output.is_empty()
                        && !self.agent_dispatch_output.ends_with('\n')
                    {
                        self.agent_dispatch_output.push('\n');
                    }
                    self.agent_dispatch_output.push_str(&delta);
                }
                self.request_redraw();
            }
            AppEvent::AgentTaskFinished { ok, text } => {
                self.agent_dispatch_running = false;
                if !text.trim().is_empty() {
                    self.agent_dispatch_output = text;
                }
                self.set_toast(
                    if ok {
                        "A2A 任务已完成"
                    } else {
                        "A2A 任务执行失败"
                    },
                    !ok,
                );
                self.request_redraw();
            }
            AppEvent::RequestAppExit => {
                self.agent_gateway = None;
                self.disconnect_viewer();
                self.disconnect_tunnel();
                self.stop_host();
                if let Some(ep) = self.shared_endpoint.take() {
                    self.rt_handle.block_on(ep.close());
                }
                event_loop.exit();
            }
            AppEvent::TrayShowWindow => {
                if let Some(w) = &self.window {
                    w.set_visible(true);
                    w.set_minimized(false);
                    w.focus_window();
                }
                self.request_redraw();
            }
            AppEvent::TrayMenuAction(id) => {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                match id.as_str() {
                    tray::MENU_SHOW => {
                        if let Some(w) = &self.window {
                            w.set_visible(true);
                            w.set_minimized(false);
                            w.focus_window();
                        }
                        self.request_redraw();
                    }
                    tray::MENU_TOGGLE_HOST => {
                        if self.host_handle.is_some() {
                            self.stop_host();
                        } else {
                            self.start_host();
                        }
                        self.request_redraw();
                    }
                    tray::MENU_QUIT => {
                        self.agent_gateway = None;
                        self.disconnect_viewer();
                        self.disconnect_tunnel();
                        self.stop_host();
                        if let Some(ep) = self.shared_endpoint.take() {
                            self.rt_handle.block_on(ep.close());
                        }
                        event_loop.exit();
                    }
                    _ => {}
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                let _ = id;
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self
            .safety_orb
            .as_ref()
            .is_some_and(|o| o.window.id() == id)
        {
            self.handle_safety_orb_event(event_loop, event);
            return;
        }
        if self.popout_terminals.contains_key(&id) {
            self.handle_popout_terminal_event(event_loop, id, event);
            return;
        }
        if NATIVE_WINDOW_CHROME
            && matches!(
                event,
                WindowEvent::Resized(_) | WindowEvent::RedrawRequested
            )
        {
            if let Some(window) = &self.window {
                self.is_fullscreen = window.fullscreen().is_some();
            }
        }
        let mut egui_consumed = false;
        let mut egui_repaint = false;
        if let (Some(window), Some(egui_state)) = (&self.window, &mut self.egui_state) {
            let resp = egui_state.on_window_event(window, &event);
            egui_consumed = resp.consumed;
            egui_repaint = resp.repaint;
        }

        match &event {
            WindowEvent::HoveredFile(path) => {
                if (self.view_mode == ViewMode::RemoteSession && self.viewer_session_info.is_some())
                    || (self.view_mode == ViewMode::Dashboard
                        && self.active_tab == NavTab::Workspace)
                {
                    self.hovered_drop_file = Some(path.clone());
                    self.request_redraw();
                }
            }
            WindowEvent::HoveredFileCancelled => {
                if self.hovered_drop_file.take().is_some() {
                    self.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.hovered_drop_file = None;
                if self.view_mode == ViewMode::RemoteSession {
                    if let Some((host_id, _, direct_addr)) = self.viewer_last_target.clone() {
                        let fname = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        self.set_toast(format!("正在上传 {fname} 到远端桌面…"), false);
                        spawn_desktop_file_drop_upload(
                            &self.rt_handle,
                            DesktopDropUploadRequest {
                                secret_key: self.secret_key.clone(),
                                shared_endpoint: self.shared_endpoint.clone(),
                                cfg: self.config.clone(),
                                target_id_str: host_id,
                                direct_addr_str: direct_addr,
                                local_path: path.clone(),
                            },
                            self.proxy.clone(),
                        );
                    }
                } else if self.active_tab == NavTab::Workspace {
                    self.workspace_sub_tab = WorkspaceSubTab::FileManager;
                    if path.is_dir() {
                        self.local_fs_path = path.clone();
                        self.refresh_local_fs();
                        self.set_toast(format!("已打开本机目录：{}", path.display()), false);
                    } else if let Some(h) = &self.tunnel_handle {
                        if let Some(name) = path.file_name() {
                            let fname = name.to_string_lossy().to_string();
                            let remote_path = format!(
                                "{}/{}",
                                self.fs_current_path.trim_end_matches(['/', '\\']),
                                fname
                            );
                            h.send(TunnelWorkspaceCmd::PushFile {
                                local_path: path.clone(),
                                remote_path: remote_path.clone(),
                                overwrite: self.file_overwrite,
                            });
                            self.set_toast(
                                format!("正在上传 {fname} 到 {}", self.fs_current_path),
                                false,
                            );
                        }
                    } else {
                        self.file_local_path = path.to_string_lossy().to_string();
                        self.set_toast("请先连接设备后再拖入上传文件", true);
                    }
                }
                self.request_redraw();
            }
            _ => {}
        }

        match event {
            WindowEvent::CloseRequested => {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                if self.config.minimize_to_tray_on_close && self.tray.is_some() {
                    if self.view_mode == ViewMode::RemoteSession {
                        self.disconnect_viewer();
                    }
                    if let Some(w) = &self.window {
                        w.set_visible(false);
                    }
                    return;
                }
                self.disconnect_viewer();
                self.disconnect_tunnel();
                self.stop_host();
                if let Some(ep) = self.shared_endpoint.take() {
                    self.rt_handle.block_on(ep.close());
                }
                event_loop.exit();
                return;
            }
            WindowEvent::Resized(new_size) => {
                self.window_size = (new_size.width.max(1), new_size.height.max(1));
                if let Some(w) = &self.window {
                    self.is_maximized = w.is_maximized();
                }
                if let Some(p) = &mut self.presenter {
                    p.resize(new_size.width, new_size.height);
                }
                if self.view_mode == ViewMode::RemoteSession
                    && self.config.match_viewer_resolution
                    && self.last_viewport_resize_sent.elapsed() >= Duration::from_millis(450)
                {
                    if let Some(handle) = &self.viewer_handle {
                        self.last_viewport_resize_sent = Instant::now();
                        let scale = self
                            .window
                            .as_ref()
                            .map(|w| (w.scale_factor() * 1000.0) as u32)
                            .unwrap_or(1000);
                        handle.send_control(ControlMessage::ViewerViewportResize {
                            width: self.window_size.0,
                            height: self
                                .window_size
                                .1
                                .saturating_sub(self.remote_top_bar_inset_px())
                                .max(1),
                            scale_factor_milli: scale,
                        });
                    }
                }
                self.rebuild_remote_cursor_if_needed(event_loop);
                if self.should_show_remote_cursor() {
                    if let Some(w) = &self.window {
                        self.apply_remote_cursor_to_window(w);
                    }
                }
                self.request_redraw();
                return;
            }
            WindowEvent::ThemeChanged(theme) => {
                self.system_is_dark = theme == WinitTheme::Dark;
                self.sync_theme();
                return;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.rebuild_remote_cursor_if_needed(event_loop);
                if self.should_show_remote_cursor() {
                    if let Some(w) = &self.window {
                        self.apply_remote_cursor_to_window(w);
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.cursor_in_video {
                    self.cursor_in_video = false;
                    if let Some(w) = &self.window {
                        w.set_cursor_visible(true);
                        w.set_cursor(Cursor::Icon(CursorIcon::Default));
                    }
                }
            }
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                #[cfg(target_os = "macos")]
                if focused
                    && !self.mac_perms.all_granted()
                    && self.mac_perms_last_refresh.elapsed() >= Duration::from_secs(2)
                {
                    self.mac_perms = aether_core::platform::macos::check_permissions();
                    self.mac_perms_last_refresh = Instant::now();
                    self.request_redraw();
                }
                #[cfg(target_os = "windows")]
                if let Some(hook) = &self.ll_hook {
                    hook.set_focused(focused);
                }
                if !focused {
                    if let Some(handle) = &self.viewer_handle {
                        for ev in self.held_keys.drain_release_events() {
                            let _ = handle.reliable_tx.send(ev);
                        }
                    }
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.local_modifiers = mods.state();
            }
            WindowEvent::RedrawRequested => {
                self.render_frame(event_loop);
                return;
            }
            _ => {}
        }

        // Local Remote-Session power hotkeys (work even in read-only mode, intercepted before
        // forwarding to remote Host so keys never stick remotely).
        if self.view_mode == ViewMode::RemoteSession && self.viewer_session_info.is_some() {
            if let WindowEvent::KeyboardInput { event: ke, .. } = &event {
                if ke.state == ElementState::Pressed && !ke.repeat {
                    if let PhysicalKey::Code(code) = ke.physical_key {
                        let cas = self.local_modifiers.control_key()
                            && self.local_modifiers.alt_key()
                            && self.local_modifiers.shift_key();
                        let handled = match code {
                            KeyCode::F11 => {
                                self.set_fullscreen(!self.is_fullscreen);
                                true
                            }
                            KeyCode::KeyP if cas => {
                                self.toggle_remote_privacy_action();
                                true
                            }
                            KeyCode::KeyS if cas => {
                                self.save_remote_screenshot();
                                true
                            }
                            KeyCode::KeyH if cas => {
                                self.hud_expanded = !self.hud_expanded;
                                self.hud_user_interacted = true;
                                self.hud_auto_collapse_at = None;
                                if !self.hud_expanded {
                                    self.control_center_open = false;
                                }
                                true
                            }
                            KeyCode::KeyR if cas => {
                                self.toggle_view_only_action();
                                true
                            }
                            _ => false,
                        };
                        if handled {
                            if let Some(h) = &self.viewer_handle {
                                for ev in self.held_keys.drain_release_events() {
                                    let _ = h.reliable_tx.send(ev);
                                }
                            }
                            self.request_redraw();
                            return;
                        }
                    }
                }
            }
        }

        let prev_cursor_px = self.last_cursor_px;
        if let WindowEvent::CursorMoved { position, .. } = &event {
            self.last_cursor_px = (position.x, position.y);
            if let Some(dir) = self.hit_test_resize_direction(position.x, position.y) {
                self.cursor_in_video = false;
                self.resize_cursor_active = true;
                if let Some(w) = &self.window {
                    let icon = match dir {
                        ResizeDirection::North | ResizeDirection::South => CursorIcon::NsResize,
                        ResizeDirection::East | ResizeDirection::West => CursorIcon::EwResize,
                        ResizeDirection::NorthWest | ResizeDirection::SouthEast => {
                            CursorIcon::NwseResize
                        }
                        ResizeDirection::NorthEast | ResizeDirection::SouthWest => {
                            CursorIcon::NeswResize
                        }
                    };
                    w.set_cursor_visible(true);
                    w.set_cursor(Cursor::Icon(icon));
                }
                return;
            } else if self.resize_cursor_active {
                self.resize_cursor_active = false;
                if let Some(w) = &self.window {
                    w.set_cursor(Cursor::Icon(CursorIcon::Default));
                }
            }
            let egui_pointer = self.egui_ctx.egui_wants_pointer_input();
            let now_in_video = self.view_mode == ViewMode::RemoteSession
                && self.viewer_session_info.is_some()
                && !egui_consumed
                && !egui_pointer
                && self.is_point_in_video(position.x, position.y);
            if now_in_video != self.cursor_in_video {
                self.cursor_in_video = now_in_video;
                if let Some(w) = &self.window {
                    if now_in_video {
                        self.apply_remote_cursor_to_window(w);
                    } else {
                        w.set_cursor_visible(true);
                        w.set_cursor(Cursor::Icon(CursorIcon::Default));
                    }
                }
            }
        }
        if let WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
            ..
        } = &event
        {
            if let Some(dir) =
                self.hit_test_resize_direction(self.last_cursor_px.0, self.last_cursor_px.1)
            {
                if let Some(w) = &self.window {
                    let _ = w.drag_resize_window(dir);
                }
                return;
            }
        }

        if self.view_mode == ViewMode::RemoteSession
            && self.viewer_session_info.is_some()
            && !egui_consumed
            && !self.viewer_read_only
        {
            if let Some(handle) = &self.viewer_handle {
                let egui_pointer = self.egui_ctx.egui_wants_pointer_input();
                let egui_kb = self.egui_ctx.egui_wants_keyboard_input();
                let top_inset = self.remote_top_bar_inset_px() as f64;
                match &event {
                    WindowEvent::CursorMoved { position, .. }
                        if !egui_pointer && position.y >= top_inset =>
                    {
                        let dx = (position.x - prev_cursor_px.0).clamp(-32767.0, 32767.0) as i16;
                        let dy = (position.y - prev_cursor_px.1).clamp(-32767.0, 32767.0) as i16;
                        let point = self.normalized_remote_cursor(position.x, position.y);
                        let _ = handle.pointer_tx.send(PointerMoveDatagram {
                            point,
                            relative_dx: dx,
                            relative_dy: dy,
                        });
                    }
                    WindowEvent::MouseInput { state, button, .. }
                        if !egui_pointer && self.last_cursor_px.1 >= top_inset =>
                    {
                        if let Some(btn) = map_winit_mouse_button(*button) {
                            let point = self.normalized_remote_cursor(
                                self.last_cursor_px.0,
                                self.last_cursor_px.1,
                            );
                            let ks = match state {
                                ElementState::Pressed => KeyState::Pressed,
                                ElementState::Released => KeyState::Released,
                            };
                            let _ = handle.reliable_tx.send(ReliableInputEvent::MouseButton {
                                point,
                                button: btn,
                                state: ks,
                            });
                        }
                    }
                    WindowEvent::MouseWheel { delta, .. }
                        if !egui_pointer && self.last_cursor_px.1 >= top_inset =>
                    {
                        let (raw_dx, raw_dy, pixel_precise) = match delta {
                            MouseScrollDelta::LineDelta(x, y) => (*x, *y, false),
                            MouseScrollDelta::PixelDelta(pos) => (pos.x as f32, pos.y as f32, true),
                        };
                        let (delta_x, delta_y) =
                            adjust_scroll_delta(raw_dx, raw_dy, self.config.invert_scroll);
                        let point = self
                            .normalized_remote_cursor(self.last_cursor_px.0, self.last_cursor_px.1);
                        let _ = handle.reliable_tx.send(ReliableInputEvent::MouseWheel {
                            point,
                            delta_x,
                            delta_y,
                            pixel_precise,
                        });
                    }
                    WindowEvent::KeyboardInput { event: ke, .. } if !egui_kb => {
                        if let PhysicalKey::Code(code) = ke.physical_key {
                            if code == KeyCode::F11 && ke.state == ElementState::Pressed {
                                self.set_fullscreen(!self.is_fullscreen);
                            } else if let Some(raw_hid) = winit_keycode_to_hid(code) {
                                let hid = translate_modifier_hid(raw_hid, self.config.modifier_map);
                                let ks = match ke.state {
                                    ElementState::Pressed => KeyState::Pressed,
                                    ElementState::Released => KeyState::Released,
                                };
                                self.held_keys.record(hid, ks);
                                let _ = handle.reliable_tx.send(ReliableInputEvent::Key {
                                    hid_usage: hid,
                                    state: ks,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if egui_repaint {
            self.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Pure event-driven idle power optimization (~0% CPU when idle): only schedule a wakeup
        // deadline when an ephemeral toast or one-time assist code expiration is active.
        let now = Instant::now();
        let mut next_wake: Option<Instant> = None;
        let before_toasts = self.toast_queue.len();
        self.toast_queue.retain(|t| now < t.expires_at);
        if self.toast_queue.len() != before_toasts {
            self.request_redraw();
        }
        if let Some(min_exp) = self.toast_queue.iter().map(|t| t.expires_at).min() {
            next_wake = Some(min_exp);
        }
        if let Some(collapse_at) = self.hud_auto_collapse_at {
            if self.view_mode == ViewMode::RemoteSession
                && self.has_video_frame
                && !self.hud_user_interacted
                && !self.control_center_open
                && self.config.remote_hud_style == "floating"
            {
                if now >= collapse_at {
                    self.hud_expanded = false;
                    self.hud_auto_collapse_at = None;
                    self.request_redraw();
                } else {
                    next_wake = Some(next_wake.map_or(collapse_at, |cur| cur.min(collapse_at)));
                }
            } else {
                self.hud_auto_collapse_at = None;
            }
        }
        if let Some(orb) = self.safety_orb.as_mut() {
            let is_connected = matches!(self.host_status, HostStatus::Connected { .. });
            let privacy_active = self
                .host_handle
                .as_ref()
                .map(|h| h.is_privacy_active())
                .unwrap_or_else(|| self.privacy_controller.is_active());
            orb.tick_auto_half_hide();
            if privacy_active {
                orb.ensure_topmost_above_curtain();
            }
            if is_connected && orb.expanded {
                orb.window.request_redraw();
            }
            if let Some(orb_dl) = orb.next_wake_deadline(is_connected, privacy_active) {
                next_wake = Some(next_wake.map_or(orb_dl, |cur| cur.min(orb_dl)));
            }
        }
        if let Some(dl) = next_wake {
            event_loop.set_control_flow(ControlFlow::WaitUntil(dl));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

#[derive(Default)]
pub(crate) struct UiActions {
    pub copy_text: Option<(String, String)>,
    pub set_theme_mode: Option<ThemePreference>,
    pub save_config: bool,
    pub start_host: bool,
    pub stop_host: bool,
    pub restart_host: bool,
    pub update_host_tunnel_caps: bool,
    pub update_host_power_policy: bool,
    pub update_host_peer_perms: bool,
    pub update_host_privacy_settings: bool,
    pub pick_privacy_wallpaper: bool,
    pub pick_qr_image_for_device: bool,
    pub pick_qr_image_for_peer: bool,
    pub paste_share_link_for_device: bool,
    pub paste_share_link_for_peer: bool,
    pub toggle_safety_orb_preview: Option<bool>,
    pub sync_safety_orb: bool,
    pub toggle_local_privacy_preview: Option<bool>,
    pub toggle_remote_privacy: bool,
    pub send_system_shortcut: Option<SystemShortcut>,
    pub send_remote_power: Option<RemotePowerAction>,
    pub send_device_power_action: Option<(String, String, String, RemotePowerAction)>,
    pub capture_screenshot: bool,
    pub toggle_view_only: bool,
    pub set_live_quality: Option<QualityPreset>,
    pub set_live_fps: Option<u32>,
    pub set_scale_mode: Option<DisplayScaleMode>,
    pub probe_saved_hosts: bool,
    pub send_wol_mac: Option<String>,
    pub export_diagnostics: bool,
    pub install_bg_service: bool,
    pub uninstall_bg_service: bool,
    pub connect_host: Option<(String, String, String)>,
    pub connect_tunnel: Option<(String, String, String)>,
    pub disconnect_tunnel: bool,
    pub disconnect_viewer: bool,
    pub reconnect_viewer_now: bool,
    pub toggle_fullscreen: bool,
    pub window_drag: bool,
    pub window_minimize: bool,
    pub window_toggle_maximize: bool,
    pub window_close: bool,
    pub toggle_live_stats_overlay: bool,
    pub set_remote_hud_style: Option<&'static str>,
    pub toggle_invert_scroll: bool,
    pub toggle_modifier_map: bool,
    pub toggle_clipboard_sync: bool,
    pub toggle_audio: bool,
    pub select_display: Option<u32>,
    pub check_update: bool,
    pub install_update: bool,
    pub toggle_launch_at_startup: Option<bool>,
    pub popout_terminal_id: Option<u64>,
    pub dock_terminal_id: Option<u64>,
    pub refresh_local_fs: bool,
    pub tunnel_cmds: Vec<TunnelWorkspaceCmd>,
    pub agent_sync_config: bool,
    pub agent_sync_gateway: bool,
    pub agent_discover_peers: bool,
    pub agent_dispatch_task: Option<(String, String, String)>,
    pub agent_cancel_task: Option<String>,
    #[cfg(target_os = "macos")]
    pub refresh_mac_perms: bool,
    #[cfg(target_os = "macos")]
    pub request_mac_perm: Option<u8>,
    #[cfg(target_os = "macos")]
    pub open_mac_privacy_url: Option<&'static str>,
}

fn extract_a2a_stream_delta(raw_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    let res = val.get("result")?;
    if res.get("kind").and_then(|k| k.as_str()) != Some("status-update") {
        return None;
    }
    if res.get("final").and_then(|f| f.as_bool()).unwrap_or(false) {
        return None;
    }
    extract_a2a_text(raw_json)
}

fn extract_a2a_text(raw_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    if let Some(err) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
    {
        return Some(format!("Error: {err}"));
    }
    let res = val.get("result")?;
    let parts = res
        .get("status")
        .and_then(|s| s.get("message"))
        .and_then(|m| m.get("parts"))
        .and_then(|p| p.as_array())?;
    let mut out = String::new();
    for p in parts {
        if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
            out.push_str(t);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn append_capped(buf: &mut String, chunk: &str, max_bytes: usize) {
    buf.push_str(chunk);
    if buf.len() > max_bytes {
        let mut cut = buf.len() - max_bytes;
        while !buf.is_char_boundary(cut) && cut < buf.len() {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

fn apply_rounded_window_corners(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "dwmapi")]
        extern "system" {
            fn DwmSetWindowAttribute(
                hwnd: isize,
                dw_attribute: u32,
                pv_attribute: *const u32,
                cb_attribute: u32,
            ) -> i32;
        }
        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                let hwnd = win32.hwnd.get();
                // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2 (smooth Windows 11 rounded corners + shadow)
                let pref: u32 = 2;
                let _ = unsafe { DwmSetWindowAttribute(hwnd, 33, &pref, 4) };
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

fn default_screenshots_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Pictures").join("AetherDesk");
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Pictures").join("AetherDesk");
    }
    AppConfig::config_dir().join("screenshots")
}

fn default_local_fs_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let desktop = PathBuf::from(&profile).join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
        return PathBuf::from(profile);
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(home) = std::env::var_os("HOME") {
        let desktop = PathBuf::from(&home).join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
        return PathBuf::from(home);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[derive(Debug, Clone, Copy)]
enum PickerTarget {
    PrivacyWallpaper,
    QrDevice,
    QrPeer,
}

fn spawn_native_file_picker(
    proxy: EventLoopProxy<AppEvent>,
    title: &'static str,
    win_filter: &'static str,
    target: PickerTarget,
) {
    std::thread::spawn(move || {
        #[cfg(target_os = "windows")]
        let picked: Option<PathBuf> = {
            let ps_title = title.replace('\'', "''");
            let ps_filter = win_filter.replace('\'', "''");
            let script = format!(
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                 Add-Type -AssemblyName System.Windows.Forms; \
                 $d = New-Object System.Windows.Forms.OpenFileDialog; \
                 $d.Title = '{ps_title}'; \
                 $d.Filter = '{ps_filter}'; \
                 $d.Multiselect = $false; \
                 if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.FileName }}"
            );
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("powershell")
                .args(["-NoProfile", "-STA", "-Command", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .ok()
                .and_then(|out| {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if s.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(s))
                    }
                })
        };
        #[cfg(target_os = "macos")]
        let picked: Option<PathBuf> = {
            let _ = win_filter;
            let script = format!(
                "POSIX path of (choose file with prompt \"{}\")",
                title.replace('"', "\\\"")
            );
            std::process::Command::new("osascript")
                .args(["-e", &script])
                .output()
                .ok()
                .and_then(|out| {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if s.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(s))
                    }
                })
        };
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let picked: Option<PathBuf> = {
            let _ = (title, win_filter);
            None
        };

        if let Some(path) = picked {
            let ev = match target {
                PickerTarget::PrivacyWallpaper => AppEvent::PickedPrivacyWallpaper(path),
                PickerTarget::QrDevice => AppEvent::PickedQrImage {
                    for_peer: false,
                    path,
                },
                PickerTarget::QrPeer => AppEvent::PickedQrImage {
                    for_peer: true,
                    path,
                },
            };
            let _ = proxy.send_event(ev);
        }
    });
}

fn read_system_clipboard_text() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-Clipboard -Raw",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("pbpaste").output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

fn load_winit_window_icon() -> Option<winit::window::Icon> {
    const LOGO_PNG: &[u8] = include_bytes!("../assets/aether-logo-256.png");
    let img = image::load_from_memory(LOGO_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

impl AetherDeskApp {
    pub(crate) fn import_privacy_wallpaper_file(&mut self, src: &Path) {
        let dir = AppConfig::config_dir().join("wallpapers");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.set_toast(format!("创建壁纸目录失败：{e}"), true);
            return;
        }
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let fname = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("wallpaper.png");
        let dest = dir.join(format!("privacy_{fname}"));
        if let Err(e) = std::fs::copy(src, &dest) {
            self.set_toast(format!("导入壁纸文件失败：{e}"), true);
            return;
        }
        // Validate decoding immediately so user gets instant feedback (also supports video->frame!)
        if let Err(e) = aether_core::platform::privacy::encode_image_file_to_privacy_qoi(&dest) {
            self.set_toast(format!("壁纸不可用：{e}"), true);
            return;
        }
        self.config.privacy_screensaver.mode = "image".to_string();
        self.config.privacy_screensaver.image_path = dest.to_string_lossy().into_owned();
        self.save_config(false);
        if let Some(h) = &self.host_handle {
            h.update_privacy_settings(&self.config.privacy_screensaver);
        } else if self.privacy_controller.is_active() {
            let cfg = self.config.privacy_screensaver.to_privacy_config(true);
            let _ = self.privacy_controller.apply(cfg);
        }
        let kind = if matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "webm" | "avi") {
            "视频壁纸"
        } else {
            "图片壁纸"
        };
        self.set_toast(format!("已导入防窥{kind}：{fname}（多屏独立展示）"), false);
    }

    pub(crate) fn fill_add_device_from_text(&mut self, text: &str) {
        let trimmed = text.trim();
        if let Ok(inv) = aether_core::audit::PairInvite::parse_uri(trimmed) {
            self.connect_host_id = trimmed.to_string();
            if !inv.device_name.is_empty() {
                self.connect_host_label = inv.device_name.clone();
            }
            if !inv.direct_addr.is_empty() {
                self.connect_direct_addr = inv.direct_addr.clone();
            }
            self.show_add_device_drawer = true;
            let disp = if inv.device_name.is_empty() {
                aether_core::app_config::short_id(&inv.endpoint_id)
            } else {
                inv.device_name
            };
            self.set_toast(
                format!("已识别共享链接：{disp}，点击「确认添加」即可"),
                false,
            );
        } else {
            self.connect_host_id = trimmed.to_string();
            self.show_add_device_drawer = true;
            self.set_toast("已填入剪贴板内容，请核对后点击「确认添加」", false);
        }
    }

    pub(crate) fn fill_add_peer_from_text(&mut self, text: &str) {
        let trimmed = text.trim();
        if let Ok(inv) = aether_core::audit::PairInvite::parse_uri(trimmed) {
            self.new_peer_id = inv.endpoint_id;
            if !inv.device_name.is_empty() {
                self.new_peer_label = inv.device_name;
            }
            self.show_add_peer_drawer = true;
            self.set_toast(
                "已从共享链接/二维码识别对方身份，点击「确认授权」即可",
                false,
            );
        } else {
            self.new_peer_id = trimmed.to_string();
            self.show_add_peer_drawer = true;
            self.set_toast("已填入对方设备 ID，请点击「确认授权」", false);
        }
    }

    pub(crate) fn sync_safety_orb_window(&mut self, event_loop: &ActiveEventLoop) {
        let is_connected = matches!(self.host_status, HostStatus::Connected { .. });
        let should_show =
            (self.config.show_host_floating_orb && is_connected) || self.preview_safety_orb;

        if !should_show {
            if self.safety_orb.take().is_some() {
                aether_core::platform::privacy::set_local_safety_orb_rect(None);
            }
            return;
        }
        if self.safety_orb.is_none() {
            if let Some(presenter) = &self.presenter {
                let pref = ThemePreference::from_str_key(&self.config.theme_mode);
                let dark = pref.resolve_dark(self.system_is_dark);
                // Place on the same monitor as main window so multi-monitor preference is respected!
                let mon_hint = self.window.as_ref().and_then(|w| w.current_monitor());
                match safety_orb::HostSafetyOrbWindow::create(
                    event_loop,
                    presenter,
                    dark,
                    mon_hint.as_ref(),
                ) {
                    Ok(orb) => {
                        self.safety_orb = Some(orb);
                    }
                    Err(e) => {
                        warn!(error = %e, "failed creating Host Safety Floating Orb window");
                    }
                }
            }
        } else if let Some(orb) = &self.safety_orb {
            orb.window.request_redraw();
        }
    }

    fn current_host_orb_snapshot(&self) -> safety_orb::HostOrbSnapshot {
        match &self.host_status {
            HostStatus::Connected {
                peer_id,
                client_name,
                client_os,
                path_mode,
                ..
            } => {
                let perms = self
                    .config
                    .allowed_peers
                    .iter()
                    .find(|p| p.id.eq_ignore_ascii_case(peer_id))
                    .map(|p| p.permissions)
                    .unwrap_or_default();
                let input_live = self
                    .host_handle
                    .as_ref()
                    .map(|h| h.is_active_input_allowed())
                    .unwrap_or(perms.input_control);
                let privacy_live = self
                    .host_handle
                    .as_ref()
                    .map(|h| h.is_privacy_active())
                    .unwrap_or_else(|| self.privacy_controller.is_active());
                let os_label = match client_os.as_str() {
                    "MacOs" => "macOS",
                    "Ios" => "iOS",
                    other => other,
                };
                safety_orb::HostOrbSnapshot {
                    peer_id: peer_id.clone(),
                    peer_name: client_name.clone(),
                    peer_os: os_label.to_string(),
                    path_mode: *path_mode,
                    connected_secs: self
                        .host_connected_at
                        .map(|t| t.elapsed().as_secs())
                        .unwrap_or(0),
                    input_allowed: input_live,
                    clipboard_allowed: perms.clipboard,
                    file_allowed: perms.file_transfer,
                    terminal_allowed: perms.remote_terminal,
                    privacy_active: privacy_live,
                    is_preview: false,
                }
            }
            _ => safety_orb::HostOrbSnapshot {
                peer_id: String::new(),
                peer_name: "预览模式（当前无远端连接）".to_string(),
                peer_os: "仅本机可点".to_string(),
                path_mode: PathMode::DirectP2p,
                connected_secs: 0,
                input_allowed: true,
                clipboard_allowed: true,
                file_allowed: true,
                terminal_allowed: true,
                privacy_active: self.privacy_controller.is_active(),
                is_preview: true,
            },
        }
    }

    fn handle_safety_orb_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
        let Some(mut orb) = self.safety_orb.take() else {
            return;
        };
        let mut keep = true;
        let mut orb_actions = safety_orb::HostOrbActions::default();

        match event {
            WindowEvent::CloseRequested => {
                keep = false;
                self.preview_safety_orb = false;
            }
            WindowEvent::RedrawRequested => {
                if let Some(presenter) = &self.presenter {
                    let snap = self.current_host_orb_snapshot();
                    orb_actions = orb.render(presenter, &self.palette, &snap);
                }
            }
            other => {
                orb.handle_window_event(&other);
            }
        }

        if keep {
            self.safety_orb = Some(orb);
        }

        // Apply Host Safety Orb actions (local-only override!)
        if orb_actions.force_disconnect {
            if let Some(h) = &self.host_handle {
                h.disconnect_active_peer();
            }
            self.privacy_controller.disable();
            self.preview_safety_orb = false;
            self.set_toast("已强制断开远端控制连接", false);
            self.sync_safety_orb_window(event_loop);
        }
        if orb_actions.close_preview {
            self.preview_safety_orb = false;
            self.sync_safety_orb_window(event_loop);
        }
        if orb_actions.disable_privacy {
            if let Some(h) = &self.host_handle {
                h.disable_privacy();
            }
            self.privacy_controller.disable();
            self.set_toast("已紧急解除防窥屏保护", false);
        }
        if let Some(allowed) = orb_actions.set_input_allowed {
            if let Some(h) = &self.host_handle {
                h.set_active_input_allowed(allowed);
            }
            if let HostStatus::Connected { ref peer_id, .. } = self.host_status {
                if let Some(p) = self
                    .config
                    .allowed_peers
                    .iter_mut()
                    .find(|p| p.id.eq_ignore_ascii_case(peer_id))
                {
                    p.permissions.input_control = allowed;
                }
                if let Some(h) = &self.host_handle {
                    h.set_peer_permissions(&self.config.allowed_peers);
                }
                self.save_config(false);
            }
            self.set_toast(
                if allowed {
                    "已允许远端操作键鼠"
                } else {
                    "已暂停远端键鼠操作（仅观看）"
                },
                false,
            );
        }
        if let Some(allowed) = orb_actions.set_clipboard_allowed {
            if let HostStatus::Connected { ref peer_id, .. } = self.host_status {
                if let Some(p) = self
                    .config
                    .allowed_peers
                    .iter_mut()
                    .find(|p| p.id.eq_ignore_ascii_case(peer_id))
                {
                    p.permissions.clipboard = allowed;
                }
                if let Some(h) = &self.host_handle {
                    h.set_peer_permissions(&self.config.allowed_peers);
                }
                self.save_config(false);
            }
        }
        if let Some(allowed) = orb_actions.set_file_allowed {
            if let HostStatus::Connected { ref peer_id, .. } = self.host_status {
                if let Some(p) = self
                    .config
                    .allowed_peers
                    .iter_mut()
                    .find(|p| p.id.eq_ignore_ascii_case(peer_id))
                {
                    p.permissions.file_transfer = allowed;
                }
                if let Some(h) = &self.host_handle {
                    h.set_peer_permissions(&self.config.allowed_peers);
                }
                self.save_config(false);
            }
        }
        if let Some(allowed) = orb_actions.set_terminal_allowed {
            if let HostStatus::Connected { ref peer_id, .. } = self.host_status {
                if let Some(p) = self
                    .config
                    .allowed_peers
                    .iter_mut()
                    .find(|p| p.id.eq_ignore_ascii_case(peer_id))
                {
                    p.permissions.remote_terminal = allowed;
                }
                if let Some(h) = &self.host_handle {
                    h.set_peer_permissions(&self.config.allowed_peers);
                }
                self.save_config(false);
            }
        }
        if orb_actions.show_main_window {
            if let Some(w) = &self.window {
                w.set_visible(true);
                w.focus_window();
            }
        }
        if orb_actions.disable_orb_in_settings {
            self.config.show_host_floating_orb = false;
            self.preview_safety_orb = false;
            self.save_config(false);
            self.sync_safety_orb_window(event_loop);
            self.set_toast(
                "已关闭被控安全浮窗（可在 设置 → 被控端与服务 重新开启）",
                false,
            );
        }
        self.request_redraw();
    }
}
