use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::agent_hub::AgentHubService;
use aether_core::audit::AuditLogger;
use aether_core::desktop_registry::{DesktopSessionRegistry, DesktopSessionToken};
use aether_core::desktop_session::{
    enumerate_host_displays, spawn_pointer_coalescer, spawn_reliable_input_sender,
    spawn_viewer_direct_upgrade, start_host_desktop_stream_with_policy, HostSessionPolicy,
    HostStreamEvent, LatestFrameSlot, VideoFrameSequencer,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use aether_core::media::traits::VideoDecoder;
use aether_core::media::traits::{EncodedFrame, NativeFrameHandle};
use aether_core::negotiation::HostMediaCapabilities;
use aether_core::peer_acl::PeerAcl;
use aether_core::platform::current_os;
#[cfg(target_os = "macos")]
use aether_core::platform::macos::MacVideoDecoder;
use aether_core::platform::privacy::PrivacyCurtainController;
#[cfg(target_os = "windows")]
use aether_core::platform::windows::{MfD3d11VideoDecoder, WinKeepAwakeGuard};
use aether_core::protocol::control::{
    ClientCapabilities, ControlMessage, KeyframeReason, PathMode, PrivacyScreenConfig,
    TelemetrySnapshot,
};
use aether_core::protocol::input::{PointerMoveDatagram, ReliableInputEvent};
use aether_core::protocol::media::{BitDepth, ChromaSubsampling, VideoCodec};
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_core::protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_core::protocol::PROTOCOL_VERSION;
use aether_core::session::{host_perform_handshake_with_access, viewer_perform_handshake};
use aether_core::transport::fec::{FecReassembler, ReassembleOutcome};
use aether_core::transport::identity::parse_endpoint_id;
use aether_core::transport::iroh_backend::{
    is_terminal_peer_close, nearby, read_uni_channel, AetherConnection, AetherEndpoint,
    DesktopSessionState, IncomingUniChannel,
};
use aether_core::transport::{EndpointAddr, RelayUrl, SecretKey};
use aether_core::tunnel::{audit_peer_tag, serve_tunnel_connection, TunnelHostContext};
use anyhow::{bail, Context};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use crate::events::{
    HostStatus, RuntimeEvent, RuntimeEventSender, ViewerLiveTelemetry, ViewerSessionInfo,
};
use crate::{short_id, AppConfig, PeerEntry};

/// One independently grantable Host capability of a paired peer.
///
/// This is the single decision table for capability checks on the runtime Host path. It replaces
/// scattered `PeerPermissions::has_all_connections()` call sites and is the integration point for
/// W1-01 (per-capability persistence) and W1-02 (route state): both can decide against
/// [`PeerCapability`] without changing the current `PeerAcl` / `PeerEntry` signatures on `main`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerCapability {
    DesktopView,
    InputControl,
    Clipboard,
    Audio,
    FileTransfer,
    PortForward,
    RemoteTerminal,
    PrivacyScreen,
    PowerControl,
    AgentHub,
    AuditRead,
}

impl PeerCapability {
    /// Every capability, in persisted-field order.
    pub const ALL: [PeerCapability; 11] = [
        PeerCapability::DesktopView,
        PeerCapability::InputControl,
        PeerCapability::Clipboard,
        PeerCapability::Audio,
        PeerCapability::FileTransfer,
        PeerCapability::PortForward,
        PeerCapability::RemoteTerminal,
        PeerCapability::PrivacyScreen,
        PeerCapability::PowerControl,
        PeerCapability::AgentHub,
        PeerCapability::AuditRead,
    ];

    /// Whether `permissions` grants this capability.
    pub fn granted_by(self, permissions: &PeerPermissions) -> bool {
        match self {
            PeerCapability::DesktopView => permissions.desktop_view,
            PeerCapability::InputControl => permissions.input_control,
            PeerCapability::Clipboard => permissions.clipboard,
            PeerCapability::Audio => permissions.audio,
            PeerCapability::FileTransfer => permissions.file_transfer,
            PeerCapability::PortForward => permissions.port_forward,
            PeerCapability::RemoteTerminal => permissions.remote_terminal,
            PeerCapability::PrivacyScreen => permissions.privacy_screen,
            PeerCapability::PowerControl => permissions.power_control,
            PeerCapability::AgentHub => permissions.agent_hub,
            PeerCapability::AuditRead => permissions.audit_read,
        }
    }

    /// Canonical name, identical to the persisted `PeerPermissions` field name.
    pub fn name(self) -> &'static str {
        match self {
            PeerCapability::DesktopView => "desktop_view",
            PeerCapability::InputControl => "input_control",
            PeerCapability::Clipboard => "clipboard",
            PeerCapability::Audio => "audio",
            PeerCapability::FileTransfer => "file_transfer",
            PeerCapability::PortForward => "port_forward",
            PeerCapability::RemoteTerminal => "remote_terminal",
            PeerCapability::PrivacyScreen => "privacy_screen",
            PeerCapability::PowerControl => "power_control",
            PeerCapability::AgentHub => "agent_hub",
            PeerCapability::AuditRead => "audit_read",
        }
    }
}

/// Connection capabilities a peer must hold for the local pairing inbox to accept its request.
/// Mirrors `PeerPermissions::paired()`: power control and audit read stay separate privileges.
pub const PAIRING_CONNECTION_CAPABILITIES: &[PeerCapability] = &[
    PeerCapability::DesktopView,
    PeerCapability::InputControl,
    PeerCapability::Clipboard,
    PeerCapability::Audio,
    PeerCapability::FileTransfer,
    PeerCapability::PortForward,
    PeerCapability::RemoteTerminal,
    PeerCapability::PrivacyScreen,
    PeerCapability::AgentHub,
];

/// Whether `permissions` grants every capability in `required`.
pub fn peer_grants_all(permissions: &PeerPermissions, required: &[PeerCapability]) -> bool {
    required
        .iter()
        .all(|capability| capability.granted_by(permissions))
}

/// Whether `peer_id` already holds a permanent, complete pairing grant, so the pairing responder
/// may answer `Verdict::Accepted` immediately and bypass the local consent inbox.
///
/// Returns `true` only when the peer is present in the ACL, carries no expiry, and holds every
/// connection capability. Any other peer must still go through local consent.
pub fn peer_already_permanently_paired(acl: &PeerAcl, peer_id: &str) -> bool {
    acl.get(peer_id).is_some_and(|(permissions, expiry)| {
        expiry.is_none() && peer_grants_all(&permissions, PAIRING_CONNECTION_CAPABILITIES)
    })
}

/// Host-side release handle for one installed desktop session: it blocks further input and waits
/// until the OS injector thread released every held key/button.
type SessionInputRelease = Arc<dyn Fn() + Send + Sync>;

/// Bounded tombstones for retirements that arrive before a token reserved its slot.
const MAX_EARLY_RELEASE_REQUESTS: usize = 256;

enum ReleaseSlot {
    /// Pre-occupied before the session spawns its input tasks.
    Reserved,
    /// A live release handle is registered.
    Ready(SessionInputRelease),
    /// A retire landed before registration; registering must release immediately.
    ReleaseRequested,
}

#[derive(Default)]
struct ReleaseTable {
    slots: HashMap<DesktopSessionToken, ReleaseSlot>,
    early_requests: VecDeque<DesktopSessionToken>,
}

impl ReleaseTable {
    fn take_early_request(&mut self, token: DesktopSessionToken) -> bool {
        match self.early_requests.iter().position(|known| *known == token) {
            Some(idx) => {
                self.early_requests.remove(idx);
                true
            }
            None => false,
        }
    }

    fn push_early_request(&mut self, token: DesktopSessionToken) {
        if self.early_requests.contains(&token) {
            return;
        }
        if self.early_requests.len() >= MAX_EARLY_RELEASE_REQUESTS {
            self.early_requests.pop_front();
        }
        self.early_requests.push_back(token);
    }
}

/// Token-keyed table of per-session input release handles.
///
/// The registry's retire hook releases input for the *exact* retiring token, so a takeover,
/// revocation or narrowing can never release (or leave stuck) another session's keyboard/mouse
/// state, and a stale task can never release a newer slot. A slot is reserved before the session
/// spawns its input tasks, so a retire inside that window cannot be missed.
#[derive(Clone, Default)]
struct HostInputReleases {
    table: Arc<Mutex<ReleaseTable>>,
}

impl HostInputReleases {
    fn lock(&self) -> std::sync::MutexGuard<'_, ReleaseTable> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pre-occupy the release slot for `token` before the session spawns its input tasks.
    fn reserve(&self, token: DesktopSessionToken) {
        let mut guard = self.lock();
        if guard.slots.contains_key(&token) {
            return;
        }
        let requested = guard.take_early_request(token);
        guard.slots.insert(
            token,
            if requested {
                ReleaseSlot::ReleaseRequested
            } else {
                ReleaseSlot::Reserved
            },
        );
    }

    /// Register the live handle. If this token was already retired, release synchronously now and
    /// report `true`; otherwise store the handle and report `false`.
    fn register(&self, token: DesktopSessionToken, release: SessionInputRelease) -> bool {
        let immediate = {
            let mut guard = self.lock();
            match guard.slots.remove(&token) {
                Some(ReleaseSlot::ReleaseRequested) => true,
                Some(_) => {
                    guard
                        .slots
                        .insert(token, ReleaseSlot::Ready(Arc::clone(&release)));
                    false
                }
                None => {
                    if guard.take_early_request(token) {
                        true
                    } else {
                        guard
                            .slots
                            .insert(token, ReleaseSlot::Ready(Arc::clone(&release)));
                        false
                    }
                }
            }
        };
        if immediate {
            release();
        }
        immediate
    }

    /// Release held input for exactly `token`, at most once. Returns whether a registered handle
    /// was actually released.
    fn release(&self, token: DesktopSessionToken) -> bool {
        let handle = {
            let mut guard = self.lock();
            match guard.slots.remove(&token) {
                Some(ReleaseSlot::Ready(handle)) => Some(handle),
                Some(ReleaseSlot::Reserved) => {
                    guard.slots.insert(token, ReleaseSlot::ReleaseRequested);
                    None
                }
                Some(ReleaseSlot::ReleaseRequested) => {
                    guard.slots.insert(token, ReleaseSlot::ReleaseRequested);
                    None
                }
                None => {
                    guard.push_early_request(token);
                    None
                }
            }
        };
        match handle {
            Some(handle) => {
                handle();
                true
            }
            None => false,
        }
    }

    fn forget(&self, token: DesktopSessionToken) {
        let mut guard = self.lock();
        guard.slots.remove(&token);
        guard.early_requests.retain(|known| *known != token);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().slots.len()
    }
}

/// Install the registry retire hook that releases held input for the retiring token. The hook
/// reports whether a registered handle was actually released.
fn install_input_release_hook(registry: &DesktopSessionRegistry, releases: &HostInputReleases) {
    let table = releases.clone();
    registry.set_input_release_hook(Arc::new(move |token| table.release(token)));
}

pub struct HostHandle {
    stop_tx: watch::Sender<bool>,
    shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>>,
    tunnel_caps: Arc<RwLock<TunnelCapabilities>>,
    allow_power: Arc<AtomicBool>,
    peer_acl: Arc<RwLock<PeerAcl>>,
    desktop_sessions: Arc<DesktopSessionRegistry>,
    default_privacy: Arc<RwLock<PrivacyScreenConfig>>,
    privacy: PrivacyCurtainController,
    audit_logger: AuditLogger,
}

impl HostHandle {
    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
        self.privacy.disable();
    }

    /// Immediately disconnect the currently connected remote Viewer while keeping Host listening.
    pub fn disconnect_active_peer(&self) {
        let _ = self.desktop_sessions.disconnect_active("user disconnect");
        self.privacy.disable();
    }

    /// Live-toggle whether the currently connected remote Viewer may inject mouse/keyboard input.
    pub fn set_active_input_allowed(&self, allowed: bool) {
        let _ = self.desktop_sessions.set_active_input_allowed(allowed);
    }

    pub fn is_active_input_allowed(&self) -> bool {
        self.desktop_sessions.is_active_input_allowed()
    }

    pub fn disable_privacy(&self) {
        self.privacy.disable();
    }

    pub fn is_privacy_active(&self) -> bool {
        self.privacy.status().active
    }

    /// Update the Host's default privacy wallpaper/screensaver live. If the privacy curtain is
    /// currently visible, immediately re-apply it so the physical monitors refresh in real time!
    pub fn update_privacy_settings(
        &self,
        settings: &aether_core::app_config::PrivacyScreensaverSettings,
    ) {
        let cfg = settings.to_privacy_config(true);
        if let Ok(mut guard) = self.default_privacy.write() {
            *guard = cfg.clone();
        }
        if self.privacy.is_active() {
            let _ = self.privacy.apply(cfg);
        }
    }

    pub fn shared_endpoint(&self) -> Option<AetherEndpoint> {
        self.shared_endpoint
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    pub fn set_tunnel_capabilities(&self, caps: TunnelCapabilities) {
        if let Ok(mut guard) = self.tunnel_caps.write() {
            *guard = caps;
        }
    }

    pub fn set_allow_power_control(&self, allow: bool) {
        self.allow_power.store(allow, Ordering::Relaxed);
    }

    /// Installation takes the same ACL lock before registering a desktop.
    /// A delayed UI status event must never let that desktop approve pairing.
    pub fn save_local_pairing(
        &self,
        cfg: &AppConfig,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let mut acl = self.peer_acl.write().map_err(|_| "无法核对配对状态")?;
        if self.desktop_sessions.active_session_id().is_some() {
            return Err("请先结束远控，再在本机确认配对".into());
        }
        cfg.save_settings_only(path).map_err(|_| "配对未保存")?;
        acl.replace_entries(&cfg.allowed_peers);
        self.set_allowed_peer_ids(cfg.active_allowed_peer_ids());
        Ok(())
    }

    pub fn set_peer_permissions(&self, peers: &[PeerEntry]) {
        let snapshot = {
            let mut guard = self
                .peer_acl
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.replace_entries(peers);
            guard.clone()
        };
        if let Some(rev) = self.desktop_sessions.enforce_authorization(
            &snapshot,
            aether_core::app_config::now_unix_secs(),
            Some(&self.audit_logger),
        ) {
            let _ = rev;
            self.privacy.disable();
        }
    }

    pub fn set_allowed_peer_ids(&self, peers: Vec<String>) {
        if let Some(ep) = self.shared_endpoint() {
            ep.set_allowed_peer_ids(peers);
        }
    }
}

