//! Thin `winit::EventLoopProxy` adapter over framework-agnostic `aether_desk_runtime::backend`.

use std::path::PathBuf;
use std::sync::Arc;

use aether_core::agent_hub::AgentHubService;
use aether_core::audit::AssistCodeManager;
use aether_core::daemon_ipc::{DaemonRequest, DaemonResponse};
use aether_core::platform::privacy::PrivacyCurtainController;
use aether_core::protocol::control::{DisplayDescriptor, PathMode, PrivacyScreenStatus};
use aether_core::protocol::media::{CursorShapeUpdate, StillRefinementFrame};
use aether_core::protocol::tunnel::FsListResponse;
use aether_core::transport::iroh_backend::AetherEndpoint;
use aether_core::transport::SecretKey;
use aether_desk_runtime::events::{RuntimeEvent, RuntimeEventSender};
use tokio::runtime::Handle;
use winit::event_loop::EventLoopProxy;

pub use aether_desk_runtime::backend::{DesktopDropUploadRequest, HostHandle, ViewerSessionHandle};
pub use aether_desk_runtime::{HostStatus, ViewerLiveTelemetry, ViewerSessionInfo};

use crate::storage::AppConfig;
use crate::tunnel_backend::{GuiForwardEntry, TunnelConnectedInfo};

#[derive(Debug)]
pub enum AppEvent {
    HostStateChanged(HostStatus),
    HostLog(String),
    ViewerConnected(ViewerSessionInfo),
    ViewerTelemetry(ViewerLiveTelemetry),
    ViewerVideoFrameReady,
    ViewerStillRefinement(StillRefinementFrame),
    ViewerCursorUpdate(CursorShapeUpdate),
    ViewerPrivacyState(PrivacyScreenStatus),
    ViewerDisplaysUpdated(Vec<DisplayDescriptor>),
    ViewerHostNotice(u8, String),
    ViewerDisconnected(String),
    ViewerReconnectTick(u64),
    HostOnlineProbeResult {
        id: String,
        online: bool,
        rtt_ms: Option<f32>,
        os: Option<String>,
        path_mode: Option<PathMode>,
        privacy_active: bool,
    },
    TunnelConnected(TunnelConnectedInfo),
    TunnelDisconnected(String),
    TunnelReconnectTick(u64),
    TunnelForwardAdded(GuiForwardEntry),
    TunnelForwardRemoved(u64),
    TunnelForwardError(String),
    TunnelSocks5State {
        active: bool,
        bind_addr: Option<String>,
        error: Option<String>,
    },
    TunnelExecChunk {
        is_stderr: bool,
        text: String,
    },
    TunnelExecFinished {
        exit_code: i32,
        error: Option<String>,
    },
    TunnelPtyStarted {
        pty_id: u64,
    },
    TunnelPtyRawBytes {
        pty_id: u64,
        bytes: Vec<u8>,
    },
    TunnelPtyExited {
        pty_id: u64,
        message: String,
    },
    TunnelFsListed(FsListResponse),
    TunnelFsOpResult {
        ok: bool,
        message: String,
    },
    TunnelRemoteUpdateResult(Result<String, String>),
    TunnelFileProgress {
        label: String,
        done: u64,
        total: u64,
    },
    TunnelFileFinished {
        ok: bool,
        message: String,
    },
    DesktopDropUploadResult {
        ok: bool,
        message: String,
    },
    UpdateCheckFinished(Result<Box<aether_core::updater::UpdateCheckResult>, String>),
    UpdateInstallResult(Result<String, String>),
    AgentDiscoveryFinished(usize),
    AgentTaskStreamDelta(String),
    AgentTaskFinished {
        ok: bool,
        text: String,
    },
    DaemonIpcCommand(DaemonRequest, tokio::sync::oneshot::Sender<DaemonResponse>),
    // reason: tray menu events are emitted on Windows/macOS desktop builds
    #[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
    TrayShowWindow,
    // reason: tray menu events are emitted on Windows/macOS desktop builds
    #[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
    TrayMenuAction(String),
    PickedPrivacyWallpaper(PathBuf),
    PickedQrImage {
        for_peer: bool,
        path: PathBuf,
    },
    RequestAppExit,
    AccessKit(egui_winit::accesskit_winit::Event),
}

impl From<egui_winit::accesskit_winit::Event> for AppEvent {
    fn from(ev: egui_winit::accesskit_winit::Event) -> Self {
        Self::AccessKit(ev)
    }
}