#[derive(Default)]
struct ViewerClipboard {
    enabled: bool,
    worker: std::sync::Weak<aether_core::clipboard::ClipboardSyncHandle>,
}

/// A sender belongs to exactly one authenticated connection. Between connections
/// reject input instead of saving clicks, shortcuts or power actions for later.
#[derive(Clone)]
pub struct SessionRoute<T>(Arc<RwLock<Option<mpsc::UnboundedSender<T>>>>);

impl<T> SessionRoute<T> {
    fn new() -> Self {
        Self(Arc::new(RwLock::new(None)))
    }

    fn attach(&self) -> mpsc::UnboundedReceiver<T> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        rx
    }

    fn detach(&self) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn send(&self, msg: T) -> Result<(), mpsc::error::SendError<T>> {
        match self.0.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(tx) => tx.send(msg),
            None => Err(mpsc::error::SendError(msg)),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_none_or(mpsc::UnboundedSender::is_closed)
    }
}

#[derive(Clone)]
struct ViewerRoutes {
    reliable: SessionRoute<ReliableInputEvent>,
    pointer: SessionRoute<PointerMoveDatagram>,
    control: SessionRoute<ControlMessage>,
}

impl ViewerRoutes {
    fn detach(&self) {
        self.reliable.detach();
        self.pointer.detach();
        self.control.detach();
    }
}

pub struct ViewerSessionHandle {
    endpoint: Arc<std::sync::OnceLock<AetherEndpoint>>,
    pub reliable_tx: SessionRoute<ReliableInputEvent>,
    pub pointer_tx: SessionRoute<PointerMoveDatagram>,
    ctrl_cmd_tx: SessionRoute<ControlMessage>,
    clipboard: Arc<Mutex<ViewerClipboard>>,
    audio_enabled: Arc<AtomicBool>,
    latest_frame: LatestFrameSlot,
    stop_tx: watch::Sender<bool>,
}

impl ViewerSessionHandle {
    /// Auxiliary outgoing requests must not replace the active relay
    /// registration by binding another endpoint for the same device ID.
    pub fn shared_endpoint(&self) -> Option<AetherEndpoint> {
        self.endpoint.get().cloned()
    }

    pub fn disconnect(&self) {
        let _ = self.stop_tx.send(true);
    }

    pub fn send_control(&self, msg: ControlMessage) -> bool {
        if let ControlMessage::UpdatePreference(pref) = &msg {
            self.set_clipboard_sync(pref.enable_clipboard_sync);
        }
        self.ctrl_cmd_tx.send(msg).is_ok()
    }

    pub fn set_clipboard_sync(&self, enabled: bool) {
        let mut clipboard = self.clipboard.lock().unwrap_or_else(|err| err.into_inner());
        clipboard.enabled = enabled;
        if let Some(worker) = clipboard.worker.upgrade() {
            worker.set_enabled(enabled);
        }
    }

    pub fn set_audio_enabled(&self, enabled: bool) {
        self.audio_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn take_latest_frame(&self) -> Option<NativeFrameHandle> {
        self.latest_frame.take()
    }

    pub fn take_display_frame(&self, display_id: Option<u32>) -> Option<NativeFrameHandle> {
        self.latest_frame.take_display(display_id)
    }
}

pub fn start_host_service(
    rt: &Handle,
    secret_key: SecretKey,
    existing_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    privacy: PrivacyCurtainController,
    agent_hub: Arc<AgentHubService>,
    proxy: RuntimeEventSender,
) -> HostHandle {
    let (stop_tx, stop_rx) = watch::channel(false);
    let shared_endpoint = Arc::new(Mutex::new(existing_endpoint.clone()));
    let shared_ep_task = Arc::clone(&shared_endpoint);
    let tunnel_caps = Arc::new(RwLock::new(cfg.tunnel_capabilities));
    let tunnel_caps_task = Arc::clone(&tunnel_caps);
    let allow_power = Arc::new(AtomicBool::new(cfg.allow_power_control));
    let allow_power_task = Arc::clone(&allow_power);
    let peer_acl = Arc::new(RwLock::new(PeerAcl::from_entries(&cfg.allowed_peers)));
    let peer_acl_task = Arc::clone(&peer_acl);
    let desktop_sessions: Arc<DesktopSessionRegistry> = Arc::new(DesktopSessionRegistry::new());
    let desktop_sessions_task = Arc::clone(&desktop_sessions);
    let input_releases = HostInputReleases::default();
    install_input_release_hook(&desktop_sessions, &input_releases);
    let input_releases_task = input_releases.clone();
    let default_privacy = Arc::new(RwLock::new(cfg.privacy_screensaver.to_privacy_config(true)));
    let default_privacy_task = Arc::clone(&default_privacy);
    let privacy_task = privacy.clone();
    let audit_logger = AuditLogger::new(AppConfig::audit_log_file_path());
    let audit_logger_task = audit_logger.clone();

    rt.spawn(async move {
        if let Err(err) = run_host_loop(
            secret_key,
            existing_endpoint,
            cfg,
            stop_rx,
            shared_ep_task,
            tunnel_caps_task,
            allow_power_task,
            peer_acl_task,
            desktop_sessions_task,
            input_releases_task,
            default_privacy_task,
            privacy_task,
            agent_hub,
            audit_logger_task,
            proxy.clone(),
        )
        .await
        {
            error!(error = %err, "host service stopped with error");
            let _ = proxy.send_event(RuntimeEvent::HostLog(format!("Host 错误：{err}")));
            let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Error(
                err.to_string(),
            )));
        } else {
            let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Stopped));
        }
    });

    HostHandle {
        stop_tx,
        shared_endpoint,
        tunnel_caps,
        allow_power,
        peer_acl,
        desktop_sessions,
        default_privacy,
        privacy,
        audit_logger,
    }
}

// reason: desktop session orchestration passes distinct atomic/channel handles
#[allow(clippy::too_many_arguments)]
async fn run_host_loop(
    secret_key: SecretKey,
    existing_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    mut stop_rx: watch::Receiver<bool>,
    shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>>,
    tunnel_caps: Arc<RwLock<TunnelCapabilities>>,
    allow_power: Arc<AtomicBool>,
    peer_acl: Arc<RwLock<PeerAcl>>,
    desktop_sessions: Arc<DesktopSessionRegistry>,
    input_releases: HostInputReleases,
    shared_default_privacy: Arc<RwLock<PrivacyScreenConfig>>,
    privacy: PrivacyCurtainController,
    agent_hub: Arc<AgentHubService>,
    audit_logger: AuditLogger,
    proxy: RuntimeEventSender,
) -> anyhow::Result<()> {
    let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Starting));

    #[cfg(target_os = "macos")]
    let _keep_awake = aether_core::platform::macos::MacKeepAwakeGuard::acquire();
    #[cfg(target_os = "windows")]
    let _keep_awake = WinKeepAwakeGuard::acquire();

    #[cfg(target_os = "macos")]
    let _virtual_display = if cfg.enable_virtual_display {
        match aether_core::platform::macos::MacVirtualDisplay::create(
            cfg.virtual_width.clamp(1280, 5120),
            cfg.virtual_height.clamp(720, 2880),
            cfg.target_fps.clamp(30, 120) as u16,
            false,
        ) {
            Ok(vd) => {
                let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
                    "已创建 macOS 虚拟显示器 ({}x{})",
                    cfg.virtual_width, cfg.virtual_height
                )));
                Some(vd)
            }
            Err(e) => {
                let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
                    "虚拟显示器创建失败，将使用物理显示器：{e}"
                )));
                None
            }
        }
    } else {
        None
    };

    let host_cfg = cfg.build_host_config();
    let owns_endpoint = existing_endpoint.is_none();
    let endpoint = match existing_endpoint {
        Some(ep) => {
            ep.set_allowed_peer_ids(host_cfg.transport.allowed_peer_ids.clone());
            ep
        }
        None => AetherEndpoint::bind(host_cfg.transport.clone(), Some(secret_key)).await?,
    };
    if let Ok(mut guard) = shared_endpoint.lock() {
        *guard = Some(endpoint.clone());
    }

    // A local connection and the consent inbox are usable as soon as QUIC binds.
    let pairing_acl = Arc::clone(&peer_acl);
    endpoint.enable_pairing_with_check(move |peer| {
        pairing_acl.read().is_ok_and(|acl| {
            acl.get(peer).is_some_and(|(p, expiry)| {
                expiry.is_none()
                    && aether_core::app_config::PeerCapability::ALL
                        .iter()
                        .any(|cap| aether_core::app_config::has_capability(&p, *cap))
            })
        })
    });
    let inbox = endpoint.pairing_inbox().context("被控端无法接收授权申请")?;
    let mut last_ticket = 0;
    let mut relay_online = endpoint.is_relay_online();
    let mut direct_addrs = endpoint.direct_hints();
    let mut discovery = tokio::task::JoinSet::new();
    let lan = endpoint.clone();
    let name = host_cfg.device_name.clone();
    discovery.spawn(async move { lan.serve_nearby(&name).await });

    info!(
        endpoint_id = %endpoint.endpoint_id(),
        relay_online,
        allowlist = host_cfg.transport.allowed_peer_ids.len(),
        "AetherDesk GUI Host started"
    );

    let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
        "Host 已就绪（中继在线={}，已授权 {} 台设备）",
        if relay_online {
            "是"
        } else {
            "否/仅局域网"
        },
        host_cfg.transport.allowed_peer_ids.len()
    )));
    if host_cfg.transport.allowed_peer_ids.is_empty() {
        let _ = proxy.send_event(RuntimeEvent::HostLog(
            "尚未授权设备。打开「添加设备」分享链接，或让附近设备找到本机。".to_string(),
        ));
    }

    let host_caps = HostMediaCapabilities::for_current_os();
    let (audit_tx, mut audit_rx) = mpsc::unbounded_channel::<String>();
    let proxy_audit = proxy.clone();
    let audit_task = tokio::spawn(async move {
        while let Some(line) = audit_rx.recv().await {
            let _ = proxy_audit.send_event(RuntimeEvent::HostLog(line));
        }
    });
    let tunnel_ctx =
        TunnelHostContext::new(host_cfg.device_name.clone(), tunnel_caps, Some(audit_tx))
            .with_privacy(privacy.clone())
            .with_audit_logger(audit_logger.clone())
            .with_allow_power_control(Arc::clone(&allow_power))
            .with_peer_acl(Arc::clone(&peer_acl))
            .with_agent_hub(Arc::clone(&agent_hub));

    let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Listening {
        relay_online,
        direct_addrs: direct_addrs.clone(),
    }));

    let desktop_session_gate = Arc::new(tokio::sync::Mutex::new(()));
    let mut relay_switch_rx = endpoint.subscribe_relay_switches();
    let mut desktop_auth_tick = tokio::time::interval(Duration::from_secs(1));
    desktop_auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        let conn = tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
                continue;
            }
            _ = inbox.changed() => {
                let newest = inbox.requests().last().map_or(0, |r| r.ticket);
                let arriving = newest > last_ticket;
                last_ticket = last_ticket.max(newest);
                let _ = proxy.send_event(RuntimeEvent::HostPairingChanged { arriving });
                continue;
            }
            _ = desktop_auth_tick.tick() => {
                let fresh = endpoint.direct_hints();
                if fresh != direct_addrs {
                    direct_addrs = fresh;
                    if desktop_sessions.active_session_id().is_none() {
                        let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Listening {
                            relay_online, direct_addrs: direct_addrs.clone(),
                        }));
                    }
                }
                if let Some(rev) = enforce_desktop_authorization_tick(
                    &peer_acl,
                    &desktop_sessions,
                    &audit_logger,
                    aether_core::app_config::now_unix_secs(),
                ) {
                    let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
                        "已终止桌面会话 {}：{}",
                        short_id(&rev.peer_id),
                        rev.reason
                    )));
                    privacy.disable();
                }
                continue;
            }
            Ok(sw) = relay_switch_rx.recv() => {
                let tag = if sw.is_primary {
                    format!("优先主中继已恢复，已自动切回：{}", sw.to_url)
                } else {
                    format!("主中继异常，已自动切至备用中继 #{}：{}", sw.to_index, sw.to_url)
                };
                let _ = proxy.send_event(RuntimeEvent::HostLog(tag));
                continue;
            }
            Some(now_online) = endpoint.wait_relay_status_change(relay_online) => {
                relay_online = now_online;
                direct_addrs = endpoint.direct_hints();
                let _ = proxy.send_event(RuntimeEvent::HostLog(if now_online {
                    "私有中继连接已在线（跨网远控就绪）".to_string()
                } else {
                    "私有中继连接暂时离线（等待自动重连，局域网仍可用）".to_string()
                }));
                if desktop_sessions.active_session_id().is_none() {
                    let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Listening {
                        relay_online,
                        direct_addrs: direct_addrs.clone(),
                    }));
                }
                continue;
            }
            res = endpoint.accept_authorized() => {
                match res {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = proxy.send_event(RuntimeEvent::HostLog(format!("拦截或连接失败：{e}")));
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                }
            }
        };

        let incoming_peer = conn.remote_id().to_string();
        let incoming_peer_low = incoming_peer.to_ascii_lowercase();

        // Headless tunnel connections (port forward, exec, PTY, file transfer) always run
        // concurrently without interrupting desktop sessions or blocking subsequent connections.
        // Each tunnel stream is independently re-authorized against the live ACL at dispatch time.
        if conn.is_tunnel() {
            let peer_perm = {
                let snapshot = peer_acl
                    .read()
                    .map(|guard| guard.clone())
                    .unwrap_or_default();
                snapshot.resolve(&incoming_peer, aether_core::app_config::now_unix_secs())
            };
            if let Err(reason) = peer_perm {
                let action = if reason.contains("expired") {
                    "peer_auth_expired"
                } else {
                    "peer_auth_denied"
                };
                audit_logger.record(&audit_peer_tag(&incoming_peer), action, reason, false);
                let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
                    "已拦截未授权或过期授权设备：{} ({reason})",
                    aether_core::app_config::short_id(&incoming_peer)
                )));
                drop(conn);
                continue;
            }
            let ctx = tunnel_ctx.clone();
            tokio::spawn(async move {
                serve_tunnel_connection(conn, ctx).await;
            });
            continue;
        }

        // Desktop session (`ALPN_AETHER_V1`): re-resolve the ACL and install the desktop session
        // under one ACL read-lock critical section, so a concurrent revocation/narrowing cannot
        // slip between the accept-time permission check and session installation.
        let authorized = match desktop_sessions.install_session_authorized(
            &peer_acl,
            aether_core::app_config::now_unix_secs(),
            &incoming_peer_low,
            conn.clone(),
        ) {
            Ok(authorized) => authorized,
            Err(reason) => {
                let action = if reason.contains("desktop_view") {
                    "desktop_view_denied"
                } else if reason.contains("expired") {
                    "peer_auth_expired"
                } else {
                    "peer_auth_denied"
                };
                audit_logger.record(&audit_peer_tag(&incoming_peer), action, reason, false);
                let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
                    "已拦截未授权或过期授权设备：{} ({reason})",
                    aether_core::app_config::short_id(&incoming_peer)
                )));
                conn.close(403, b"desktop_auth_denied");
                continue;
            }
        };
        let peer_perm = authorized.permissions;
        let view_only_flag = authorized.view_only_flag;
        let live_permissions = authorized.live_permissions;
        let session_token = authorized.token;
        let desk_stop_rx = authorized.stop_rx;

        // Desktop session (`ALPN_AETHER_V1`): replace any previous desktop session cleanly while
        // keeping the accept loop live for simultaneous tunnel sessions. The registry uses a
        // monotonically increasing session id so old tasks never clear a newer slot.
        let auto_privacy = if cfg.privacy_screensaver.auto_enable_on_connect {
            Some(
                shared_default_privacy
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| cfg.privacy_screensaver.to_privacy_config(true)),
            )
        } else {
            None
        };

        let host_cfg_c = host_cfg.clone();
        let host_caps_c = host_caps.clone();
        let proxy_c = proxy.clone();
        let session_endpoint = endpoint.clone();
        let finished = proxy.clone();
        let gate_c = Arc::clone(&desktop_session_gate);
        let desktop_sessions_c = Arc::clone(&desktop_sessions);
        let releases_c = input_releases.clone();
        let releases_cleanup = input_releases.clone();
        let policy = HostSessionPolicy {
            privacy: privacy.clone(),
            auto_privacy_config: auto_privacy,
            host_default_privacy: Some(Arc::clone(&shared_default_privacy)),
            allow_power_control: Arc::clone(&allow_power),
            lock_on_disconnect: cfg.lock_on_disconnect,
            peer_permissions: peer_perm,
            live_permissions: Some(live_permissions),
            audit_logger: Some(audit_logger.clone()),
            view_only_flag,
            input_gate: Default::default(),
            shortcut_dispatcher: None,
            allow_virtual_display_match: cfg.enable_virtual_display || cfg.match_viewer_resolution,
            allow_relay_media: cfg.allow_relay_media,
            allow_os_input_injection: allow_os_input_injection_for_config(&cfg),
        };
        tokio::spawn(run_serialized_desktop_session(
            gate_c,
            move || async move {
                run_gui_desktop_host_session(
                    conn,
                    host_cfg_c,
                    host_caps_c,
                    policy,
                    desk_stop_rx,
                    session_token,
                    releases_c,
                    proxy_c,
                )
                .await;
            },
            move || {
                // Compare-and-clear on the full ownership token: cleanup left over from an older
                // slot can never clear the session that took over.
                desktop_sessions_c.finish_session_token(session_token);
                releases_cleanup.forget(session_token);
                if desktop_sessions_c.active_session_id().is_none() {
                    let _ = finished.send_event(RuntimeEvent::HostStateChanged(
                        HostStatus::Listening {
                            relay_online: session_endpoint.is_relay_online(),
                            direct_addrs: session_endpoint.direct_hints(),
                        },
                    ));
                }
            },
        ));
    }

    discovery.abort_all();
    endpoint.set_nearby_visible(false);
    let _ = desktop_sessions.disconnect_active("host_stopped");
    audit_task.abort();
    endpoint.set_allowed_peer_ids(Vec::new());
    if let Ok(mut guard) = shared_endpoint.lock() {
        *guard = None;
    }
    if owns_endpoint {
        endpoint.close().await;
    }
    let _ = proxy.send_event(RuntimeEvent::HostLog("Host 服务已停止".to_string()));
    Ok(())
}