pub(crate) fn runtime_sender(proxy: EventLoopProxy<AppEvent>) -> RuntimeEventSender {
    RuntimeEventSender::from_fn(move |ev| {
        let mapped = match ev {
            RuntimeEvent::HostStateChanged(s) => AppEvent::HostStateChanged(s),
            RuntimeEvent::HostLog(l) => AppEvent::HostLog(l),
            RuntimeEvent::ViewerConnected(i) => AppEvent::ViewerConnected(i),
            RuntimeEvent::ViewerTelemetry(t) => AppEvent::ViewerTelemetry(t),
            RuntimeEvent::ViewerVideoFrameReady => AppEvent::ViewerVideoFrameReady,
            RuntimeEvent::ViewerStillRefinement(s) => AppEvent::ViewerStillRefinement(s),
            RuntimeEvent::ViewerCursorUpdate(c) => AppEvent::ViewerCursorUpdate(c),
            RuntimeEvent::ViewerPrivacyState(p) => AppEvent::ViewerPrivacyState(p),
            RuntimeEvent::ViewerDisplaysUpdated(d) => AppEvent::ViewerDisplaysUpdated(d),
            RuntimeEvent::ViewerHostNotice(lvl, msg) => AppEvent::ViewerHostNotice(lvl, msg),
            RuntimeEvent::ViewerDisconnected(r) => AppEvent::ViewerDisconnected(r),
            RuntimeEvent::HostOnlineProbeResult {
                id,
                online,
                rtt_ms,
                os,
                path_mode,
                privacy_active,
            } => AppEvent::HostOnlineProbeResult {
                id,
                online,
                rtt_ms,
                os,
                path_mode,
                privacy_active,
            },
            RuntimeEvent::TunnelConnected(i) => AppEvent::TunnelConnected(i),
            RuntimeEvent::TunnelDisconnected(r) => AppEvent::TunnelDisconnected(r),
            RuntimeEvent::TunnelForwardAdded(e) => AppEvent::TunnelForwardAdded(e),
            RuntimeEvent::TunnelForwardRemoved(id) => AppEvent::TunnelForwardRemoved(id),
            RuntimeEvent::TunnelForwardError(e) => AppEvent::TunnelForwardError(e),
            RuntimeEvent::TunnelSocks5State {
                active,
                bind_addr,
                error,
            } => AppEvent::TunnelSocks5State {
                active,
                bind_addr,
                error,
            },
            RuntimeEvent::TunnelExecChunk { is_stderr, text } => {
                AppEvent::TunnelExecChunk { is_stderr, text }
            }
            RuntimeEvent::TunnelExecFinished { exit_code, error } => {
                AppEvent::TunnelExecFinished { exit_code, error }
            }
            RuntimeEvent::TunnelPtyStarted { pty_id } => AppEvent::TunnelPtyStarted { pty_id },
            RuntimeEvent::TunnelPtyRawBytes { pty_id, bytes } => {
                AppEvent::TunnelPtyRawBytes { pty_id, bytes }
            }
            RuntimeEvent::TunnelPtyExited { pty_id, message } => {
                AppEvent::TunnelPtyExited { pty_id, message }
            }
            RuntimeEvent::TunnelFsListed(l) => AppEvent::TunnelFsListed(l),
            RuntimeEvent::TunnelFsOpResult { ok, message } => {
                AppEvent::TunnelFsOpResult { ok, message }
            }
            RuntimeEvent::TunnelRemoteUpdateResult(r) => AppEvent::TunnelRemoteUpdateResult(r),
            RuntimeEvent::TunnelFileProgress { label, done, total } => {
                AppEvent::TunnelFileProgress { label, done, total }
            }
            RuntimeEvent::TunnelFileFinished { ok, message } => {
                AppEvent::TunnelFileFinished { ok, message }
            }
            RuntimeEvent::DesktopDropUploadResult { ok, message } => {
                AppEvent::DesktopDropUploadResult { ok, message }
            }
        };
        proxy.send_event(mapped).is_ok()
    })
}

// reason: preserves existing desktop call site signature while delegating to aether-desk-runtime
#[allow(clippy::too_many_arguments)]
pub fn start_host_service(
    rt: &Handle,
    secret_key: SecretKey,
    existing_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    privacy: PrivacyCurtainController,
    assist_codes: AssistCodeManager,
    agent_hub: Arc<AgentHubService>,
    proxy: EventLoopProxy<AppEvent>,
) -> HostHandle {
    aether_desk_runtime::backend::start_host_service(
        rt,
        secret_key,
        existing_endpoint,
        cfg,
        privacy,
        assist_codes,
        agent_hub,
        runtime_sender(proxy),
    )
}

pub fn start_viewer_session(
    rt: &Handle,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    target_id_str: String,
    direct_addr_str: String,
    proxy: EventLoopProxy<AppEvent>,
) -> anyhow::Result<ViewerSessionHandle> {
    aether_desk_runtime::backend::start_viewer_session(
        rt,
        secret_key,
        shared_endpoint,
        cfg,
        target_id_str,
        direct_addr_str,
        runtime_sender(proxy),
    )
}

pub fn spawn_saved_hosts_online_probe(
    rt: &Handle,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    proxy: EventLoopProxy<AppEvent>,
) {
    aether_desk_runtime::backend::spawn_saved_hosts_online_probe(
        rt,
        secret_key,
        shared_endpoint,
        cfg,
        runtime_sender(proxy),
    );
}

pub fn spawn_desktop_file_drop_upload(
    rt: &Handle,
    req: DesktopDropUploadRequest,
    proxy: EventLoopProxy<AppEvent>,
) {
    aether_desk_runtime::backend::spawn_desktop_file_drop_upload(rt, req, runtime_sender(proxy));
}