/// Serialize desktop session lifecycles through the shared gate so an old session finishes cleanup
/// (registry slot compare-and-clear + 150ms teardown) before the next session can start.
async fn run_serialized_desktop_session<F, Fut>(
    gate: Arc<tokio::sync::Mutex<()>>,
    session: F,
    cleanup: impl FnOnce(),
) where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let _gate = gate.lock().await;
    session().await;
    cleanup();
    tokio::time::sleep(Duration::from_millis(150)).await;
}

/// One tick of the Host desktop-session authorization sweep. Used by `run_host_loop`'s 1s timer
/// and by tests to verify expiry/revocation/narrowing enforcement without launching the runtime.
fn enforce_desktop_authorization_tick(
    peer_acl: &Arc<RwLock<PeerAcl>>,
    desktop_sessions: &DesktopSessionRegistry,
    audit_logger: &AuditLogger,
    now_unix: u64,
) -> Option<aether_core::desktop_registry::DesktopRevocation> {
    let snapshot = peer_acl
        .write()
        .map(|mut guard| {
            guard.close_revoked_tunnels(now_unix);
            guard.clone()
        })
        .unwrap_or_default();
    desktop_sessions.enforce_authorization(&snapshot, now_unix, Some(audit_logger))
}

// reason: desktop session orchestration passes distinct atomic/channel handles
#[allow(clippy::too_many_arguments)]
async fn run_gui_desktop_host_session(
    conn: AetherConnection,
    host_cfg: aether_core::config::HostConfig,
    host_caps: HostMediaCapabilities,
    mut policy: HostSessionPolicy,
    mut stop_rx: watch::Receiver<DesktopSessionState>,
    session_token: DesktopSessionToken,
    input_releases: HostInputReleases,
    proxy: RuntimeEventSender,
) {
    let metrics = conn.link_metrics(0.0);
    let peer_id = conn.remote_id().to_string();
    let displays = enumerate_host_displays();

    #[cfg(target_os = "macos")]
    {
        policy.allow_os_input_injection &=
            aether_core::platform::macos::preflight_permissions().accessibility_granted;
    }
    let session = match host_perform_handshake_with_access(
        &conn,
        &host_cfg,
        &host_caps,
        displays.clone(),
        None,
        Some(policy.desktop_access()),
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
                "与 {} 握手失败：{e}",
                short_id(&peer_id)
            )));
            conn.close(1, b"handshake failed");
            return;
        }
    };

    let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
        "已接入主控端 {} ({})，协商 {:?} {:?}",
        session.client_device_name,
        short_id(&peer_id),
        session.negotiated.codec,
        session.negotiated.bit_depth
    )));
    let _ = proxy.send_event(RuntimeEvent::HostStateChanged(HostStatus::Connected {
        peer_id: peer_id.clone(),
        input_control: policy.desktop_access().input_control,
        client_name: session.client_device_name.clone(),
        client_os: format!("{:?}", session.client_os),
        path_mode: metrics.path_mode,
        delivery_mode: metrics.delivery_mode,
    }));

    // Pre-occupy this token's release slot *before* spawning input, so a takeover, revocation or
    // narrowing that lands inside the spawn/register window still releases this session's held
    // keys (zero miss). `register` releases synchronously when the slot was already retired.
    input_releases.reserve(session_token);
    let input_tasks = Arc::new(policy.spawn_input(&conn));
    let release_tasks = Arc::clone(&input_tasks);
    input_releases.register(
        session_token,
        Arc::new(move || release_tasks.release_and_abort()),
    );
    let proxy_ev = proxy.clone();
    let codec_ev = session.negotiated.codec;
    let depth_ev = session.negotiated.bit_depth;
    let on_stream_event = Arc::new(move |ev: HostStreamEvent| match ev {
        HostStreamEvent::CaptureStarted {
            backend,
            width,
            height,
            fps,
        } => {
            let _ = proxy_ev.send_event(RuntimeEvent::HostLog(format!(
                "{backend} 已启动：{width}x{height} @ {fps}fps ({codec_ev:?} {depth_ev:?})"
            )));
        }
        HostStreamEvent::CaptureFailed(err) => {
            let _ = proxy_ev.send_event(RuntimeEvent::HostLog(format!("屏幕采集启动失败：{err}")));
        }
        HostStreamEvent::FirstFrameSent {
            frame_id,
            bytes,
            delivery_mode,
        } => {
            let _ = proxy_ev.send_event(RuntimeEvent::HostLog(format!(
                "已发出首帧视频（frame_id={frame_id}，{bytes} bytes，{delivery_mode:?}）"
            )));
        }
        HostStreamEvent::SendError(err) => {
            let _ = proxy_ev.send_event(RuntimeEvent::HostLog(format!("视频帧发送异常：{err}")));
        }
    });
    let stream_tasks =
        start_host_desktop_stream_with_policy(&conn, session, &displays, policy, on_stream_event);

    tokio::select! {
        _ = conn.closed() => {}
        _ = stop_rx.changed() => {
            let state = *stop_rx.borrow();
            if state == DesktopSessionState::Replaced {
                conn.close(state.close_code(), b"session replaced");
            } else {
                conn.close(0, b"host stopped");
            }
        }
    }

    stream_tasks.abort();
    input_tasks.release_and_abort();
    input_releases.forget(session_token);
    let _ = proxy.send_event(RuntimeEvent::HostLog(format!(
        "主控端 {} 已断开桌面连接",
        short_id(&peer_id)
    )));
}

fn allow_os_input_injection_for_config(cfg: &AppConfig) -> bool {
    !cfg.disable_os_input
}

pub fn start_viewer_session(
    rt: &Handle,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    target_id_str: String,
    direct_addr_str: String,
    proxy: RuntimeEventSender,
) -> anyhow::Result<ViewerSessionHandle> {
    let clean_target = target_id_str.trim();
    if clean_target.is_empty() {
        bail!("请输入目标设备的 EndpointId");
    }
    let target_id = parse_endpoint_id(clean_target)
        .context("EndpointId 格式无效（应为 64 位十六进制 Ed25519 公钥）")?;
    if target_id == secret_key.public() {
        bail!("不能连接本机自身的 EndpointId，请填写另一台电脑的 EndpointId");
    }

    let mut target_addr = EndpointAddr::new(target_id);
    let clean_direct = direct_addr_str.trim();
    if !clean_direct.is_empty() {
        let sock: SocketAddr = clean_direct
            .parse()
            .with_context(|| format!("直连地址格式无效（示例 192.0.2.20:4433）：{clean_direct}"))?;
        target_addr = target_addr.with_ip_addr(sock);
    }
    for relay_str in cfg.all_relay_urls() {
        let relay: RelayUrl = relay_str
            .parse()
            .with_context(|| format!("中继 URL 格式无效：{relay_str}"))?;
        target_addr = target_addr.with_relay_url(relay);
    }

    let routes = ViewerRoutes {
        reliable: SessionRoute::new(),
        pointer: SessionRoute::new(),
        control: SessionRoute::new(),
    };
    let task_routes = routes.clone();
    let clipboard = Arc::new(Mutex::new(ViewerClipboard {
        enabled: cfg.enable_clipboard_sync,
        worker: Default::default(),
    }));
    let audio_enabled = Arc::new(AtomicBool::new(cfg.enable_audio));
    let latest_frame = LatestFrameSlot::new();
    let (stop_tx, stop_rx) = watch::channel(false);

    let viewer_cfg = cfg.build_viewer_config();
    let endpoint = Arc::new(std::sync::OnceLock::new());
    let registered = Arc::clone(&endpoint);
    let latest_frame_task = latest_frame.clone();
    let clip_flag_task = Arc::clone(&clipboard);
    let audio_flag_task = Arc::clone(&audio_enabled);
    rt.spawn(async move {
        let result = run_viewer_pipeline(
            registered,
            secret_key,
            shared_endpoint,
            viewer_cfg,
            target_addr,
            task_routes,
            clip_flag_task,
            audio_flag_task,
            latest_frame_task,
            stop_rx,
            proxy.clone(),
        )
        .await;

        let reason = match result {
            Ok(msg) => msg,
            Err(err) => {
                error!(error = %err, "viewer session ended with error");
                format!("连接中断：{err}")
            }
        };
        let _ = proxy.send_event(RuntimeEvent::ViewerDisconnected(reason));
    });

    Ok(ViewerSessionHandle {
        endpoint,
        reliable_tx: routes.reliable,
        pointer_tx: routes.pointer,
        ctrl_cmd_tx: routes.control,
        clipboard,
        audio_enabled,
        latest_frame,
        stop_tx,
    })
}

enum ViewerCycleOutcome {
    /// Seamless Make-Before-Break handover: `new_conn` is already dialed on `switch_event.to_url`.
    HandoverReady {
        new_conn: Box<AetherConnection>,
        switch_event: aether_core::transport::relay_failover::RelaySwitchEvent,
    },
    /// A transport loss after successful session setup. Explicit closes never reach here.
    AutoReconnect { last_reason: String, stable: bool },
    /// Normal exit (user disconnected or non-recoverable failure).
    Finished(String),
}

async fn wait_stop_signal(stop_rx: &mut watch::Receiver<bool>) {
    if *stop_rx.borrow() {
        return;
    }
    loop {
        if stop_rx.changed().await.is_err() || *stop_rx.borrow() {
            return;
        }
    }
}

fn is_intentional_remote_close(conn: &AetherConnection, replacement_ready: bool) -> Option<String> {
    let (code, reason) = conn.application_close_reason()?;
    if code == aether_core::transport::iroh_backend::CLOSE_CODE_UNAUTHORIZED {
        return Some("远端拒绝连接（未在被控端授权列表中）".to_string());
    }
    if matches!(
        code,
        aether_core::transport::iroh_backend::CLOSE_CODE_SESSION_CONFLICT
            | aether_core::transport::iroh_backend::CLOSE_CODE_REPLACED
    ) && !replacement_ready
    {
        return Some("另一条远控连接已接管会话".to_string());
    }
    if is_terminal_peer_close(code, replacement_ready) {
        return Some(if reason.is_empty() {
            "被控端已主动断开连接".to_string()
        } else {
            format!("被控端已主动断开连接（{reason}）")
        });
    }
    None
}

async fn dial_peer_for_handover(
    endpoint: AetherEndpoint,
    base_target: EndpointAddr,
    target_relay_url: String,
    mut stop_rx: watch::Receiver<bool>,
) -> Option<AetherConnection> {
    let parsed_relay = target_relay_url.parse::<RelayUrl>().ok()?;
    let dial_addr = endpoint.peer_addr_with_relay(&base_target, &parsed_relay);
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if *stop_rx.borrow() {
            return None;
        }
        let connect_fut = endpoint.connect(dial_addr.clone());
        let attempt = tokio::select! {
            _ = wait_stop_signal(&mut stop_rx) => return None,
            res = tokio::time::timeout(Duration::from_secs(4), connect_fut) => res,
        };
        if let Ok(Ok(conn)) = attempt {
            return Some(conn);
        }
        tokio::select! {
            _ = wait_stop_signal(&mut stop_rx) => return None,
            _ = tokio::time::sleep(Duration::from_millis(400)) => {}
        }
    }
    None
}

// reason: desktop session orchestration passes distinct atomic/channel handles
#[allow(clippy::too_many_arguments)]
async fn run_viewer_pipeline(
    registered: Arc<std::sync::OnceLock<AetherEndpoint>>,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    viewer_cfg: aether_core::config::ViewerConfig,
    target_addr: EndpointAddr,
    routes: ViewerRoutes,
    clipboard: Arc<Mutex<ViewerClipboard>>,
    audio_enabled: Arc<AtomicBool>,
    latest_frame: LatestFrameSlot,
    mut stop_rx: watch::Receiver<bool>,
    proxy: RuntimeEventSender,
) -> anyhow::Result<String> {
    let owns_endpoint = shared_endpoint.is_none();
    let endpoint = match shared_endpoint {
        Some(ep) => ep,
        None => AetherEndpoint::bind(viewer_cfg.transport.clone(), Some(secret_key)).await?,
    };
    let _ = registered.set(endpoint.clone());
    let lan_only = endpoint.configured_relay_urls().is_empty()
        && target_addr.relay_urls().next().is_none()
        && target_addr.ip_addrs().any(
            |a| matches!(a, SocketAddr::V4(v4) if v4.ip().is_private() || v4.ip().is_loopback()),
        );
    let mut relay_switch_rx = endpoint.subscribe_relay_switches();

    // Track last user session control overrides so they are replayed seamlessly after handover.
    let mut saved_select_display: Option<ControlMessage> = None;
    let mut saved_update_pref: Option<ControlMessage> = None;
    let mut saved_privacy_cmd: Option<ControlMessage> = None;
    let mut saved_input_mode: Option<ControlMessage> = None;
    let mut saved_viewport_resize: Option<ControlMessage> = None;
    let mut pre_connected: Option<AetherConnection> = None;
    let mut is_handover = false;
    let mut pending_post_notice: Option<String> = None;
    let mut retries = 0;
    const MAX_RETRIES: u32 = 3;
    // Every reconnect timer carries a generation. Cancellation, a takeover (a live connection) or
    // a newer schedule invalidates older timers, so a stale timer can never dial.
    let mut reconnect_gate = crate::reconnect::ReconnectGate::new();

    let final_result: anyhow::Result<String> = loop {
        if *stop_rx.borrow() {
            reconnect_gate.invalidate();
            if let Some(stale) = pre_connected.take() {
                stale.close(0, b"user disconnect");
            }
            break Ok("已主动断开连接".to_string());
        }
        if is_handover && pre_connected.is_none() {
            retries += 1;
            let _ = proxy.send_event(RuntimeEvent::ViewerReconnecting(retries));
            // Disconnected: no route is attached, so input is dropped instead of queued.
            routes.detach();
            let generation = reconnect_gate.schedule();
            let delay = crate::reconnect::viewer_reconnect_delay(retries);
            // A live relay switch can wake a pending retry early. Never race a
            // second session against the first or leave a retry timer behind.
            tokio::select! {
                biased;
                _ = wait_stop_signal(&mut stop_rx) => {
                    reconnect_gate.invalidate();
                    break Ok("已主动断开连接".to_string());
                }
                Ok(_) = relay_switch_rx.recv() => {
                    // Early wake: the scheduled timer must not survive it.
                    reconnect_gate.invalidate();
                }
                _ = tokio::time::sleep(delay) => {
                    if !reconnect_gate.accept(generation) {
                        // A superseded or cancelled timer must never start an attempt.
                        continue;
                    }
                }
            }
        }
        let conn = if let Some(ready) = pre_connected.take() {
            ready
        } else {
            let dial_addr = if let Some(active_relay) = endpoint.active_relay_url() {
                endpoint.peer_addr_with_relay(&target_addr, &active_relay)
            } else {
                target_addr.clone()
            };
            let connect_fut = nearby::dial(dial_addr, |addr| endpoint.connect(addr));
            let dial_timeout = Duration::from_secs(match (lan_only, is_handover) {
                (true, true) => 4,
                (true, false) | (false, true) => 8,
                (false, false) => 25,
            });
            tokio::select! {
                biased;
                _ = wait_stop_signal(&mut stop_rx) => break Ok("已取消连接".to_string()),
                res = tokio::time::timeout(dial_timeout, connect_fut) => match res {
                    Ok(Ok(conn)) => conn,
                    _ if is_handover && retries < MAX_RETRIES => continue,
                    Ok(Err(e)) => break Err(e.into()),
                    Err(_) => break Err(anyhow::anyhow!(
                        "连接超时，请确认对方已开启被控服务。同一局域网可重新查找设备，跨网请检查中继。"
                    )),
                }
            }
        };

        reconnect_gate.invalidate();
        let outcome = run_viewer_single_connection(
            &endpoint,
            conn,
            &viewer_cfg,
            &target_addr,
            is_handover,
            pending_post_notice.take(),
            &routes,
            &mut saved_select_display,
            &mut saved_update_pref,
            &mut saved_privacy_cmd,
            &mut saved_input_mode,
            &mut saved_viewport_resize,
            &clipboard,
            &audio_enabled,
            &latest_frame,
            &mut stop_rx,
            &mut relay_switch_rx,
            &proxy,
        )
        .await;

        match outcome {
            Ok(ViewerCycleOutcome::HandoverReady {
                new_conn,
                switch_event,
            }) => {
                if *stop_rx.borrow() {
                    new_conn.close(0, b"user disconnect");
                    break Ok("已主动断开连接".to_string());
                }
                is_handover = true;
                retries = 0;
                pre_connected = Some(*new_conn);
                pending_post_notice = Some(if switch_event.is_primary {
                    "已无感切回优先主中继".to_string()
                } else {
                    format!("已无感切换至备用中继 #{}", switch_event.to_index)
                });
                continue;
            }
            Ok(ViewerCycleOutcome::AutoReconnect {
                last_reason,
                stable,
            }) => {
                if stable {
                    retries = 0;
                }
                if *stop_rx.borrow() {
                    break Ok("已主动断开连接".to_string());
                }
                if retries >= MAX_RETRIES {
                    break Ok(format!("{last_reason}，已尝试重新连接 {MAX_RETRIES} 次"));
                }
                is_handover = true;
            }
            Ok(ViewerCycleOutcome::Finished(reason)) => break Ok(reason),
            Err(_) if is_handover && retries < MAX_RETRIES && !*stop_rx.borrow() => continue,
            Err(err) => break Err(err),
        }
    };

    reconnect_gate.invalidate();
    routes.detach();
    if owns_endpoint {
        endpoint.close().await;
    }
    final_result
}

/// Detaches the input/control routes on *every* exit path of one connection cycle, so input sent
/// while disconnected is dropped immediately instead of being buffered for a later connection.
struct RouteAttachment<'a> {
    routes: &'a ViewerRoutes,
}

impl Drop for RouteAttachment<'_> {
    fn drop(&mut self) {
        self.routes.detach();
    }
}

/// Older hosts restart capture and reset frame IDs on every SelectDisplay.
/// Remember only selections actually queued on this connection.
fn select_viewer_display(
    tx: &mpsc::Sender<ControlMessage>,
    active: &mut Option<u32>,
    display_id: u32,
) {
    if *active != Some(display_id)
        && tx
            .try_send(ControlMessage::SelectDisplay { display_id })
            .is_ok()
    {
        *active = Some(display_id);
    }
}

// reason: internal single-connection viewer cycle sharing persistent router handles across handovers
// reason: desktop session orchestration passes distinct atomic/channel handles
#[allow(clippy::too_many_arguments)]
async fn run_viewer_single_connection(
    endpoint: &AetherEndpoint,
    conn: AetherConnection,
    viewer_cfg: &aether_core::config::ViewerConfig,
    target_addr: &EndpointAddr,
    is_handover: bool,
    post_handover_notice: Option<String>,
    routes: &ViewerRoutes,
    saved_select_display: &mut Option<ControlMessage>,
    saved_update_pref: &mut Option<ControlMessage>,
    saved_privacy_cmd: &mut Option<ControlMessage>,
    saved_input_mode: &mut Option<ControlMessage>,
    saved_viewport_resize: &mut Option<ControlMessage>,
    clipboard: &Arc<Mutex<ViewerClipboard>>,
    audio_enabled: &Arc<AtomicBool>,
    latest_frame: &LatestFrameSlot,
    stop_rx: &mut watch::Receiver<bool>,
    relay_switch_rx: &mut tokio::sync::broadcast::Receiver<
        aether_core::transport::relay_failover::RelaySwitchEvent,
    >,
    proxy: &RuntimeEventSender,
) -> anyhow::Result<ViewerCycleOutcome> {
    let target_id_text = target_addr.id.to_string();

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

    // Bound the application handshake and stream setup on every attempt,
    // including failover where no UI command is awaiting the outcome.
    let setup = async {
        let session = viewer_perform_handshake(&conn, viewer_cfg, caps, None).await?;
        let input = conn.open_reliable_input_stream().await?;
        Ok::<_, aether_core::CoreError>((session, input))
    };
    let setup = tokio::time::timeout(Duration::from_secs(10), setup);
    let (session, input_tx) = tokio::select! {
        biased;
        _ = wait_stop_signal(stop_rx) => {
            conn.close(0, b"user disconnect");
            return Ok(ViewerCycleOutcome::Finished("已主动断开连接".to_string()));
        }
        res = setup => match res {
            Ok(Ok(ready)) => ready,
            Err(_) => {
                conn.close(1, b"handshake timeout");
                bail!("远端没有及时响应会话请求");
            }
            Ok(Err(err)) => {
                if let Some(reason) = is_intentional_remote_close(&conn, false) {
                    return Ok(ViewerCycleOutcome::Finished(reason));
                }
                conn.close(1, b"handshake error");
                if matches!(&err, aether_core::CoreError::Rejected(_)
                    | aether_core::CoreError::IncompatibleCapabilities(_)
                    | aether_core::CoreError::IncompatibleProtocolRange { .. }
                    | aether_core::CoreError::UnsupportedProtocolVersion { .. }) {
                    return Ok(ViewerCycleOutcome::Finished(err.to_string()));
                }
                return Err(err.into());
            }
        }
    };
    if *stop_rx.borrow() {
        conn.close(0, b"user disconnect");
        return Ok(ViewerCycleOutcome::Finished("已主动断开连接".to_string()));
    }
    let connected_at = Instant::now();
    let cycle_rel_rx = routes.reliable.attach();
    let cycle_ptr_rx = routes.pointer.attach();
    let mut ctrl_cmd_rx = routes.control.attach();
    // Zero-queue invariant for this cycle: any exit path detaches the routes.
    let _route_attachment = RouteAttachment { routes };

    let negotiated = session.negotiated;
    let disp_w = session.displays.first().map(|d| d.width).unwrap_or(1920);
    let disp_h = session.displays.first().map(|d| d.height).unwrap_or(1080);

    let info = ViewerSessionInfo {
        host_name: session.host_name.clone(),
        host_id: target_id_text,
        desktop_access: session.desktop_access,
        codec: negotiated.codec,
        bit_depth: negotiated.bit_depth,
        chroma: negotiated.chroma,
        still_rgb_enabled: negotiated.still_rgb_refinement_enabled,
        display_width: disp_w,
        display_height: disp_h,
        displays: session.displays.clone(),
    };
    if !is_handover {
        let _ = proxy.send_event(RuntimeEvent::ViewerConnected(info));
    } else {
        let _ = proxy.send_event(RuntimeEvent::ViewerResumed(info));
        if let Some(notice) = post_handover_notice {
            let _ = proxy.send_event(RuntimeEvent::ViewerHostNotice(0, notice));
        }
    }

    let input_task = spawn_reliable_input_sender(conn.clone(), input_tx, cycle_rel_rx);

    let ptr_task = spawn_pointer_coalescer(conn.clone(), cycle_ptr_rx);

    let (mut ctrl_sender, mut ctrl_receiver) = session.control.split();
    let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::channel::<ControlMessage>(32);
    let mut selected_display = session.displays.first().map(|d| d.display_id);
    if is_handover {
        if let Some(ControlMessage::SelectDisplay { display_id }) = saved_select_display {
            if session.displays.iter().all(|d| d.display_id != *display_id) {
                *saved_select_display = None;
            }
        }
        if let Some(ControlMessage::SelectDisplay { display_id }) = saved_select_display {
            select_viewer_display(&ctrl_out_tx, &mut selected_display, *display_id);
        }
        if let Some(cmd) = saved_update_pref.clone() {
            let _ = ctrl_out_tx.try_send(cmd);
        }
        if let Some(cmd) = saved_privacy_cmd.clone() {
            let _ = ctrl_out_tx.try_send(cmd);
        }
        if let Some(cmd) = saved_input_mode.clone() {
            let _ = ctrl_out_tx.try_send(cmd);
        }
        if let Some(cmd) = saved_viewport_resize.clone() {
            let _ = ctrl_out_tx.try_send(cmd);
        }
        let target_disp = match saved_select_display {
            Some(ControlMessage::SelectDisplay { display_id }) => *display_id,
            _ => session.displays.first().map(|d| d.display_id).unwrap_or(0),
        };
        let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
            display_id: target_disp,
            reason: KeyframeReason::Initial,
        });
    }
    let direct_offer_tx = spawn_viewer_direct_upgrade(conn.clone(), ctrl_out_tx.clone());
    let (clip_tx, mut clip_rx) = mpsc::channel(8);
    let clipboard_sync = {
        let mut state = clipboard.lock().unwrap_or_else(|err| err.into_inner());
        let worker = Arc::new(aether_core::clipboard::spawn_tagged_clipboard_sync(
            state.enabled,
            clip_tx,
        ));
        state.worker = Arc::downgrade(&worker);
        worker
    };
    let audio_player =
        aether_core::audio_out::RemoteAudioPlayer::start(!audio_enabled.load(Ordering::Relaxed));
    let active_worker = Arc::downgrade(&clipboard_sync);
    let ctrl_tx_task = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                cmd = ctrl_out_rx.recv() => match cmd {
                    Some(ControlMessage::ClipboardText(_) | ControlMessage::ClipboardImage(_)) => continue,
                    Some(cmd) => cmd,
                    None => break,
                },
                Some((generation, clip)) = clip_rx.recv() => {
                    if !active_worker.upgrade().is_some_and(|worker| worker.is_current(generation)) {
                        continue;
                    }
                    clip
                }
            };
            if ctrl_sender.send(&msg).await.is_err() {
                break;
            }
        }
    });

    let (decode_tx, decode_rx) = std::sync::mpsc::sync_channel::<EncodedFrame>(16);
    let proxy_dec = proxy.clone();
    let ctrl_out_dec = ctrl_out_tx.clone();
    let latest_frame_dec = latest_frame.clone();
    let dec_in_total = Arc::new(AtomicU64::new(0));
    let dec_out_total = Arc::new(AtomicU64::new(0));
    let dec_none_total = Arc::new(AtomicU64::new(0));
    let dec_pli_total = Arc::new(AtomicU64::new(0));
    let dec_us_window = Arc::new(AtomicU64::new(0));
    let dec_samples_window = Arc::new(AtomicU64::new(0));
    let dec_in_t = Arc::clone(&dec_in_total);
    let dec_out_t = Arc::clone(&dec_out_total);
    let dec_none_t = Arc::clone(&dec_none_total);
    let dec_pli_t = Arc::clone(&dec_pli_total);
    let dec_us_t = Arc::clone(&dec_us_window);
    let dec_samples_t = Arc::clone(&dec_samples_window);
    let decoder_stop = Arc::new(AtomicBool::new(false));
    let decoder_stop_push = Arc::clone(&decoder_stop);
    let decoder_stop_loop = Arc::clone(&decoder_stop);
    let push_latest = move |display_id: u32, handle: NativeFrameHandle| {
        if decoder_stop_push.load(Ordering::Acquire) {
            return;
        }
        if latest_frame_dec.push_display(display_id, handle) {
            let _ = proxy_dec.send_event(RuntimeEvent::ViewerVideoFrameReady);
        }
    };
    let (decoder_error, mut decoder_errors) = mpsc::channel::<String>(1);
    let decoder_join = std::thread::Builder::new()
        .name("aether-desk-decoder".to_string())
        .spawn(move || {
            #[cfg(target_os = "windows")]
            let mut decoder = match MfD3d11VideoDecoder::new(
                negotiated.codec,
                negotiated.bit_depth,
                disp_w,
                disp_h,
            ) {
                Ok(d) => Some(d),
                Err(e) => {
                    error!(error = %e, "failed to initialize Windows MF D3D11 decoder");
                    let _ = decoder_error.try_send("本机无法启动 Windows MF D3D11 视频解码器，请检查硬件支持或切换编码后重连。".into());
                    return;
                }
            };
            #[cfg(target_os = "macos")]
            // The desktop WebView consumes byte planes. A native CVPixelBuffer can
            // only be imported by the Metal renderer used in the standalone viewer.
            let mut decoder = match MacVideoDecoder::new_cpu_readback(negotiated.codec, negotiated.bit_depth) {
                Ok(d) => Some(d),
                Err(e) => {
                    error!(error = %e, "failed to initialize macOS VideoToolbox decoder");
                    let _ = decoder_error.try_send("本机无法启动 macOS VideoToolbox 视频解码器，请检查硬件支持或切换编码后重连。".into());
                    return;
                }
            };

            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let _ = decoder_error;
            let mut decoded_count = 0u64;
            let mut sequencer = VideoFrameSequencer::default();
            let mut consecutive_none = 0u32;
            let mut last_dec_pli = Instant::now() - Duration::from_secs(1);
            loop {
                if decoder_stop_loop.load(Ordering::Acquire) {
                    break;
                }
                let incoming = match decode_rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(frame) => Some(frame),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if decoder_stop_loop.load(Ordering::Acquire) {
                    break;
                }
                let now = Instant::now();
                let outcome = if let Some(raw_enc) = incoming {
                    sequencer.push(raw_enc, now)
                } else {
                    if let Some(disp) = sequencer.poll_gap_timeout(now) {
                        if last_dec_pli.elapsed() >= Duration::from_millis(350) {
                            last_dec_pli = now;
                            dec_pli_t.fetch_add(1, Ordering::Relaxed);
                            let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                display_id: disp,
                                reason: KeyframeReason::PacketLoss,
                            });
                        }
                    }
                    continue;
                };
                if let Some(disp) = outcome.request_pli_display {
                    if last_dec_pli.elapsed() >= Duration::from_millis(350) {
                        last_dec_pli = now;
                        dec_pli_t.fetch_add(1, Ordering::Relaxed);
                        let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                            display_id: disp,
                            reason: KeyframeReason::PacketLoss,
                        });
                    }
                }
                if outcome.display_changed {
                    consecutive_none = 0;
                    #[cfg(target_os = "windows")]
                    if let Some(dec) = &mut decoder {
                        dec.flush();
                    }
                }
                for enc in outcome.ready {
                    if decoder_stop_loop.load(Ordering::Acquire) {
                        break;
                    }
                    dec_in_t.fetch_add(1, Ordering::Relaxed);

                    if decoded_count == 0 {
                        info!(
                            frame_id = enc.frame_id,
                            bytes = enc.payload.len(),
                            is_keyframe = enc.is_keyframe,
                            codec = ?enc.codec,
                            bit_depth = ?enc.bit_depth,
                            "viewer received encoded frame for decoding"
                        );
                    }
                    #[cfg(target_os = "windows")]
                    if let Some(dec) = &mut decoder {
                        let dec_t0 = Instant::now();
                        match dec.decode(&enc) {
                            Ok(Some(handle)) => {
                                let dec_us = dec_t0.elapsed().as_micros() as u64;
                                dec_us_t.fetch_add(dec_us, Ordering::Relaxed);
                                dec_samples_t.fetch_add(1, Ordering::Relaxed);
                                if consecutive_none >= 2 {
                                    info!(
                                        frame_id = enc.frame_id,
                                        is_keyframe = enc.is_keyframe,
                                        stalled_frames = consecutive_none,
                                        "MF decoder recovered output"
                                    );
                                }
                                consecutive_none = 0;
                                decoded_count += 1;
                                dec_out_t.fetch_add(1, Ordering::Relaxed);
                                if decoded_count == 1 {
                                    info!(frame_id = enc.frame_id, "decoded first GPU video frame");
                                }
                                push_latest(enc.display_id, handle);
                                while let Ok(Some(extra)) = dec.drain_next_frame() {
                                    decoded_count += 1;
                                    dec_out_t.fetch_add(1, Ordering::Relaxed);
                                    push_latest(enc.display_id, extra);
                                }
                            }
                            Ok(None) => {
                                consecutive_none = consecutive_none.saturating_add(1);
                                dec_none_t.fetch_add(1, Ordering::Relaxed);
                                if consecutive_none >= 2
                                    && last_dec_pli.elapsed() >= Duration::from_millis(400)
                                {
                                    last_dec_pli = Instant::now();
                                    dec_pli_t.fetch_add(1, Ordering::Relaxed);
                                    warn!(
                                        frame_id = enc.frame_id,
                                        is_keyframe = enc.is_keyframe,
                                        consecutive_none,
                                        "MF decoder returned no output for consecutive frames; requesting PLI"
                                    );
                                    let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                        display_id: enc.display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                            Err(e) => {
                                warn!(error = %e, frame_id = enc.frame_id, "MF decode error; requesting PLI");
                                if last_dec_pli.elapsed() >= Duration::from_millis(300) {
                                    last_dec_pli = Instant::now();
                                    dec_pli_t.fetch_add(1, Ordering::Relaxed);
                                    let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                        display_id: enc.display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                        }
                    }
                    #[cfg(target_os = "macos")]
                    if let Some(dec) = &mut decoder {
                        let dec_t0 = Instant::now();
                        match dec.decode(&enc) {
                            Ok(Some(handle)) => {
                                let dec_us = dec_t0.elapsed().as_micros() as u64;
                                dec_us_t.fetch_add(dec_us, Ordering::Relaxed);
                                dec_samples_t.fetch_add(1, Ordering::Relaxed);
                                if consecutive_none >= 2 {
                                    info!(
                                        frame_id = enc.frame_id,
                                        is_keyframe = enc.is_keyframe,
                                        stalled_frames = consecutive_none,
                                        "VideoToolbox decoder recovered output"
                                    );
                                }
                                consecutive_none = 0;
                                decoded_count += 1;
                                dec_out_t.fetch_add(1, Ordering::Relaxed);
                                if decoded_count == 1 {
                                    info!(frame_id = enc.frame_id, "decoded first VideoToolbox frame for WebView");
                                }
                                push_latest(enc.display_id, handle);
                            }
                            Ok(None) => {
                                consecutive_none = consecutive_none.saturating_add(1);
                                dec_none_t.fetch_add(1, Ordering::Relaxed);
                                if consecutive_none >= 2
                                    && last_dec_pli.elapsed() >= Duration::from_millis(400)
                                {
                                    last_dec_pli = Instant::now();
                                    dec_pli_t.fetch_add(1, Ordering::Relaxed);
                                    warn!(
                                        frame_id = enc.frame_id,
                                        is_keyframe = enc.is_keyframe,
                                        consecutive_none,
                                        "VideoToolbox decoder returned no output for consecutive frames; requesting PLI"
                                    );
                                    let _ = ctrl_out_dec.try_send(ControlMessage::RequestKeyframe {
                                        display_id: enc.display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                            Err(e) => {
                                warn!(error = %e, frame_id = enc.frame_id, "VideoToolbox decode error; requesting PLI");
                                if last_dec_pli.elapsed() >= Duration::from_millis(300) {
                                    last_dec_pli = Instant::now();
                                    dec_pli_t.fetch_add(1, Ordering::Relaxed);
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
                            &push_latest,
                            &ctrl_out_dec,
                            &mut last_dec_pli,
                            disp_w,
                            disp_h,
                            &mut decoded_count,
                            &mut consecutive_none,
                            &dec_out_t,
                            &dec_none_t,
                            &dec_us_t,
                            &dec_samples_t,
                        );
                    }
                }
            }
        })?;

    // Accept uni-streams and read each stream concurrently (bounded to 16) so a slow baseline
    // relay frame stream can NEVER block a newly promoted 12 ms direct-QUIC keyframe stream!
    let (uni_tx, mut uni_rx) = mpsc::channel::<IncomingUniChannel>(32);
    let conn_uni = conn.clone();
    let uni_rx_task = tokio::spawn(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(16));
        loop {
            match conn_uni.accept_raw_uni().await {
                Ok(recv) => {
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
                Err(e) => {
                    warn!(error = %e, "viewer uni-stream acceptor ended");
                    break;
                }
            }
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
    let mut window_bytes = 0u64;
    let mut last_decode_ms = 0.0f32;
    let mut total_uni_frames = 0u64;
    let mut total_dgram_frames = 0u64;
    let mut total_lost_frames = 0u64;
    let mut fec_recoveries = 0u32;
    let mut still_frames = 0u32;
    let mut fps_window_start = Instant::now();
    let mut last_diag_log = Instant::now();
    let mut last_peer_activity = Instant::now();
    let private_hint = target_addr
        .ip_addrs()
        .any(|a| matches!(a, SocketAddr::V4(v4) if v4.ip().is_private() || v4.ip().is_loopback()));
    let mut last_rtt_ms = 0.0f32;
    let mut queue_delay_tracker = aether_core::media::adaptive::DelayGradientTracker::default();
    let mut last_pli_sent = Instant::now() - Duration::from_secs(1);
    let mut end_reason = "远端已关闭会话".to_string();
    let mut cycle_outcome: Option<ViewerCycleOutcome> = None;
    let (handover_tx, mut handover_rx) = mpsc::channel::<(
        AetherConnection,
        aether_core::transport::relay_failover::RelaySwitchEvent,
    )>(1);
    let mut handover_task: Option<tokio::task::JoinHandle<()>> = None;

    loop {
        tokio::select! {
            _ = wait_stop_signal(stop_rx) => {
                end_reason = "已主动断开连接".to_string();
                conn.close(0, b"user disconnect");
                cycle_outcome = Some(ViewerCycleOutcome::Finished(end_reason.clone()));
                break;
            }
            Some(message) = decoder_errors.recv() => {
                conn.close(0, b"decoder unavailable");
                cycle_outcome = Some(ViewerCycleOutcome::Finished(message));
                break;
            }
            Ok(sw) = relay_switch_rx.recv() => {
                let metrics = conn.link_metrics(0.0);
                if metrics.path_mode == PathMode::DirectP2p {
                    info!(
                        to = %sw.to_url,
                        is_primary = sw.is_primary,
                        "relay switched while on DirectP2p; keeping live direct connection untouched"
                    );
                } else {
                    let msg = if sw.is_primary {
                        "高优先级主中继已恢复，正在无感切回…".to_string()
                    } else {
                        format!("主中继异常，正在无感切至备用中继 #{}…", sw.to_index)
                    };
                    let _ = proxy.send_event(RuntimeEvent::ViewerHostNotice(0, msg));
                    if let Some(prev) = handover_task.take() {
                        prev.abort();
                    }
                    let ep_c = endpoint.clone();
                    let addr_c = target_addr.clone();
                    let stop_c = stop_rx.clone();
                    let h_tx = handover_tx.clone();
                    let to_url = sw.to_url.clone();
                    handover_task = Some(tokio::spawn(async move {
                        if let Some(new_conn) =
                            dial_peer_for_handover(ep_c, addr_c, to_url, stop_c).await
                        {
                            let _ = h_tx.send((new_conn, sw)).await;
                        }
                    }));
                }
            }
            Some((new_conn, sw)) = handover_rx.recv() => {
                info!(
                    to = %sw.to_url,
                    is_primary = sw.is_primary,
                    "Make-Before-Break handover connection established; swapping active relay stream"
                );
                cycle_outcome = Some(ViewerCycleOutcome::HandoverReady {
                    new_conn: Box::new(new_conn),
                    switch_event: sw,
                });
                break;
            }
            _ = ping_interval.tick() => {
                ping_seq = ping_seq.wrapping_add(1);
                let now = now_us();
                let _ = conn.send_ping_probe(ping_seq, now, &PingProbePayload {
                    probe_id: ping_seq,
                    is_reply: false,
                    sender_timestamp_us: now,
                    echoed_timestamp_us: 0,
                });
                if ping_seq.is_multiple_of(4) {
                    let _ = ctrl_out_tx.try_send(ControlMessage::Heartbeat {
                        unix_ms: now / 1000,
                    });
                }
                // A static desktop still replies to the 500 ms ping. Require six
                // missed replies on a local direct path and allow extra time on relays.
                let silence = if private_hint && conn.link_metrics(0.0).path_mode == PathMode::DirectP2p {
                    Duration::from_secs(3)
                } else {
                    Duration::from_secs(8)
                };
                if last_peer_activity.elapsed() >= silence {
                    warn!(?silence, "viewer liveness watchdog triggered");
                    end_reason = "远端连接超时无响应（网络切换或对方休眠）".to_string();
                    break;
                }

                let elapsed = fps_window_start.elapsed().as_secs_f32();
                if elapsed >= 0.9 {
                    let fps = (frame_count as f32) / elapsed;
                    let bitrate_kbps = ((window_bytes as f32) * 8.0) / (elapsed * 1000.0);
                    let dec_us = dec_us_window.swap(0, Ordering::Relaxed);
                    let dec_n = dec_samples_window.swap(0, Ordering::Relaxed);
                    if dec_n > 0 {
                        last_decode_ms = (dec_us as f32 / dec_n as f32) / 1000.0;
                    }
                    let loss_pct = reassembler.take_window_loss_pct();
                    let metrics = conn.link_metrics(loss_pct);
                    let rtt_ms = if last_rtt_ms > 0.0 { last_rtt_ms } else { metrics.rtt_ms };
                    let _ = ctrl_out_tx.try_send(ControlMessage::Telemetry(TelemetrySnapshot {
                        path_mode: metrics.path_mode,
                        delivery_mode: metrics.delivery_mode,
                        rtt_ms,
                        queuing_delay_ms: queue_delay_tracker.queuing_delay_ms(),
                        packet_loss_pct: loss_pct,
                        encode_ms: 0.0,
                        decode_ms: last_decode_ms,
                        fps,
                        bitrate_kbps: bitrate_kbps.round() as u32,
                    }));
                    let _ = proxy.send_event(RuntimeEvent::ViewerTelemetry(ViewerLiveTelemetry {
                        path_mode: metrics.path_mode,
                        delivery_mode: metrics.delivery_mode,
                        rtt_ms,
                        fps,
                        bitrate_kbps,
                        decode_ms: last_decode_ms,
                        packet_loss_pct: loss_pct,
                        fec_recoveries,
                        still_frames,
                    }));
                    if last_diag_log.elapsed() >= Duration::from_secs(5) {
                        last_diag_log = Instant::now();
                        info!(
                            path = ?metrics.path_mode,
                            rtt_ms = format!("{rtt_ms:.1}"),
                            fps = format!("{fps:.1}"),
                            bitrate_kbps = format!("{bitrate_kbps:.1}"),
                            decode_ms = format!("{last_decode_ms:.1}"),
                            loss_pct = format!("{loss_pct:.2}"),
                            dgram_frames = total_dgram_frames,
                            uni_frames = total_uni_frames,
                            lost_frames = total_lost_frames,
                            dec_in = dec_in_total.load(Ordering::Relaxed),
                            dec_out = dec_out_total.load(Ordering::Relaxed),
                            dec_none = dec_none_total.load(Ordering::Relaxed),
                            pli = dec_pli_total.load(Ordering::Relaxed),
                            "viewer video pipeline telemetry"
                        );
                    }
                    frame_count = 0;
                    window_bytes = 0;
                    fps_window_start = Instant::now();
                }
            }
            dg = conn.read_datagram() => {
                let Ok(raw) = dg else {
                    end_reason = "远端连接已断开".to_string();
                    break;
                };
                last_peer_activity = Instant::now();
                let Ok((hdr, body)) = DatagramHeader::decode(raw.clone()) else { continue };
                match hdr.kind {
                    DatagramKind::AudioFrame => {
                        window_bytes = window_bytes.saturating_add(raw.len() as u64);
                        if let Some(player) = &audio_player {
                            player.set_muted(!audio_enabled.load(Ordering::Relaxed));
                            player.push_encoded_packet(&body);
                        }
                    }
                    DatagramKind::VideoShard => {
                        window_bytes = window_bytes.saturating_add(raw.len() as u64);
                        match reassembler.push_datagram(raw, Instant::now()) {
                            Ok(ReassembleOutcome::Completed { frame, lost_frames }) => {
                                if !lost_frames.is_empty() {
                                    total_lost_frames += lost_frames.len() as u64;
                                }
                                if !lost_frames.is_empty() && last_pli_sent.elapsed() >= Duration::from_millis(250) {
                                    last_pli_sent = Instant::now();
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: frame.display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                                frame_count += 1;
                                total_dgram_frames += 1;
                                if frame.recovered_with_fec {
                                    fec_recoveries += 1;
                                }
                                let disp_id = frame.display_id;
                                if decode_tx.try_send(EncodedFrame {
                                    frame_id: frame.frame_id,
                                    display_id: disp_id,
                                    codec: frame.codec,
                                    chroma: frame.chroma,
                                    bit_depth: frame.bit_depth,
                                    is_keyframe: frame.is_keyframe,
                                    timestamp_us: frame.timestamp_us,
                                    encode_us: 0,
                                    payload: frame.payload,
                                }).is_err() && last_pli_sent.elapsed() >= Duration::from_millis(250) {
                                    last_pli_sent = Instant::now();
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: disp_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                            Ok(ReassembleOutcome::Incomplete { lost_frames }) => {
                                if !lost_frames.is_empty() {
                                    total_lost_frames += lost_frames.len() as u64;
                                }
                                if !lost_frames.is_empty() && last_pli_sent.elapsed() >= Duration::from_millis(250) {
                                    last_pli_sent = Instant::now();
                                    let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                        display_id: lost_frames[0].display_id,
                                        reason: KeyframeReason::PacketLoss,
                                    });
                                }
                            }
                            Err(_) => {}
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
                last_peer_activity = Instant::now();
                match uni {
                    IncomingUniChannel::VideoFrame { header, payload } => {
                        window_bytes = window_bytes.saturating_add(payload.len() as u64);
                        frame_count += 1;
                        total_uni_frames += 1;
                        if total_uni_frames == 1 {
                            info!(
                                frame_id = header.frame_id,
                                bytes = payload.len(),
                                is_keyframe = header.is_keyframe,
                                path = ?conn.link_metrics(0.0).path_mode,
                                "viewer received first reliable-stream video frame"
                            );
                        }
                        if decode_tx.try_send(EncodedFrame {
                            frame_id: header.frame_id,
                            display_id: header.display_id,
                            codec: header.codec,
                            chroma: header.chroma,
                            bit_depth: header.bit_depth,
                            is_keyframe: header.is_keyframe,
                            timestamp_us: header.timestamp_us,
                            encode_us: header.encode_us,
                            payload,
                        }).is_err() && last_pli_sent.elapsed() >= Duration::from_millis(250) {
                            last_pli_sent = Instant::now();
                            let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                                display_id: header.display_id,
                                reason: KeyframeReason::PacketLoss,
                            });
                        }
                    }
                    IncomingUniChannel::StillRefinement(still) => {
                        let still_bytes: u64 =
                            still.tiles.iter().map(|t| t.data.len() as u64).sum();
                        window_bytes = window_bytes.saturating_add(still_bytes);
                        still_frames += 1;
                        let _ = proxy.send_event(RuntimeEvent::ViewerStillRefinement(still));
                    }
                    IncomingUniChannel::CancelledVideoFrame | IncomingUniChannel::ReliableInput(_) => {}
                }
            }
            maybe_cmd = ctrl_cmd_rx.recv() => {
                if let Some(cmd) = maybe_cmd {
                    match &cmd {
                        ControlMessage::SelectDisplay { display_id } => {
                            *saved_select_display = Some(cmd.clone());
                            select_viewer_display(&ctrl_out_tx, &mut selected_display, *display_id);
                            continue;
                        }
                        ControlMessage::UpdatePreference(_) => *saved_update_pref = Some(cmd.clone()),
                        ControlMessage::SetPrivacyScreen(_) => *saved_privacy_cmd = Some(cmd.clone()),
                        ControlMessage::SetInputMode { .. } => *saved_input_mode = Some(cmd.clone()),
                        ControlMessage::ViewerViewportResize { .. } => {
                            *saved_viewport_resize = Some(cmd.clone())
                        }
                        _ => {}
                    }
                    if let Some(player) = &audio_player {
                        player.set_muted(!audio_enabled.load(Ordering::Relaxed));
                    }
                    let _ = ctrl_out_tx.try_send(cmd);
                }
            }
            maybe_ctrl = ctrl_rx.recv() => {
                last_peer_activity = Instant::now();
                match maybe_ctrl {
                    Some(Some(ControlMessage::DirectUpgradeOffer(host_offer))) => {
                        let _ = direct_offer_tx.try_send(host_offer);
                    }
                    Some(Some(ControlMessage::CursorUpdate(cursor))) => {
                        let _ = proxy.send_event(RuntimeEvent::ViewerCursorUpdate(cursor));
                    }
                    Some(Some(ControlMessage::PrivacyScreenState(st))) => {
                        let _ = proxy.send_event(RuntimeEvent::ViewerPrivacyState(st));
                    }
                    Some(Some(ControlMessage::DisplaysUpdated(displays))) => {
                        // A virtual display can become active independently of this viewer.
                        selected_display = None;
                        let _ = proxy.send_event(RuntimeEvent::ViewerDisplaysUpdated(displays));
                    }
                    Some(Some(ControlMessage::HostNotice { level, message })) => {
                        let _ = proxy.send_event(RuntimeEvent::ViewerHostNotice(level, message));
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

    // Immediately detach input channels (guard drop) and only then wait for teardown, so no stale
    // input or video frames from this connection can leak into a subsequent session or handover
    // connection, and no input can queue behind the teardown waits.
    drop(_route_attachment);
    decoder_stop.store(true, Ordering::Release);
    drop(decode_tx);
    let _ = tokio::task::spawn_blocking(move || {
        let _ = decoder_join.join();
    })
    .await;

    let _ = latest_frame.take();

    // Order-2 handover race guard: if Host replaced our old session just before `handover_task`
    // delivered the newly dialed connection B, briefly wait for `handover_rx` instead of aborting B.
    let had_handover_in_flight = handover_task.is_some();
    if cycle_outcome.is_none() && had_handover_in_flight && !*stop_rx.borrow() {
        tokio::select! {
            _ = wait_stop_signal(stop_rx) => {
                cycle_outcome = Some(ViewerCycleOutcome::Finished("已主动断开连接".to_string()));
            }
            maybe_ready = tokio::time::timeout(Duration::from_millis(500), handover_rx.recv()) => {
                if let Ok(Some((new_conn, sw))) = maybe_ready {
                    cycle_outcome = Some(ViewerCycleOutcome::HandoverReady {
                        new_conn: Box::new(new_conn),
                        switch_event: sw,
                    });
                }
            }
        }
    }

    if let Some(t) = handover_task.take() {
        t.abort();
    }
    ctrl_tx_task.abort();
    uni_rx_task.abort();
    ctrl_rx_task.abort();
    input_task.abort();
    ptr_task.abort();
    // A queued connection never overrides cancellation, revocation or a host stop.
    let ready = matches!(
        &cycle_outcome,
        Some(ViewerCycleOutcome::HandoverReady { .. })
    );
    if let Some(reason) = is_intentional_remote_close(&conn, ready) {
        return Ok(ViewerCycleOutcome::Finished(reason));
    }
    if let Some(ViewerCycleOutcome::HandoverReady { new_conn, .. }) = &cycle_outcome {
        if *stop_rx.borrow() {
            new_conn.close(0, b"user disconnect");
            return Ok(ViewerCycleOutcome::Finished("已主动断开连接".to_string()));
        }
        if let Some(reason) = is_intentional_remote_close(new_conn, false) {
            return Ok(ViewerCycleOutcome::Finished(reason));
        }
        conn.close(0, b"relay handover");
    }
    if let Some(outcome) = cycle_outcome {
        return Ok(outcome);
    }
    if !*stop_rx.borrow() {
        conn.close(1, b"transport interrupted");
        return Ok(ViewerCycleOutcome::AutoReconnect {
            last_reason: end_reason,
            stable: connected_at.elapsed() >= Duration::from_secs(10)
                && total_uni_frames + total_dgram_frames > 0,
        });
    }
    Ok(ViewerCycleOutcome::Finished(end_reason))
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

/// Concurrently probe all saved hosts over lightweight tunnel `Ping` to populate Device Card
/// live Online/Offline badges and RTT ms without interfering with active sessions.
pub fn spawn_saved_hosts_online_probe(
    rt: &Handle,
    secret_key: SecretKey,
    shared_endpoint: Option<AetherEndpoint>,
    cfg: AppConfig,
    proxy: RuntimeEventSender,
) -> Option<tokio::sync::oneshot::Sender<()>> {
    if cfg.saved_hosts.is_empty() {
        return None;
    }
    let hosts = cfg.saved_hosts.clone();
    let transport = cfg.build_transport_config(false);
    let all_relays = cfg.all_relay_urls();
    // Retain the sender until the next foreground action. Its drop cancels
    // all outstanding peer probes but never closes a borrowed host or viewer.
    let (keep, mut stop) = tokio::sync::oneshot::channel();
    rt.spawn(async move {
        let owns_ep = shared_endpoint.is_none();
        let ep = match shared_endpoint {
            Some(e) => e,
            None => match AetherEndpoint::bind(transport, Some(secret_key)).await {
                Ok(e) => e,
                Err(_) => return,
            },
        };
        let mut tasks = tokio::task::JoinSet::new();
        for host in hosts {
            let ep_c = ep.clone();
            let proxy_c = proxy.clone();
            let relays_c = all_relays.clone();
            tasks.spawn(async move {
                let Ok(target_id) = parse_endpoint_id(host.id.trim()) else {
                    return;
                };
                let mut addr = EndpointAddr::new(target_id);
                if let Ok(sock) = host.direct_addr.trim().parse::<SocketAddr>() {
                    addr = addr.with_ip_addr(sock);
                }
                for relay_s in &relays_c {
                    if let Ok(r) = relay_s.parse::<RelayUrl>() {
                        addr = addr.with_relay_url(r);
                    }
                }
                let dial = nearby::dial(addr, |hint| ep_c.connect_tunnel(hint));
                match tokio::time::timeout(Duration::from_secs(6), dial).await {
                    Ok(Ok(conn)) => {
                        let client = aether_core::tunnel::TunnelClient::new(conn);
                        let metrics = client.link_metrics();
                        let (rtt_ms, os, privacy_active) =
                            match tokio::time::timeout(Duration::from_secs(3), client.ping()).await
                            {
                                Ok(Ok((pong, rtt))) => (
                                    Some(rtt),
                                    Some(format!("{:?}", pong.os)),
                                    pong.privacy_active,
                                ),
                                _ => (None, None, false),
                            };
                        client.close();
                        let _ = proxy_c.send_event(RuntimeEvent::HostOnlineProbeResult {
                            id: host.id,
                            online: rtt_ms.is_some(),
                            rtt_ms,
                            os,
                            path_mode: rtt_ms.map(|_| metrics.path_mode),
                            privacy_active,
                        });
                    }
                    _ => {
                        let _ = proxy_c.send_event(RuntimeEvent::HostOnlineProbeResult {
                            id: host.id,
                            online: false,
                            rtt_ms: None,
                            os: None,
                            path_mode: None,
                            privacy_active: false,
                        });
                    }
                }
            });
        }
        while !tasks.is_empty() {
            tokio::select! {
                biased;
                _ = &mut stop => {
                    tasks.shutdown().await;
                    break;
                }
                _ = tasks.join_next() => {}
            }
        }
        if owns_ep {
            ep.close().await;
        }
    });
    Some(keep)
}

/// Parameters for uploading a file dropped onto the Remote Desktop viewport.
pub struct DesktopDropUploadRequest {
    pub secret_key: SecretKey,
    pub shared_endpoint: Option<AetherEndpoint>,
    pub cfg: AppConfig,
    pub target_id_str: String,
    pub direct_addr_str: String,
    pub local_path: PathBuf,
}

/// Upload a file dropped directly onto the Remote Desktop viewport to the remote Host's `~/Desktop`.
pub fn spawn_desktop_file_drop_upload(
    rt: &Handle,
    req: DesktopDropUploadRequest,
    proxy: RuntimeEventSender,
) {
    let DesktopDropUploadRequest {
        secret_key,
        shared_endpoint,
        cfg,
        target_id_str,
        direct_addr_str,
        local_path,
    } = req;
    rt.spawn(async move {
        let file_name = local_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "uploaded.bin".into());
        let remote_path = format!("~/Desktop/{file_name}");
        let Ok(target_id) = parse_endpoint_id(target_id_str.trim()) else {
            let _ = proxy.send_event(RuntimeEvent::DesktopDropUploadResult {
                ok: false,
                message: "拖拽上传失败：目标 EndpointId 无效".into(),
            });
            return;
        };
        let mut addr = EndpointAddr::new(target_id);
        if let Ok(sock) = direct_addr_str.trim().parse::<SocketAddr>() {
            addr = addr.with_ip_addr(sock);
        }
        for relay_s in cfg.all_relay_urls() {
            if let Ok(r) = relay_s.parse::<RelayUrl>() {
                addr = addr.with_relay_url(r);
            }
        }
        let owns_ep = shared_endpoint.is_none();
        let ep = match shared_endpoint {
            Some(e) => e,
            None => match AetherEndpoint::bind(cfg.build_transport_config(false), Some(secret_key))
                .await
            {
                Ok(e) => e,
                Err(e) => {
                    let _ = proxy.send_event(RuntimeEvent::DesktopDropUploadResult {
                        ok: false,
                        message: format!("拖拽上传失败：{e}"),
                    });
                    return;
                }
            },
        };
        let res = match tokio::time::timeout(Duration::from_secs(12), ep.connect_tunnel(addr)).await
        {
            Ok(Ok(conn)) => {
                let client = aether_core::tunnel::TunnelClient::new(conn);
                let r = client
                    .push_file(&local_path, remote_path.clone(), true, |_, _| {})
                    .await;
                client.close();
                r
            }
            Ok(Err(e)) => Err(aether_core::CoreError::Transport(e)),
            Err(_) => Err(aether_core::CoreError::Tunnel("隧道连接超时".into())),
        };
        if owns_ep {
            ep.close().await;
        }
        match res {
            Ok(_) => {
                let _ = proxy.send_event(RuntimeEvent::DesktopDropUploadResult {
                    ok: true,
                    message: format!("已拖拽上传至远端桌面：{remote_path}"),
                });
            }
            Err(e) => {
                let _ = proxy.send_event(RuntimeEvent::DesktopDropUploadResult {
                    ok: false,
                    message: format!("拖拽上传失败：{e}"),
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_the_same_display_does_not_restart_capture() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut active = Some(3);
        select_viewer_display(&tx, &mut active, 3);
        assert!(rx.try_recv().is_err());
        select_viewer_display(&tx, &mut active, 7);
        select_viewer_display(&tx, &mut active, 3);
        assert_eq!(
            active,
            Some(7),
            "a full queue must not suppress a later retry"
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(ControlMessage::SelectDisplay { display_id: 7 })
        ));
        select_viewer_display(&tx, &mut active, 7);
        assert!(rx.try_recv().is_err());
        select_viewer_display(&tx, &mut active, 3);
        assert!(matches!(
            rx.try_recv(),
            Ok(ControlMessage::SelectDisplay { display_id: 3 })
        ));
    }

    #[tokio::test]
    async fn host_handle_peer_permission_narrowing_revokes_active_desktop_session() {
        use aether_core::protocol::tunnel::PeerPermissions;
        use aether_core::transport::session::TransportConfig;

        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        let host_conn = host_res.unwrap();
        let _client_conn = client_res.unwrap();

        let audit_dir =
            std::env::temp_dir().join(format!("ad-host-handle-acl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&audit_dir);
        std::fs::create_dir_all(&audit_dir).unwrap();
        let audit_path = audit_dir.join("audit.jsonl");
        let (stop_tx, _stop_rx) = watch::channel(false);
        let handle = HostHandle {
            stop_tx,
            shared_endpoint: Arc::new(Mutex::new(None)),
            tunnel_caps: Arc::new(RwLock::new(TunnelCapabilities::default())),
            allow_power: Arc::new(AtomicBool::new(false)),
            peer_acl: Arc::new(RwLock::new(PeerAcl::from_entries(&[]))),
            desktop_sessions: Arc::new(DesktopSessionRegistry::new()),
            default_privacy: Arc::new(RwLock::new(PrivacyScreenConfig::default())),
            privacy: PrivacyCurtainController::new(),
            audit_logger: AuditLogger::new(audit_path.clone()),
        };
        {
            let mut acl = handle.peer_acl.write().unwrap();
            acl.insert(&client_id, PeerPermissions::default(), None);
        }
        let authorized = handle
            .desktop_sessions
            .install_session_authorized(
                &handle.peer_acl,
                aether_core::app_config::now_unix_secs(),
                &client_id,
                host_conn,
            )
            .expect("authorized peer installs desktop session");
        let sid = authorized.session_id;
        let mut stop_rx = authorized.stop_rx;
        assert_eq!(handle.desktop_sessions.active_session_id(), Some(sid));
        assert!(handle.is_active_input_allowed());

        let path = audit_dir.join("config.json");
        assert!(handle
            .save_local_pairing(&AppConfig::default(), &path)
            .is_err());
        assert!(
            !path.exists(),
            "active desktop must not approve even with stale UI status"
        );
        handle.set_peer_permissions(&[PeerEntry {
            id: client_id.clone(),
            label: "client".into(),
            permissions: PeerPermissions::view_only(),
            expires_at_unix: None,
            bound_nic_mac: None,
            granted_at_unix: None,
            extra_fields: Default::default(),
            permissions_extra_fields: Default::default(),
        }]);
        assert!(handle.desktop_sessions.active_session_id().is_none());
        assert!(handle.desktop_sessions.active_view_only_flag().is_none());
        stop_rx.changed().await.unwrap();
        assert_eq!(*stop_rx.borrow(), DesktopSessionState::Stopped);
        assert!(handle.audit_logger.read_recent(20).iter().any(|e| e.action
            == "desktop_access_revoked"
            && !e.allowed
            && e.peer_id.starts_with("peer#")
            && !e.peer_id.contains(&client_id)));

        client_ep.close().await;
        host_ep.close().await;
        let _ = std::fs::remove_dir_all(&audit_dir);
    }

    #[tokio::test]
    async fn host_loop_authorization_tick_terminates_expired_authorized_desktop_session() {
        use aether_core::protocol::tunnel::PeerPermissions;
        use aether_core::transport::session::TransportConfig;

        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        let host_conn = host_res.unwrap();
        let client_conn = client_res.unwrap();

        let audit_dir =
            std::env::temp_dir().join(format!("ad-host-loop-tick-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&audit_dir);
        std::fs::create_dir_all(&audit_dir).unwrap();
        let audit_path = audit_dir.join("audit.jsonl");
        let peer_acl = Arc::new(RwLock::new(PeerAcl::default()));
        {
            let mut acl = peer_acl.write().unwrap();
            acl.insert(&client_id, PeerPermissions::default(), Some(1_000));
        }
        let desktop_sessions = DesktopSessionRegistry::new();
        let audit_logger = AuditLogger::new(audit_path.clone());
        let authorized = desktop_sessions
            .install_session_authorized(&peer_acl, 999, &client_id, host_conn)
            .expect("valid peer installs");
        let mut stop_rx = authorized.stop_rx;

        // Before expiry the same helper used by run_host_loop's 1s tick leaves the session active.
        assert!(enforce_desktop_authorization_tick(
            &peer_acl,
            &desktop_sessions,
            &audit_logger,
            999,
        )
        .is_none());
        assert!(desktop_sessions.active_session_id().is_some());

        // At the expiry boundary the tick terminates the session, signals stop, and closes the
        // connection so a stalled desktop task cannot keep running.
        let rev =
            enforce_desktop_authorization_tick(&peer_acl, &desktop_sessions, &audit_logger, 1_000)
                .expect("expired session must be terminated by tick");
        assert_eq!(rev.action, "desktop_access_expired");
        assert!(desktop_sessions.active_session_id().is_none());
        stop_rx.changed().await.unwrap();
        assert_eq!(*stop_rx.borrow(), DesktopSessionState::Stopped);
        tokio::time::timeout(Duration::from_secs(5), client_conn.closed())
            .await
            .expect("expired desktop connection must be closed by tick");
        assert!(audit_logger
            .read_recent(20)
            .iter()
            .any(|e| e.action == "desktop_access_expired" && !e.allowed));

        client_ep.close().await;
        host_ep.close().await;
        let _ = std::fs::remove_dir_all(&audit_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_session_gate_serializes_session_and_cleanup_before_next_session() {
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());

        let order1 = Arc::clone(&order);
        let started1 = Arc::clone(&first_started);
        let release1 = Arc::clone(&release_first);
        let cleanup1 = Arc::clone(&order);
        let task1 = tokio::spawn(run_serialized_desktop_session(
            Arc::clone(&gate),
            move || async move {
                order1.lock().unwrap().push("start1");
                started1.notify_one();
                release1.notified().await;
                order1.lock().unwrap().push("end1");
            },
            move || cleanup1.lock().unwrap().push("finish1"),
        ));
        first_started.notified().await;

        let order2 = Arc::clone(&order);
        let cleanup2 = Arc::clone(&order);
        let task2 = tokio::spawn(run_serialized_desktop_session(
            Arc::clone(&gate),
            move || async move {
                order2.lock().unwrap().push("start2");
                order2.lock().unwrap().push("end2");
            },
            move || cleanup2.lock().unwrap().push("finish2"),
        ));
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            *order.lock().unwrap(),
            vec!["start1"],
            "second session must wait for the first session and its cleanup"
        );
        release_first.notify_one();
        task1.await.unwrap();
        task2.await.unwrap();
        assert_eq!(
            *order.lock().unwrap(),
            vec!["start1", "end1", "finish1", "start2", "end2", "finish2"]
        );
    }

    #[test]
    fn gui_host_policy_disables_os_input_injection_when_configured() {
        let enabled = AppConfig::default();
        assert!(allow_os_input_injection_for_config(&enabled));

        let disabled = AppConfig {
            disable_os_input: true,
            ..Default::default()
        };
        assert!(!allow_os_input_injection_for_config(&disabled));
    }

    #[test]
    fn capability_table_matches_persisted_permission_fields() {
        let full = PeerPermissions::default();
        for capability in PeerCapability::ALL {
            // Power control and audit read stay separate administrative privileges: the default
            // grant must not hand them out.
            if matches!(
                capability,
                PeerCapability::PowerControl | PeerCapability::AuditRead
            ) {
                assert!(
                    !capability.granted_by(&full),
                    "{} must stay a separate administrative privilege",
                    capability.name()
                );
            } else {
                assert!(
                    capability.granted_by(&full),
                    "{} must be granted by the default grant",
                    capability.name()
                );
            }
        }
        let view_only = PeerPermissions::view_only();
        assert!(peer_grants_all(
            &view_only,
            &[PeerCapability::DesktopView, PeerCapability::Audio]
        ));
        assert!(!peer_grants_all(
            &view_only,
            PAIRING_CONNECTION_CAPABILITIES
        ));
        assert!(peer_grants_all(
            &PeerPermissions::paired(),
            PAIRING_CONNECTION_CAPABILITIES
        ));
        let mut narrowed = PeerPermissions::paired();
        narrowed.input_control = false;
        assert!(!peer_grants_all(&narrowed, PAIRING_CONNECTION_CAPABILITIES));
    }

    #[test]
    fn peer_already_permanently_paired_requires_every_connection_capability_and_no_expiry() {
        let mut acl = PeerAcl::default();
        acl.insert("peer-a", PeerPermissions::paired(), None);
        assert!(peer_already_permanently_paired(&acl, "peer-a"));

        acl.insert("peer-expired", PeerPermissions::paired(), Some(10));
        assert!(!peer_already_permanently_paired(&acl, "peer-expired"));

        let mut narrowed = PeerPermissions::paired();
        narrowed.file_transfer = false;
        acl.insert("peer-narrow", narrowed, None);
        assert!(!peer_already_permanently_paired(&acl, "peer-narrow"));
        assert!(!peer_already_permanently_paired(&acl, "unknown-peer"));
    }

    /// A retire that lands between `reserve` and `register` (or before `reserve`) must still
    /// release this session's held input: registration releases synchronously, zero miss.
    #[test]
    fn release_requested_before_registration_is_applied_immediately() {
        let releases = HostInputReleases::default();
        let fired = Arc::new(AtomicU64::new(0));

        let reserved = DesktopSessionToken {
            session_id: 7,
            epoch: 1,
        };
        releases.reserve(reserved);
        assert!(
            !releases.release(reserved),
            "a reserved slot has no handle to release yet"
        );
        let counter = Arc::clone(&fired);
        assert!(
            releases.register(
                reserved,
                Arc::new(move || {
                    counter.fetch_add(1, Ordering::Relaxed);
                })
            ),
            "registration after a retire must release immediately"
        );
        assert_eq!(fired.load(Ordering::Relaxed), 1);
        assert_eq!(releases.len(), 0);

        let early = DesktopSessionToken {
            session_id: 8,
            epoch: 1,
        };
        assert!(!releases.release(early));
        releases.reserve(early);
        let counter = Arc::clone(&fired);
        assert!(releases.register(
            early,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            })
        ));
        assert_eq!(fired.load(Ordering::Relaxed), 2);

        let live = DesktopSessionToken {
            session_id: 9,
            epoch: 1,
        };
        releases.reserve(live);
        let counter = Arc::clone(&fired);
        assert!(!releases.register(
            live,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            })
        ));
        assert_eq!(
            fired.load(Ordering::Relaxed),
            2,
            "a live slot waits for a retire"
        );
        assert!(releases.release(live));
        assert_eq!(fired.load(Ordering::Relaxed), 3);
        assert!(!releases.release(live), "a token is released at most once");
    }

    /// ≥100-round synthetic preemption/takeover/narrowing replay on the runtime Host path:
    /// capability narrowing revokes exactly the active desktop session, releases its held input
    /// before the stop signal, never releases another slot, and never harms an unrelated
    /// authorized peer. Stale cleanup from older slots must not clear the newer slot.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn host_handle_peer_permission_narrowing_stress_128_rounds_stops_control_without_misdelivery(
    ) {
        use aether_core::protocol::tunnel::PeerPermissions;
        use aether_core::transport::session::TransportConfig;

        const ROUNDS: usize = 128;

        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let client_id = client_key.public().to_string();
        let bystander_id = "bystander-peer";
        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.clone());
        let host_ep = AetherEndpoint::bind(host_cfg, Some(host_key))
            .await
            .unwrap();
        let client_ep = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let (host_res, client_res) = tokio::join!(
            host_ep.accept_once(),
            client_ep.connect(host_ep.endpoint_addr())
        );
        let host_conn = host_res.unwrap();
        let _client_conn = client_res.unwrap();

        let audit_dir =
            std::env::temp_dir().join(format!("ad-host-handle-acl-stress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&audit_dir);
        std::fs::create_dir_all(&audit_dir).unwrap();
        let (stop_tx, _stop_rx) = watch::channel(false);
        let desktop_sessions = Arc::new(DesktopSessionRegistry::new());
        let input_releases = HostInputReleases::default();
        install_input_release_hook(&desktop_sessions, &input_releases);
        let handle = HostHandle {
            stop_tx,
            shared_endpoint: Arc::new(Mutex::new(None)),
            tunnel_caps: Arc::new(RwLock::new(TunnelCapabilities::default())),
            allow_power: Arc::new(AtomicBool::new(false)),
            peer_acl: Arc::new(RwLock::new(PeerAcl::from_entries(&[]))),
            desktop_sessions: Arc::clone(&desktop_sessions),
            default_privacy: Arc::new(RwLock::new(PrivacyScreenConfig::default())),
            privacy: PrivacyCurtainController::new(),
            audit_logger: AuditLogger::new(audit_dir.join("audit.jsonl")),
        };

        let released = Arc::new(Mutex::new(Vec::<DesktopSessionToken>::new()));
        let late_release = Arc::new(AtomicU64::new(0));
        let now = aether_core::app_config::now_unix_secs();
        let mut retired: Vec<DesktopSessionToken> = Vec::new();
        let mut stale_clears = 0usize;
        let mut misdelivered = 0usize;

        for round in 0..ROUNDS {
            {
                let mut acl = handle.peer_acl.write().unwrap();
                acl.insert(&client_id, PeerPermissions::default(), None);
                acl.insert(bystander_id, PeerPermissions::default(), None);
            }
            let installed = handle
                .desktop_sessions
                .install_session_authorized(&handle.peer_acl, now, &client_id, host_conn.clone())
                .expect("authorized peer installs a desktop session");
            let token = installed.token;
            let mut stop_rx = installed.stop_rx.clone();
            let release_stop_rx = installed.stop_rx.clone();
            let flag = Arc::clone(&installed.view_only_flag);
            let log = Arc::clone(&released);
            let late = Arc::clone(&late_release);
            input_releases.reserve(token);
            assert!(
                !input_releases.register(
                    token,
                    Arc::new(move || {
                        // Release must happen after input is blocked and before the stop signal.
                        if !flag.load(Ordering::Acquire) {
                            late.fetch_add(1, Ordering::Relaxed);
                        }
                        if *release_stop_rx.borrow() != DesktopSessionState::Running {
                            late.fetch_add(1, Ordering::Relaxed);
                        }
                        log.lock().unwrap().push(token);
                    })
                ),
                "round {round}: a live slot must not release before its retire"
            );

            // Stale cleanup work from older slots must never touch the new slot.
            let registry_c = Arc::clone(&desktop_sessions);
            let stale = retired.clone();
            stale_clears += tokio::task::spawn_blocking(move || {
                let mut clears = 0usize;
                for old in stale {
                    if registry_c.finish_session_token(old) {
                        clears += 1;
                    }
                    if registry_c.terminate_session_token(old, "stale").is_some() {
                        clears += 1;
                    }
                }
                clears
            })
            .await
            .unwrap();
            assert_eq!(handle.desktop_sessions.active_token(), Some(token));

            // Capability narrowing: desktop stays viewable, every control capability is revoked.
            handle.set_peer_permissions(&[
                PeerEntry {
                    id: client_id.clone(),
                    label: "client".into(),
                    permissions: PeerPermissions::view_only(),
                    expires_at_unix: None,
                    bound_nic_mac: None,
                    granted_at_unix: None,
                    extra_fields: Default::default(),
                    permissions_extra_fields: Default::default(),
                },
                PeerEntry {
                    id: bystander_id.into(),
                    label: "bystander".into(),
                    permissions: PeerPermissions::default(),
                    expires_at_unix: None,
                    bound_nic_mac: None,
                    granted_at_unix: None,
                    extra_fields: Default::default(),
                    permissions_extra_fields: Default::default(),
                },
            ]);

            assert!(
                handle.desktop_sessions.active_session_id().is_none(),
                "round {round}: narrowing must stop the desktop session"
            );
            assert!(handle.desktop_sessions.active_view_only_flag().is_none());
            stop_rx.changed().await.unwrap();
            assert_eq!(*stop_rx.borrow(), DesktopSessionState::Stopped);
            assert_eq!(
                input_releases.len(),
                0,
                "the retiring slot's input handle is released exactly once"
            );
            // An unrelated authorized peer is never harmed.
            assert!(handle
                .peer_acl
                .read()
                .unwrap()
                .resolve(bystander_id, now)
                .is_ok());
            retired.push(token);
        }

        let released = released.lock().unwrap().clone();
        for token in &retired {
            let count = released.iter().filter(|t| *t == token).count();
            if count != 1 {
                misdelivered += 1;
            }
        }
        assert_eq!(
            stale_clears, 0,
            "stale cleanup must never clear a newer slot"
        );
        assert_eq!(
            misdelivered, 0,
            "each slot's input is released exactly once"
        );
        assert_eq!(released.len(), ROUNDS);
        assert_eq!(late_release.load(Ordering::Relaxed), 0);
        assert_eq!(desktop_sessions.input_release_count() as usize, ROUNDS);
        assert!(handle
            .audit_logger
            .read_recent(500)
            .iter()
            .any(|e| e.action == "desktop_access_revoked" && !e.allowed));

        client_ep.close().await;
        host_ep.close().await;
        let _ = std::fs::remove_dir_all(&audit_dir);
    }
}

#[cfg(test)]
mod route_tests {
    use super::SessionRoute;

    #[test]
    fn disconnected_input_is_never_queued_for_a_later_connection() {
        let route = SessionRoute::new();
        assert!(route.send(1).is_err());
        let mut old = route.attach();
        route.send(2).unwrap();
        route.detach();
        assert!(route.send(3).is_err());
        let mut current = route.attach();
        route.send(4).unwrap();
        assert_eq!(old.try_recv().unwrap(), 2);
        assert!(old.try_recv().is_err());
        assert_eq!(current.try_recv().unwrap(), 4);
        assert!(current.try_recv().is_err());
    }

    /// ≥100-round synthetic takeover/disconnect replay: input produced while a connection is gone
    /// is dropped immediately and never replayed on the connection that takes over.
    #[test]
    fn disconnected_input_is_never_queued_across_128_takeover_cycles() {
        const ROUNDS: u32 = 128;
        let route = SessionRoute::new();
        let mut replayed_stale_input = 0u32;
        let mut queued_while_disconnected = 0u32;
        let mut delivered = 0u32;

        for round in 0..ROUNDS {
            let mut previous = route.attach();
            route.send(round).unwrap();

            // Disconnect, then input arrives before the next connection exists.
            route.detach();
            for _ in 0..4 {
                if route.send(round).is_ok() {
                    queued_while_disconnected += 1;
                }
            }
            assert!(route.is_closed());

            let mut current = route.attach();
            route.send(round + 1).unwrap();

            // The retired connection's receiver keeps only its own input; nothing leaks forward.
            while let Ok(msg) = previous.try_recv() {
                if msg > round {
                    replayed_stale_input += 1;
                }
            }
            while let Ok(msg) = current.try_recv() {
                if msg < round + 1 {
                    replayed_stale_input += 1;
                } else {
                    delivered += 1;
                }
            }
            route.detach();
        }

        assert_eq!(
            queued_while_disconnected, 0,
            "disconnected input is dropped"
        );
        assert_eq!(
            replayed_stale_input, 0,
            "no input is replayed onto a later connection"
        );
        assert_eq!(delivered, ROUNDS, "only live-connection input is delivered");
    }
}
