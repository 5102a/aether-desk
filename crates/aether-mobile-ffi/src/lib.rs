//! Mobile SDK bridge exposing `aether-core` (QUIC/Iroh dual-track transport, FEC, protocol,
//! live remote desktop viewer stream, multi-PTY terminals, multi-port-forwarding, file transfer,
//! pairing URI parser, mobile touch-to-pointer gesture mapper, and 4G/5G profile) to Android
//! (Kotlin) and iOS/iPadOS (Swift) via UniFFI.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::audit::{
    generate_qr_matrix as core_generate_qr_matrix, send_wol_magic_packet as core_send_wol,
    PairInvite,
};
use aether_core::config::{HostConfig, ViewerConfig};
use aether_core::desktop_session::{
    spawn_pointer_coalescer, spawn_reliable_input_sender, spawn_viewer_direct_upgrade,
    VideoFrameSequencer,
};
use aether_core::media::adaptive::AdaptiveRateController;
use aether_core::media::traits::EncodedFrame;
use aether_core::negotiation::HostMediaCapabilities;
use aether_core::protocol::control::{
    ClientCapabilities, ControlMessage, DisplayDescriptor, KeyframeReason, OsKind, PathMode,
    PrivacyScreenConfig, PrivacyScreenMode, RemotePowerAction, SessionPreference, SystemShortcut,
    TelemetrySnapshot,
};
use aether_core::protocol::input::{
    KeyState, ModifierMapMode, MouseButton, NormalizedPoint, PointerMoveDatagram,
    ReliableInputEvent,
};
use aether_core::protocol::media::{
    BitDepth, ChromaSubsampling, QualityPreset, VideoCodec, VideoDeliveryMode,
};
use aether_core::protocol::tunnel::{
    AuditLogEntry, ExecEvent, ExecRequest, PtyOpenRequest, PtyServerMessage, TunnelCapabilities,
    TunnelPingRequest, TunnelPingResponse, TunnelStreamKind,
};
use aether_core::protocol::wire::{
    decode_datagram_payload, DatagramHeader, DatagramKind, PingProbePayload,
};
use aether_core::protocol::PROTOCOL_VERSION;
use aether_core::session::{host_perform_handshake, viewer_perform_handshake};
use aether_core::transport::direct_p2p::DirectPunchPrepared;
use aether_core::transport::fec::{FecFrameDescriptor, FecReassembler, ReassembleOutcome};
use aether_core::transport::identity::{load_or_generate_secret_key, parse_endpoint_id};
use aether_core::transport::iroh_backend::{
    is_terminal_peer_close, read_framed_message, read_uni_channel, write_framed_message,
    AetherConnection, AetherEndpoint, DesktopSessionState, IncomingUniChannel,
};
use aether_core::transport::session::TransportConfig;
use aether_core::transport::{EndpointAddr, RelayUrl, SecretKey, TransportError};
use aether_core::tunnel::{
    contains_dsr_cursor_query, strip_ansi_escapes, ActiveLocalForward, ActiveReverseForward,
    PtyClientWriter, TunnelClient,
};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

mod agent_hub_ffi;
mod client_endpoint;
pub use agent_hub_ffi::{
    hitl_approval_ttl_ms, hitl_error_code_name, hitl_grant_ttl_ms, MobileAgentCard,
    MobileAgentCatalog, MobileAgentHostCallback, MobileAgentHostCallbackV2, MobileAgentHostSession,
    MobileAgentRpcContextV2, MobileAgentRpcResponse, MobileAgentRpcResponseV2,
    MobileAgentStreamCallback, MobileApprovalChallenge, MobileApprovalDecision,
    MobileApprovalStatusEvent, MobileApprovalTicket, MobileAuditChainAnchor,
    MobileAuditVerifyResult, MobileLocalAgentSpec,
};
use client_endpoint::{EndpointPool, Lease, Role};

uniffi::setup_scaffolding!();

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn os_kind_label(os: OsKind) -> String {
    match os {
        OsKind::Windows => "Windows".to_string(),
        OsKind::MacOs => "macOS".to_string(),
        OsKind::Linux => "Linux".to_string(),
        OsKind::Android => "Android".to_string(),
        OsKind::Ios => "iOS".to_string(),
    }
}

fn codec_label(codec: VideoCodec) -> String {
    match codec {
        VideoCodec::H264 => "h264".to_string(),
        VideoCodec::Hevc => "hevc".to_string(),
        VideoCodec::Av1 => "av1".to_string(),
    }
}

fn path_mode_label(mode: PathMode) -> String {
    match mode {
        PathMode::DirectP2p => "p2p".to_string(),
        PathMode::RelayFallback => "relay".to_string(),
    }
}

fn delivery_mode_label(mode: VideoDeliveryMode) -> String {
    match mode {
        VideoDeliveryMode::P2pDatagramFec => "p2p_datagram_fec".to_string(),
        VideoDeliveryMode::RelayCancellableStream => "relay_cancellable_stream".to_string(),
    }
}

fn parse_quality_preset(preset: &str) -> QualityPreset {
    match preset.trim().to_ascii_lowercase().as_str() {
        "coding_sharp" | "sharp" | "clear" => QualityPreset::CodingSharp,
        "bandwidth_saver" | "saver" | "low" => QualityPreset::BandwidthSaver,
        _ => QualityPreset::Smooth,
    }
}

fn mobile_os_kind() -> OsKind {
    if cfg!(target_os = "android") {
        OsKind::Android
    } else if cfg!(target_os = "ios") {
        OsKind::Ios
    } else {
        aether_core::platform::current_os()
    }
}

fn build_transport_config(relay_url: &str, relay_token: &str) -> TransportConfig {
    let mut cfg = TransportConfig::default();
    cfg.configure_relays(vec![relay_url.to_string()], relay_token);
    cfg
}

fn build_target_addr(
    host_id: &str,
    direct_addr: &str,
    relay_url: &str,
) -> Result<EndpointAddr, MobileError> {
    let clean_id = host_id.trim();
    if clean_id.is_empty() {
        return Err(MobileError::Message {
            msg: "请输入目标设备的 ID".to_string(),
        });
    }
    let endpoint_id = parse_endpoint_id(clean_id).map_err(|e| MobileError::Message {
        msg: format!("设备 ID 格式无效：{e}"),
    })?;
    let mut addr = EndpointAddr::new(endpoint_id);
    let clean_direct = direct_addr.trim();
    if !clean_direct.is_empty() {
        let sock: SocketAddr = clean_direct.parse().map_err(|e| MobileError::Message {
            msg: format!("直连地址格式无效（示例 192.168.1.20:4433）：{e}"),
        })?;
        addr = addr.with_ip_addr(sock);
    }
    for single_relay in aether_core::transport::session::parse_relay_url_list(relay_url) {
        let relay: RelayUrl = single_relay.parse().map_err(|e| MobileError::Message {
            msg: format!("中继地址格式无效：{e}"),
        })?;
        addr = addr.with_relay_url(relay);
    }
    Ok(addr)
}

fn to_mobile_display(d: &DisplayDescriptor) -> MobileDisplayInfo {
    MobileDisplayInfo {
        display_id: d.display_id,
        name: d.name.clone(),
        width: d.width,
        height: d.height,
        refresh_hz: d.refresh_hz,
        is_primary: d.is_primary,
        is_virtual: d.is_virtual,
    }
}

// ============================================================================
// UniFFI Error & Data Records
// ============================================================================

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MobileError {
    #[error("{msg}")]
    Message { msg: String },
}

/// Recommended mobile stream configuration tailored for Wi-Fi vs cellular (4G/5G) links.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileClientProfile {
    pub codec: String,
    pub target_fps: u16,
    pub max_width: u32,
    pub max_height: u32,
    pub initial_bitrate_kbps: u32,
    pub enable_still_rgb: bool,
}

/// Decoded `aether://connect?...` or `aether://pair?...` invite for QR / deep-link pairing.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobilePairInvite {
    pub endpoint_id: String,
    pub device_name: String,
    pub relay_url: String,
    pub relay_token: String,
    pub direct_addr: String,
    pub mac_address: String,
    pub assist_code: String,
    pub os_hint: String,
    pub auto_connect: bool,
}

/// Platform-agnostic QR code matrix (`size x size`, `1` = dark module, `0` = light module).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileQrMatrix {
    pub size: u32,
    pub modules: Vec<u8>,
}

/// Normalized pointer coordinate mapped from mobile touch/trackpad gestures.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MobileNormalizedPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileDisplayInfo {
    pub display_id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub is_primary: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileProbeResult {
    pub online: bool,
    pub device_name: String,
    pub os: String,
    pub rtt_ms: f32,
    pub path_mode: String,
    pub privacy_active: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileViewerConnectInfo {
    pub host_name: String,
    pub host_id: String,
    pub host_os: String,
    pub codec: String,
    pub bit_depth: u8,
    pub display_width: u32,
    pub display_height: u32,
    pub displays: Vec<MobileDisplayInfo>,
}

/// Annex-B encoded H.264 / HEVC video access unit ready for Android `MediaCodec` or iOS `VideoToolbox`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileEncodedFrame {
    pub frame_id: u32,
    pub display_id: u32,
    pub codec: String,
    pub is_keyframe: bool,
    pub timestamp_us: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileTelemetry {
    pub path_mode: String,
    pub delivery_mode: String,
    pub rtt_ms: f32,
    pub fps: f32,
    pub bitrate_kbps: f32,
    pub packet_loss_pct: f32,
    pub fec_recoveries: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileTunnelInfo {
    pub device_name: String,
    pub os: String,
    pub arch: String,
    pub home_dir: String,
    pub path_mode: String,
    pub rtt_ms: f32,
    pub allow_port_forward: bool,
    pub allow_remote_terminal: bool,
    pub allow_file_transfer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileFsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileFsListResult {
    pub resolved_path: String,
    pub parent_path: Option<String>,
    pub entries: Vec<MobileFsEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileForwardStats {
    pub rule_id: u64,
    pub kind: String,
    pub summary: String,
    pub active_connections: u32,
    pub total_connections: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
}

/// Plain (non-UniFFI) audit row used by the C ABI audit query wrapper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileAuditEntry {
    pub timestamp_unix_ms: u64,
    pub peer_id: String,
    pub action: String,
    pub detail: String,
    pub allowed: bool,
}

// ============================================================================
// UniFFI Callback Interfaces (implemented in Kotlin / Swift)
// ============================================================================

#[uniffi::export(callback_interface)]
pub trait MobileViewerCallback: Send + Sync {
    fn on_connected(&self, info: MobileViewerConnectInfo);
    fn on_video_frame(&self, frame: MobileEncodedFrame);
    fn on_displays_updated(&self, displays: Vec<MobileDisplayInfo>);
    fn on_telemetry(&self, telemetry: MobileTelemetry);
    fn on_clipboard_text(&self, text: String);
    fn on_privacy_state(&self, active: bool);
    fn on_host_notice(&self, level: u8, message: String);
    fn on_disconnected(&self, reason: String);
}

#[uniffi::export(callback_interface)]
pub trait MobilePtyCallback: Send + Sync {
    fn on_output(&self, pty_id: u64, text: String);
    fn on_exited(&self, pty_id: u64, code: i32, message: String);
}

#[uniffi::export(callback_interface)]
pub trait MobileTransferCallback: Send + Sync {
    fn on_progress(&self, done_bytes: u64, total_bytes: u64);
}

#[uniffi::export(callback_interface)]
pub trait MobileHostCallback: Send + Sync {
    fn on_status_changed(
        &self,
        running: bool,
        relay_online: bool,
        peer_name: Option<String>,
        message: String,
    );
    fn on_peer_connected(&self, peer_id: String, peer_name: String, peer_os: String);
    fn on_capture_start(&self, width: u32, height: u32, target_fps: u16, bitrate_kbps: u32);
    fn on_capture_stop(&self);
    fn on_request_keyframe(&self);
    fn on_pointer_event(
        &self,
        kind: String,
        norm_x: f32,
        norm_y: f32,
        button: String,
        pressed: bool,
        delta_y: f32,
    );
    fn on_key_event(&self, hid_usage: u16, pressed: bool);
}

// ============================================================================
// Core Stateless Helpers (Preserved for compatibility)
// ============================================================================

/// Returns the shared protocol version compiled into the mobile SDK.
#[uniffi::export]
pub fn protocol_version() -> u16 {
    aether_core::protocol::PROTOCOL_VERSION
}

/// Returns the mobile SDK semantic version string.
#[uniffi::export]
pub fn sdk_version() -> String {
    aether_core::version::version_banner()
}

/// Returns the Route A2 video delivery track name (`p2p_datagram_fec` or `relay_cancellable_stream`).
#[uniffi::export]
pub fn recommended_delivery_mode(is_direct_p2p: bool) -> String {
    let path = if is_direct_p2p {
        PathMode::DirectP2p
    } else {
        PathMode::RelayFallback
    };
    delivery_mode_label(AdaptiveRateController::recommended_delivery_mode(path))
}

/// Select an adaptive mobile streaming profile (`on_cellular = true` enables low-bandwidth 4G/5G mode).
#[uniffi::export]
pub fn mobile_recommended_profile(on_cellular: bool) -> MobileClientProfile {
    if on_cellular {
        MobileClientProfile {
            codec: "hevc".to_string(),
            target_fps: 30,
            max_width: 1920,
            max_height: 1080,
            initial_bitrate_kbps: 3_500,
            enable_still_rgb: false,
        }
    } else {
        MobileClientProfile {
            codec: "hevc".to_string(),
            target_fps: 60,
            max_width: 2560,
            max_height: 1600,
            initial_bitrate_kbps: 10_000,
            enable_still_rgb: true,
        }
    }
}

/// Parse an `aether://connect?...`, `aether://pair?...`, or web share URL payload.
#[uniffi::export]
pub fn parse_pair_uri(uri: String) -> Option<MobilePairInvite> {
    PairInvite::parse_uri(&uri).ok().map(|inv| {
        let all_relays = std::iter::once(inv.relay_url)
            .chain(inv.backup_relays)
            .collect::<Vec<_>>();
        MobilePairInvite {
            endpoint_id: inv.endpoint_id,
            device_name: inv.device_name,
            relay_url: all_relays.join(","),
            relay_token: inv.relay_token,
            direct_addr: inv.direct_addr,
            mac_address: inv.mac_address,
            assist_code: inv.assist_code,
            os_hint: inv.os_hint,
            auto_connect: inv.auto_connect,
        }
    })
}

/// Broadcast an IEEE 802.3 Wake-on-LAN magic packet over local Wi-Fi/LAN to power on a target PC.
#[uniffi::export]
pub fn send_wol_magic_packet(mac_address: String) -> Result<(), MobileError> {
    core_send_wol(&mac_address).map_err(|e| MobileError::Message {
        msg: format!("发送唤醒魔术包失败：{e}"),
    })
}

/// Encode any share URI / text into a scannable QR matrix (`EcLevel::M`) for mobile vector Canvas.
#[uniffi::export]
pub fn generate_qr_matrix(content: String) -> Result<MobileQrMatrix, MobileError> {
    let qr = core_generate_qr_matrix(&content)
        .map_err(|e| MobileError::Message { msg: e.to_string() })?;
    Ok(MobileQrMatrix {
        size: qr.size,
        modules: qr.modules,
    })
}

// A non-finite sample survives `f32::clamp`, so sanitize before it can reach the wire: NaN and
// ±Inf address no defined position on the remote desktop.
fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

// A viewport dimension that is non-finite or non-positive has no geometry. `1.0` keeps the
// platform zero-size fallback instead of an `Inf` or `NaN` aspect ratio.
fn safe_viewport_dim(value: f32) -> f64 {
    if value.is_finite() && value > 0.0 {
        value as f64
    } else {
        1.0
    }
}

/// Map a touch point inside a letterboxed mobile viewport to clamped `[0.0, 1.0]` remote coordinates.
///
/// Contract for non-finite input: a non-finite `touch_x` / `touch_y` reads as `0.0`, a non-finite
/// or non-positive viewport dimension falls back to the zero-size path, and a non-finite or
/// non-positive video dimension keeps the platform zero-video fallback (no `Inf` / `NaN` aspect
/// ratio, no `1/h` distortion). Callers must still validate their own geometry; the live session
/// rejects non-finite samples before they reach the wire in `MobileViewerSession::accepts_point`.
#[uniffi::export]
pub fn map_touch_to_remote_point(
    touch_x: f32,
    touch_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    video_w: f32,
    video_h: f32,
) -> MobileNormalizedPoint {
    let pt = aether_core::platform::input_map::normalize_cursor_point_in_letterbox(
        finite_or_zero(touch_x) as f64,
        finite_or_zero(touch_y) as f64,
        safe_viewport_dim(viewport_w),
        safe_viewport_dim(viewport_h),
        // Non-finite video sizes become 0.0, which keeps the platform zero-video fallback.
        finite_or_zero(video_w) as f64,
        finite_or_zero(video_h) as f64,
        0,
    );
    MobileNormalizedPoint {
        x: finite_or_zero(pt.x),
        y: finite_or_zero(pt.y),
    }
}

/// Return the USB HID key sequence for a mobile virtual toolbar shortcut (`esc`, `tab`, `ctrl_c`,
/// `cmd_c`, `alt_tab`, `win_d`, `task_mgr`).
#[uniffi::export]
pub fn virtual_shortcut_hid_sequence(shortcut_name: String) -> Vec<u16> {
    match shortcut_name.trim().to_ascii_lowercase().as_str() {
        "esc" => vec![0x29],
        "tab" => vec![0x2B],
        "ctrl_c" => vec![0xE0, 0x06],
        "ctrl_v" => vec![0xE0, 0x19],
        "cmd_c" => vec![0xE3, 0x06],
        "cmd_v" => vec![0xE3, 0x19],
        "alt_tab" => vec![0xE2, 0x2B],
        "cmd_tab" => vec![0xE3, 0x2B],
        "win_d" => vec![0xE3, 0x07],
        "task_mgr" => vec![0xE0, 0xE1, 0x29],
        _ => Vec::new(),
    }
}

// ============================================================================
// Live Mobile Core Runtime (`AetherMobileCore`)
// ============================================================================

#[derive(uniffi::Object)]
pub struct AetherMobileCore {
    rt: Arc<Runtime>,
    pool: Arc<EndpointPool>,
    secret_key: SecretKey,
    data_dir: PathBuf,
    device_name: Mutex<String>,
    loopback_only: bool,
}

impl AetherMobileCore {
    fn create(
        data_dir: String,
        device_name: String,
        loopback_only: bool,
    ) -> Result<Arc<Self>, MobileError> {
        let dir = PathBuf::from(data_dir.trim());
        let key_path = dir.join("device.key");
        let secret_key =
            load_or_generate_secret_key(&key_path).map_err(|e| MobileError::Message {
                msg: format!("初始化设备密钥失败：{e}"),
            })?;
        let (rt, pool) = EndpointPool::for_identity(&secret_key)?;
        let name = if device_name.trim().is_empty() {
            "AetherDesk Mobile".to_string()
        } else {
            device_name.trim().to_string()
        };
        Ok(Arc::new(Self {
            rt,
            pool,
            secret_key,
            data_dir: dir,
            device_name: Mutex::new(name),
            loopback_only,
        }))
    }

    fn transport_config(&self, relay_url: &str, relay_token: &str) -> TransportConfig {
        if self.loopback_only {
            TransportConfig::loopback()
        } else {
            build_transport_config(relay_url, relay_token)
        }
    }
}

#[uniffi::export]
impl AetherMobileCore {
    /// Initialize the mobile Rust core with persistent Ed25519 identity stored inside `data_dir`.
    #[uniffi::constructor]
    pub fn new(data_dir: String, device_name: String) -> Result<Arc<Self>, MobileError> {
        Self::create(data_dir, device_name, false)
    }

    /// Initialize the mobile Rust core in strict loopback-only transport mode (`127.0.0.1`,
    /// no relay or public DNS discovery). Intended for local integration tests and third-party
    /// samples that must never contact public relays.
    #[uniffi::constructor]
    pub fn new_loopback(data_dir: String, device_name: String) -> Result<Arc<Self>, MobileError> {
        Self::create(data_dir, device_name, true)
    }

    pub fn local_endpoint_id(&self) -> String {
        self.secret_key.public().to_string()
    }

    pub fn short_local_id(&self) -> String {
        let full = self.local_endpoint_id();
        if full.len() > 12 {
            format!("{}…{}", &full[..6], &full[full.len() - 4..])
        } else {
            full
        }
    }

    pub fn set_device_name(&self, name: String) {
        if let Ok(mut guard) = self.device_name.lock() {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                *guard = trimmed.to_string();
            }
        }
    }

    pub fn build_pair_uri(&self, relay_url: String) -> String {
        let name = self
            .device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk Mobile".to_string());
        PairInvite {
            endpoint_id: self.local_endpoint_id(),
            device_name: name,
            relay_url,
            os_hint: os_kind_label(mobile_os_kind()),
            ..Default::default()
        }
        .to_uri()
    }

    pub fn build_share_uri(
        &self,
        relay_url: String,
        relay_token: String,
        include_token: bool,
    ) -> String {
        let name = self
            .device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk Mobile".to_string());
        PairInvite {
            endpoint_id: self.local_endpoint_id(),
            device_name: name,
            relay_url,
            relay_token: if include_token {
                relay_token
            } else {
                String::new()
            },
            os_hint: os_kind_label(mobile_os_kind()),
            auto_connect: true,
            ..Default::default()
        }
        .to_share_uri()
    }

    /// Send a one-shot remote power command (`restart` / `shutdown` / `sleep` / `lock`) to an
    /// online Host over lightweight `ALPN_AETHER_TUNNEL_V1` without opening the remote desktop.
    pub fn send_power_action(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        action: String,
    ) -> Result<String, MobileError> {
        let act = match action.trim().to_ascii_lowercase().as_str() {
            "lock" => RemotePowerAction::LockScreen,
            "sleep" => RemotePowerAction::Sleep,
            "restart" | "reboot" => RemotePowerAction::Restart,
            "shutdown" | "poweroff" => RemotePowerAction::Shutdown,
            other => {
                return Err(MobileError::Message {
                    msg: format!("不支持的电源操作：{other}"),
                })
            }
        };
        let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
        let transport = self.transport_config(&relay_url, &relay_token);
        self.rt.block_on(async move {
            let endpoint = self.pool.acquire(&transport, Role::Client, None).await?;
            let conn = tokio::time::timeout(
                Duration::from_secs(15),
                endpoint.connect_tunnel(target_addr),
            )
            .await
            .map_err(|_| MobileError::Message {
                msg: "连接目标设备超时".to_string(),
            })?
            .map_err(|e| MobileError::Message {
                msg: format!("连接目标设备失败：{e}"),
            })?;
            let client = TunnelClient::new(conn);
            let response =
                tokio::time::timeout(Duration::from_secs(10), client.power_action(act)).await;
            client.close();
            endpoint.release().await;
            response
                .map_err(|_| MobileError::Message {
                    msg: "电源指令响应超时".to_string(),
                })?
                .map_err(|e| MobileError::Message {
                    msg: format!("执行远端电源操作失败：{e}"),
                })
        })
    }

    /// Lightweight live probe over `ALPN_AETHER_TUNNEL_V1` (`Ping`) to check whether a saved Host
    /// is online, measure RTT, and detect LAN P2P vs Relay path.
    pub fn probe_host(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
    ) -> MobileProbeResult {
        let target_addr = match build_target_addr(&host_id, &direct_addr, &relay_url) {
            Ok(addr) => addr,
            Err(e) => {
                return MobileProbeResult {
                    online: false,
                    device_name: String::new(),
                    os: String::new(),
                    rtt_ms: 0.0,
                    path_mode: String::new(),
                    privacy_active: false,
                    error: Some(e.to_string()),
                };
            }
        };
        let transport = self.transport_config(&relay_url, &relay_token);
        self.rt.block_on(async move {
            let endpoint = match self.pool.acquire(&transport, Role::Client, None).await {
                Ok(ep) => ep,
                Err(e) => {
                    return MobileProbeResult {
                        online: false,
                        device_name: String::new(),
                        os: String::new(),
                        rtt_ms: 0.0,
                        path_mode: String::new(),
                        privacy_active: false,
                        error: Some(format!("本地网络端点初始化失败：{e}")),
                    };
                }
            };

            let res = match tokio::time::timeout(
                Duration::from_secs(15),
                endpoint.connect_tunnel(target_addr),
            )
            .await
            {
                Ok(Ok(conn)) => {
                    let client = TunnelClient::new(conn);
                    let ping_res =
                        tokio::time::timeout(Duration::from_secs(6), client.ping()).await;
                    let metrics = client.link_metrics();
                    client.close();
                    match ping_res {
                        Ok(Ok((resp, rtt_ms))) => MobileProbeResult {
                            online: true,
                            device_name: resp.device_name,
                            os: os_kind_label(resp.os),
                            rtt_ms,
                            path_mode: path_mode_label(metrics.path_mode),
                            privacy_active: resp.privacy_active,
                            error: None,
                        },
                        Ok(Err(e)) => MobileProbeResult {
                            online: false,
                            device_name: String::new(),
                            os: String::new(),
                            rtt_ms: 0.0,
                            path_mode: String::new(),
                            privacy_active: false,
                            error: Some(e.to_string()),
                        },
                        Err(_) => MobileProbeResult {
                            online: false,
                            device_name: String::new(),
                            os: String::new(),
                            rtt_ms: 0.0,
                            path_mode: String::new(),
                            privacy_active: false,
                            error: Some("探测超时".to_string()),
                        },
                    }
                }
                Ok(Err(e)) => MobileProbeResult {
                    online: false,
                    device_name: String::new(),
                    os: String::new(),
                    rtt_ms: 0.0,
                    path_mode: String::new(),
                    privacy_active: false,
                    error: Some(e.to_string()),
                },
                Err(_) => MobileProbeResult {
                    online: false,
                    device_name: String::new(),
                    os: String::new(),
                    rtt_ms: 0.0,
                    path_mode: String::new(),
                    privacy_active: false,
                    error: Some("连接探测超时".to_string()),
                },
            };

            endpoint.release().await;
            res
        })
    }

    /// Start a live remote desktop Viewer session streaming Annex-B H.264/HEVC frames directly to
    /// `callback` (for Android `MediaCodec` or iOS `VideoToolbox` hardware decoding).
    #[allow(clippy::too_many_arguments)]
    pub fn connect_viewer(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        quality_preset: String,
        target_fps: u16,
        view_only: bool,
        callback: Box<dyn MobileViewerCallback>,
    ) -> Result<Arc<MobileViewerSession>, MobileError> {
        let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
        if target_addr.id == self.secret_key.public() {
            return Err(MobileError::Message {
                msg: "不能连接本机自身的设备 ID".to_string(),
            });
        }

        let transport = self.transport_config(&relay_url, &relay_token);
        let device_name = self
            .device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk Mobile".to_string());
        let viewer_cfg = ViewerConfig {
            device_name,
            transport,
            default_preference: SessionPreference {
                quality_preset: parse_quality_preset(&quality_preset),
                target_fps: target_fps.clamp(15, 60),
                prefer_444: false,
                match_viewer_resolution: false,
                modifier_map: ModifierMapMode::Native,
                invert_scroll: false,
                enable_clipboard_sync: true,
                enable_audio: false,
            },
        };

        let (reliable_tx, reliable_rx) = mpsc::unbounded_channel();
        let (pointer_tx, pointer_rx) = mpsc::unbounded_channel();
        let (ctrl_cmd_tx, ctrl_cmd_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = watch::channel(false);
        let view_only_flag = Arc::new(AtomicBool::new(view_only));
        let view_only_task = Arc::clone(&view_only_flag);
        let known_displays = Arc::new(Mutex::new(None));
        let known_displays_task = Arc::clone(&known_displays);
        let input_epoch = Arc::new(AtomicU64::new(0));
        let pool = Arc::clone(&self.pool);
        let cb: Arc<dyn MobileViewerCallback> = Arc::from(callback);

        self.rt.spawn(async move {
            let reason = match run_mobile_viewer_pipeline(
                pool,
                viewer_cfg,
                target_addr,
                reliable_rx,
                pointer_rx,
                ctrl_cmd_rx,
                view_only_task,
                known_displays_task,
                stop_rx,
                Arc::clone(&cb),
            )
            .await
            {
                Ok(msg) => msg,
                Err(e) => format!("连接中断：{e}"),
            };
            cb.on_disconnected(reason);
        });

        Ok(Arc::new(MobileViewerSession {
            rt: Arc::clone(&self.rt),
            reliable_tx,
            pointer_tx,
            ctrl_cmd_tx,
            view_only: view_only_flag,
            known_displays,
            input_epoch,
            stop_tx,
        }))
    }

    /// Connect a multiplexed headless Tunnel session (`ALPN_AETHER_TUNNEL_V1`) for multi-PTY remote
    /// terminals, multi-port-forwarding, and remote file management.
    pub fn connect_tunnel(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
    ) -> Result<Arc<MobileTunnelSession>, MobileError> {
        let target_addr = build_target_addr(&host_id, &direct_addr, &relay_url)?;
        if target_addr.id == self.secret_key.public() {
            return Err(MobileError::Message {
                msg: "不能连接本机自身的设备 ID".to_string(),
            });
        }
        let transport = self.transport_config(&relay_url, &relay_token);
        let pool = Arc::clone(&self.pool);
        let rt = Arc::clone(&self.rt);
        let local_peer_id = self.local_endpoint_id();

        self.rt.block_on(async move {
            let endpoint = pool.acquire(&transport, Role::Client, None).await?;
            let conn = match tokio::time::timeout(
                Duration::from_secs(18),
                endpoint.connect_tunnel(target_addr),
            )
            .await
            {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => {
                    endpoint.release().await;
                    return Err(MobileError::Message {
                        msg: format!("隧道连接失败：{e}"),
                    });
                }
                Err(_) => {
                    endpoint.release().await;
                    return Err(MobileError::Message {
                        msg: "隧道连接超时（请确认对方已开启被控并将本机 ID 加入信任列表）"
                            .to_string(),
                    });
                }
            };

            let client = TunnelClient::new(conn);
            let info_resp = match tokio::time::timeout(Duration::from_secs(8), client.info()).await
            {
                Ok(Ok(info)) => info,
                failure => {
                    client.close();
                    endpoint.release().await;
                    let msg = if failure.is_err() {
                        "获取远端设备信息超时"
                    } else {
                        "获取远端设备信息失败"
                    };
                    return Err(MobileError::Message { msg: msg.into() });
                }
            };
            let metrics = client.link_metrics();
            let info = MobileTunnelInfo {
                device_name: info_resp.device_name,
                os: os_kind_label(info_resp.os),
                arch: info_resp.arch,
                home_dir: info_resp.home_dir,
                path_mode: path_mode_label(metrics.path_mode),
                rtt_ms: metrics.rtt_ms,
                allow_port_forward: info_resp.capabilities.allow_port_forward,
                allow_remote_terminal: info_resp.capabilities.allow_remote_terminal,
                allow_file_transfer: info_resp.capabilities.allow_file_transfer,
            };

            Ok(Arc::new(MobileTunnelSession {
                rt,
                local_peer_id,
                endpoint: Mutex::new(Some(endpoint)),
                client,
                info,
                ptys: Mutex::new(HashMap::new()),
                forwards: Mutex::new(HashMap::new()),
            }))
        })
    }

    /// Start Mobile Host service so authorized Windows / macOS / Linux desktops can control this
    /// Android/iOS device (screen share + touch injection + remote files/tunnel).
    pub fn start_host(
        &self,
        screen_width: u32,
        screen_height: u32,
        relay_url: String,
        relay_token: String,
        allowed_peer_ids: Vec<String>,
        callback: Box<dyn MobileHostCallback>,
    ) -> Result<Arc<MobileHostSession>, MobileError> {
        let mut transport = self.transport_config(&relay_url, &relay_token);
        let desired = Arc::new(Mutex::new(allowed_peer_ids.clone()));
        let desired_slot = Arc::clone(&desired);
        transport.allowed_peer_ids = allowed_peer_ids;
        let device_name = self
            .device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk Mobile".to_string());
        let host_cfg = HostConfig {
            device_name,
            transport,
            prevent_sleep: false,
            enable_virtual_display: false,
            tunnel_capabilities: TunnelCapabilities {
                allow_port_forward: false,
                allow_lan_forward_targets: false,
                allow_remote_terminal: false,
                allow_file_transfer: false,
            },
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        let shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>> = Arc::new(Mutex::new(None));
        let active_video_tx: Arc<Mutex<Option<mpsc::Sender<MobileHostOutboundFrame>>>> =
            Arc::new(Mutex::new(None));
        let active_peer_stop: Arc<Mutex<Option<watch::Sender<DesktopSessionState>>>> =
            Arc::new(Mutex::new(None));
        let input_enabled = Arc::new(AtomicBool::new(true));
        let frame_seq = Arc::new(AtomicU32::new(1));

        let ep_slot = Arc::clone(&shared_endpoint);
        let video_slot = Arc::clone(&active_video_tx);
        let peer_stop_slot = Arc::clone(&active_peer_stop);
        let input_flag = Arc::clone(&input_enabled);
        let pool = Arc::clone(&self.pool);
        let cb: Arc<dyn MobileHostCallback> = Arc::from(callback);
        let w = screen_width.max(360);
        let h = screen_height.max(640);

        self.rt.spawn(async move {
            if let Err(e) = run_mobile_host_loop(
                pool,
                host_cfg,
                w,
                h,
                stop_rx,
                ep_slot,
                desired_slot,
                video_slot,
                peer_stop_slot,
                input_flag,
                Arc::clone(&cb),
            )
            .await
            {
                cb.on_status_changed(false, false, None, format!("被控服务异常：{e}"));
            } else {
                cb.on_status_changed(false, false, None, "被控服务已停止".to_string());
            }
        });

        Ok(Arc::new(MobileHostSession {
            _runtime: Arc::clone(&self.rt),
            stop_tx,
            shared_endpoint,
            desired,
            active_video_tx,
            active_peer_stop,
            input_enabled,
            frame_seq,
        }))
    }

    /// Query the exposed A2A Agent Hub catalog on a remote AetherDesk peer over E2EE QUIC.
    pub fn query_remote_agent_catalog(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        skill_filter: Option<String>,
    ) -> Result<MobileAgentCatalog, MobileError> {
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::core_query_remote_agent_catalog(
            &self.rt,
            &self.pool,
            host_id,
            direct_addr,
            relay_url,
            transport,
            skill_filter,
        )
    }

    /// Send a unary A2A JSON-RPC 2.0 request to an agent hosted on a remote AetherDesk peer.
    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn call_remote_agent_rpc(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        agent_id: String,
        jsonrpc_body: String,
        caller_agent: Option<String>,
    ) -> Result<MobileAgentRpcResponse, MobileError> {
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::core_call_remote_agent_rpc(
            &self.rt,
            &self.pool,
            host_id,
            direct_addr,
            relay_url,
            transport,
            agent_id,
            jsonrpc_body,
            caller_agent,
        )
    }

    /// Stream A2A JSON-RPC 2.0 events (`message/stream`) from a remote AetherDesk peer agent.
    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn call_remote_agent_rpc_stream(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        agent_id: String,
        jsonrpc_body: String,
        caller_agent: Option<String>,
        callback: Box<dyn MobileAgentStreamCallback>,
    ) -> Result<(), MobileError> {
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::core_call_remote_agent_rpc_stream(
            &self.rt,
            &self.pool,
            host_id,
            direct_addr,
            relay_url,
            transport,
            agent_id,
            jsonrpc_body,
            caller_agent,
            callback,
        )
    }

    /// Expose one or more local mobile/XR agents as an authorized AetherDesk A2A Hub peer over QUIC.
    pub fn start_agent_hub_host(
        &self,
        relay_url: String,
        relay_token: String,
        allowed_peer_ids: Vec<String>,
        agents: Vec<MobileLocalAgentSpec>,
        callback: Box<dyn MobileAgentHostCallback>,
    ) -> Result<Arc<MobileAgentHostSession>, MobileError> {
        let device_name = self
            .device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk Mobile".to_string());
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::start_agent_hub_host_impl(
            Arc::clone(&self.rt),
            Arc::clone(&self.pool),
            self.secret_key.clone(),
            device_name,
            self.data_dir.join("agent-artifacts"),
            Some(self.data_dir.join("audit").join("audit.jsonl")),
            transport,
            allowed_peer_ids,
            agents,
            callback,
        )
    }

    /// Invoke a HITL v2 Agent RPC (`TunnelStreamKind::ApprovalRequest`, `0x1B`) on a remote peer.
    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn call_remote_agent_rpc_v2(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        agent_id: String,
        jsonrpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        request_id: Option<String>,
        hop_count: u8,
        approval_ticket: Option<MobileApprovalTicket>,
    ) -> Result<MobileAgentRpcResponseV2, MobileError> {
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::core_call_remote_agent_rpc_v2(
            &self.rt,
            &self.pool,
            &self.local_endpoint_id(),
            host_id,
            direct_addr,
            relay_url,
            transport,
            agent_id,
            jsonrpc_body,
            caller_agent,
            trace_id,
            request_id,
            hop_count,
            approval_ticket,
        )
    }

    /// Submit a remote approval decision (`deny`/`cancel` only) over `0x1C ApprovalDecision`.
    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn send_remote_approval_decision(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        decision: MobileApprovalDecision,
    ) -> Result<MobileApprovalStatusEvent, MobileError> {
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::core_send_remote_approval_decision(
            &self.rt,
            &self.pool,
            host_id,
            direct_addr,
            relay_url,
            transport,
            decision,
        )
    }

    /// Query approval challenge status (and owner's approved ticket) over `0x1D ApprovalStatus`.
    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn query_remote_approval_status(
        &self,
        host_id: String,
        direct_addr: String,
        relay_url: String,
        relay_token: String,
        challenge_id: String,
        request_id: String,
    ) -> Result<MobileApprovalStatusEvent, MobileError> {
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::core_query_remote_approval_status(
            &self.rt,
            &self.pool,
            host_id,
            direct_addr,
            relay_url,
            transport,
            challenge_id,
            request_id,
        )
    }

    /// Expose local mobile/XR agents as a HITL v2 A2A Hub peer with chained audit logging.
    /// When `audit_log_path` is `None`, defaults to `<data_dir>/audit/audit.jsonl`.
    /// Passing an empty string disables the sink so T2/T3 operations fail closed (`-32008`).
    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn start_agent_hub_host_v2(
        &self,
        relay_url: String,
        relay_token: String,
        allowed_peer_ids: Vec<String>,
        agents: Vec<MobileLocalAgentSpec>,
        audit_log_path: Option<String>,
        callback: Box<dyn MobileAgentHostCallbackV2>,
    ) -> Result<Arc<MobileAgentHostSession>, MobileError> {
        let device_name = self
            .device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "AetherDesk Mobile".to_string());
        let resolved_audit_path = match audit_log_path {
            None => Some(self.data_dir.join("audit").join("audit.jsonl")),
            Some(p) if p.trim().is_empty() => None,
            Some(p) => Some(PathBuf::from(p.trim())),
        };
        let transport = self.transport_config(&relay_url, &relay_token);
        agent_hub_ffi::start_agent_hub_host_v2_impl(
            Arc::clone(&self.rt),
            Arc::clone(&self.pool),
            self.secret_key.clone(),
            device_name,
            self.data_dir.join("agent-artifacts"),
            resolved_audit_path,
            transport,
            allowed_peer_ids,
            agents,
            callback,
        )
    }
}

struct MobileHostOutboundFrame {
    frame_id: u32,
    codec: VideoCodec,
    is_keyframe: bool,
    timestamp_us: u64,
    payload: Vec<u8>,
}

#[derive(uniffi::Object)]
pub struct MobileHostSession {
    _runtime: Arc<Runtime>,
    stop_tx: watch::Sender<bool>,
    shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>>,
    desired: Arc<Mutex<Vec<String>>>,
    active_video_tx: Arc<Mutex<Option<mpsc::Sender<MobileHostOutboundFrame>>>>,
    active_peer_stop: Arc<Mutex<Option<watch::Sender<DesktopSessionState>>>>,
    input_enabled: Arc<AtomicBool>,
    frame_seq: Arc<AtomicU32>,
}

#[uniffi::export]
impl MobileHostSession {
    /// Snapshot of the live transport's direct socket addresses, empty before bind or after stop.
    pub fn direct_addrs(&self) -> Vec<String> {
        let Ok(guard) = self.shared_endpoint.lock() else {
            return Vec::new();
        };
        let Some(endpoint) = guard.as_ref() else {
            return Vec::new();
        };
        endpoint
            .endpoint_addr()
            .ip_addrs()
            .map(|addr| addr.to_string())
            .collect()
    }

    /// Feed a hardware-encoded Annex-B H.264 / HEVC frame from Android `MediaCodec` (or iOS
    /// `ReplayKit`) directly to the currently connected Windows/macOS Viewer.
    pub fn push_encoded_video_frame(
        &self,
        codec: String,
        is_keyframe: bool,
        timestamp_us: u64,
        annex_b: Vec<u8>,
    ) {
        if annex_b.is_empty() {
            return;
        }
        let tx = self.active_video_tx.lock().ok().and_then(|g| g.clone());
        let Some(tx) = tx else { return };
        let codec_enum = if codec.eq_ignore_ascii_case("hevc") || codec.eq_ignore_ascii_case("h265")
        {
            VideoCodec::Hevc
        } else {
            VideoCodec::H264
        };
        let frame_id = self.frame_seq.fetch_add(1, Ordering::Relaxed);
        let _ = tx.try_send(MobileHostOutboundFrame {
            frame_id,
            codec: codec_enum,
            is_keyframe,
            timestamp_us,
            payload: annex_b,
        });
    }

    pub fn set_allowed_peers(&self, peer_ids: Vec<String>) {
        // Keep changes made while the endpoint is still binding.
        let mut desired = self.desired.lock().unwrap_or_else(|p| p.into_inner());
        desired.clone_from(&peer_ids);
        if let Ok(guard) = self.shared_endpoint.lock() {
            if let Some(ep) = guard.as_ref() {
                ep.set_allowed_peer_ids(peer_ids);
            }
        }
    }

    /// Live-toggle whether the connected PC controller is permitted to inject touch/key events.
    pub fn set_input_enabled(&self, enabled: bool) {
        self.input_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Immediately kick/disconnect the currently connected PC controller while keeping Host listening.
    pub fn disconnect_peer(&self) {
        if let Ok(mut guard) = self.active_peer_stop.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(DesktopSessionState::Stopped);
            }
        }
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

async fn accept_mobile_peer<F, Fut>(mut accept: F) -> Result<AetherConnection, TransportError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<AetherConnection, TransportError>>,
{
    loop {
        match accept().await {
            Err(TransportError::Connection(error)) => {
                // An aborted incoming handshake belongs to one peer, not the listener.
                warn!(%error, "mobile host incoming handshake failed");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            result => return result,
        }
    }
}

// Desktop authorization permits liveness checks only. Never dispatch these streams
// to the general tunnel service, including future operations introduced there.
async fn serve_mobile_probes(conn: &AetherConnection, device_name: &str) {
    while let Ok((mut send, mut recv)) = conn.accept_raw_bi().await {
        let probe = async {
            let mut tag = [0];
            if recv.read_exact(&mut tag).await.is_err() || tag[0] != TunnelStreamKind::Ping as u8 {
                return;
            }
            // The only payload is a single u64 timestamp.
            let Ok(Some(request)) = read_framed_message::<TunnelPingRequest>(&mut recv, 16).await
            else {
                return;
            };
            let reply = TunnelPingResponse {
                echoed_client_unix_us: request.client_unix_us,
                host_unix_us: now_us(),
                device_name: device_name.to_owned(),
                os: mobile_os_kind(),
                privacy_active: false,
            };
            let _ = write_framed_message(&mut send, &reply).await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(6), probe).await;
        let _ = send.finish();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_mobile_host_loop(
    pool: Arc<EndpointPool>,
    host_cfg: HostConfig,
    screen_w: u32,
    screen_h: u32,
    mut stop_rx: watch::Receiver<bool>,
    shared_endpoint: Arc<Mutex<Option<AetherEndpoint>>>,
    desired: Arc<Mutex<Vec<String>>>,
    active_video_tx: Arc<Mutex<Option<mpsc::Sender<MobileHostOutboundFrame>>>>,
    active_peer_stop: Arc<Mutex<Option<watch::Sender<DesktopSessionState>>>>,
    input_enabled: Arc<AtomicBool>,
    cb: Arc<dyn MobileHostCallback>,
) -> anyhow::Result<()> {
    cb.on_status_changed(true, false, None, "正在启动移动被控服务…".to_string());
    let endpoint = pool
        .acquire(&host_cfg.transport, Role::Host, Some(stop_rx.clone()))
        .await?;
    {
        let peers = desired.lock().unwrap_or_else(|p| p.into_inner());
        let mut slot = shared_endpoint.lock().unwrap_or_else(|p| p.into_inner());
        endpoint.set_allowed_peer_ids(peers.clone());
        *slot = Some(endpoint.clone());
    }

    let relay_online = tokio::select! {
        online = endpoint.wait_online(Duration::from_secs(6)) => online,
        _ = wait_mobile_stop(&mut stop_rx) => {
            if let Ok(mut g) = shared_endpoint.lock() {
                *g = None;
            }
            endpoint.release().await;
            return Ok(());
        }
    };
    cb.on_status_changed(
        true,
        relay_online,
        None,
        if relay_online {
            "等待电脑端连接（中继与局域网已就绪）".to_string()
        } else {
            "等待电脑端连接（局域网已就绪）".to_string()
        },
    );

    let desktop_gate = Arc::new(tokio::sync::Mutex::new(()));
    // The listener may be stopped while outbound windows still own this endpoint.
    let mut inbound = tokio::task::JoinSet::new();
    let (host_lifetime, _) = watch::channel(());

    loop {
        // Reap completed handlers without cancelling a partially accepted handshake.
        while inbound.try_join_next().is_some() {}
        let conn = tokio::select! {
            biased;
            _ = wait_mobile_stop(&mut stop_rx) => break,
            accepted = accept_mobile_peer(|| endpoint.accept_authorized()) => {
                match accepted {
                    Ok(c) => c,
                    Err(e) => {
                        warn!(error = %e, "mobile host accept loop ended");
                        break;
                    }
                }
            }
        };

        if conn.is_tunnel() {
            // The capture callbacks identify the desktop controller. Concurrent tunnel
            // probes must never replace that identity between peer and capture callbacks.
            let name = host_cfg.device_name.clone();
            let mut shutdown = host_lifetime.subscribe();
            inbound.spawn(async move {
                tokio::select! {
                    _ = serve_mobile_probes(&conn, &name) => {},
                    _ = shutdown.changed() => conn.close(0, b"mobile host stopped"),
                }
            });
            continue;
        }

        let shutdown = host_lifetime.subscribe();
        let active = Arc::clone(&active_peer_stop);
        let gate_c = Arc::clone(&desktop_gate);
        let cfg_c = host_cfg.clone();
        let video_slot = Arc::clone(&active_video_tx);
        let input_flag = Arc::clone(&input_enabled);
        let cb_c = Arc::clone(&cb);
        inbound.spawn(async move {
            run_mobile_desktop_host_session(
                conn,
                cfg_c,
                screen_w,
                screen_h,
                shutdown,
                active,
                gate_c,
                video_slot,
                input_flag,
                relay_online,
                cb_c,
            )
            .await;
        });
    }

    drop(host_lifetime);
    if let Ok(mut active) = active_peer_stop.lock() {
        if let Some(prev) = active.take() {
            let _ = prev.send(DesktopSessionState::Stopped);
        }
    }
    if let Ok(mut g) = shared_endpoint.lock() {
        *g = None;
    }
    endpoint.set_allowed_peer_ids(Vec::new());
    let drained = tokio::time::timeout(Duration::from_secs(5), async {
        while inbound.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        inbound.shutdown().await;
    }
    endpoint.release().await;
    Ok(())
}

// Keep the viewer's preference separate from the phone owner's input permission.
// Serialize mode changes and callback delivery across both QUIC input paths.
#[derive(Default)]
struct MobileHostInput {
    view_only: bool,
    keys: aether_core::platform::input_map::HeldKeyTracker,
}

impl MobileHostInput {
    fn allowed(&self, enabled: &AtomicBool) -> bool {
        !self.view_only && enabled.load(Ordering::Acquire)
    }

    fn reset(&mut self, cb: &dyn MobileHostCallback) {
        for event in self.keys.drain_release_events() {
            if let ReliableInputEvent::Key { hid_usage, .. } = event {
                cb.on_key_event(hid_usage, false);
            }
        }
        // A regular button-up commits a tap, swipe or Back action on Android.
        cb.on_pointer_event("cancel".into(), 0.0, 0.0, String::new(), false, 0.0);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_mobile_desktop_host_session(
    conn: AetherConnection,
    host_cfg: HostConfig,
    screen_w: u32,
    screen_h: u32,
    mut shutdown: watch::Receiver<()>,
    active_peer_stop: Arc<Mutex<Option<watch::Sender<DesktopSessionState>>>>,
    desktop_gate: Arc<tokio::sync::Mutex<()>>,
    active_video_tx: Arc<Mutex<Option<mpsc::Sender<MobileHostOutboundFrame>>>>,
    input_enabled: Arc<AtomicBool>,
    relay_online: bool,
    cb: Arc<dyn MobileHostCallback>,
) {
    let host_caps = HostMediaCapabilities {
        supported_codecs: vec![VideoCodec::H264],
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit8],
        supports_still_rgb_refinement: false,
    };
    let display = DisplayDescriptor {
        display_id: 0,
        name: format!("{} 屏幕", host_cfg.device_name),
        width: screen_w,
        height: screen_h,
        scale_factor_milli: 1000,
        refresh_hz: 60,
        is_virtual: false,
        is_primary: true,
    };
    let session = tokio::select! {
        biased;
        _ = shutdown.changed() => {
            conn.close(0, b"mobile host stopped");
            return;
        }
        _ = tokio::time::sleep(Duration::from_secs(10)) => {
            conn.close(1, b"desktop handshake timeout");
            return;
        }
        result = host_perform_handshake(&conn, &host_cfg, &host_caps, vec![display], None) => match result {
            Ok(s) => s,
            Err(e) => {
                warn!(error = %e, "mobile host handshake failed");
                conn.close(1, b"handshake failed");
                return;
            }
        },
    };

    // A successful desktop handshake is required before taking ownership. Serialize
    // the swap with host shutdown, then wait for all old capture/input callbacks.
    let (stop_tx, mut stop_rx) = watch::channel(DesktopSessionState::Running);
    {
        let Ok(mut active) = active_peer_stop.lock() else {
            return;
        };
        if conn.is_closed() || shutdown.has_changed().is_err() {
            conn.close(0, b"mobile host stopped");
            return;
        }
        if let Some(prev) = active.replace(stop_tx) {
            prev.send_if_modified(DesktopSessionState::replace_if_running);
        }
    }
    let _guard = desktop_gate.lock().await;
    let state = *stop_rx.borrow();
    if conn.is_closed() || state != DesktopSessionState::Running {
        conn.close(state.close_code(), b"mobile host session ended");
        return;
    }
    let peer_id = conn.remote_id().to_string();
    let client_name = session.client_device_name.clone();
    let client_os = os_kind_label(session.client_os);
    cb.on_peer_connected(peer_id, client_name.clone(), client_os);
    cb.on_status_changed(
        true,
        relay_online,
        Some(client_name.clone()),
        format!("正在被 {client_name} 控制"),
    );

    let target_fps = session.preference.target_fps.clamp(15, 60);
    let (frame_tx, mut frame_rx) = mpsc::channel::<MobileHostOutboundFrame>(4);
    if let Ok(mut g) = active_video_tx.lock() {
        *g = Some(frame_tx);
    }
    cb.on_capture_start(screen_w, screen_h, target_fps, 4_000);

    // 1. Video frame transmitter using DualTrackVideoSender (P2P FEC + Relay MoQ).
    let conn_vid = conn.clone();
    let video_task = tokio::spawn(async move {
        let mut sender = conn_vid.video_sender();
        while let Some(frame) = frame_rx.recv().await {
            let metrics = conn_vid.link_metrics(0.0);
            let desc = FecFrameDescriptor {
                frame_id: frame.frame_id,
                display_id: 0,
                codec: frame.codec,
                chroma: ChromaSubsampling::Yuv420,
                bit_depth: BitDepth::Bit8,
                is_keyframe: frame.is_keyframe,
                timestamp_us: frame.timestamp_us,
            };
            if let Err(e) = sender
                .send_frame(metrics.delivery_mode, desc, 0, &frame.payload, 0.0)
                .await
            {
                warn!(error = %e, "mobile host video frame send failed");
                break;
            }
        }
    });

    // 2. Datagram handler (PingProbe reply + PointerMove).
    let conn_dg = conn.clone();
    let cb_dg = Arc::clone(&cb);
    let host_input = Arc::new(Mutex::new(MobileHostInput::default()));
    let gate_dg = Arc::clone(&host_input);
    let input_dg = Arc::clone(&input_enabled);
    let dg_task = tokio::spawn(async move {
        let mut reply_seq = 0u32;
        while let Ok(raw) = conn_dg.read_datagram().await {
            let Ok((hdr, _)) = DatagramHeader::decode(raw.clone()) else {
                continue;
            };
            match hdr.kind {
                DatagramKind::PingProbe => {
                    if let Ok((_, probe)) = decode_datagram_payload::<PingProbePayload>(raw) {
                        if !probe.is_reply {
                            reply_seq = reply_seq.wrapping_add(1);
                            let _ = conn_dg.send_ping_probe(
                                reply_seq,
                                now_us(),
                                &PingProbePayload {
                                    probe_id: probe.probe_id,
                                    is_reply: true,
                                    sender_timestamp_us: now_us(),
                                    echoed_timestamp_us: probe.sender_timestamp_us,
                                },
                            );
                        }
                    }
                }
                DatagramKind::PointerMove => {
                    let Ok(gate) = gate_dg.lock() else { continue };
                    if !gate.allowed(&input_dg) {
                        continue;
                    }
                    if let Ok((_, ptr)) = decode_datagram_payload::<PointerMoveDatagram>(raw) {
                        cb_dg.on_pointer_event(
                            "move".to_string(),
                            ptr.point.x,
                            ptr.point.y,
                            String::new(),
                            false,
                            0.0,
                        );
                    }
                }
                _ => {}
            }
        }
    });

    // 3. Reliable input stream handler (mouse buttons, wheel, keyboard).
    let conn_uni = conn.clone();
    let cb_uni = Arc::clone(&cb);
    let gate_uni = Arc::clone(&host_input);
    let input_uni = Arc::clone(&input_enabled);
    let mut input_streams = tokio::task::JoinSet::new();
    let accept_input = async {
        while let Ok(ch) = conn_uni.accept_uni_channel().await {
            while input_streams.try_join_next().is_some() {}
            if let IncomingUniChannel::ReliableInput(mut rx) = ch {
                let cb_in = Arc::clone(&cb_uni);
                let gate_in = Arc::clone(&gate_uni);
                let input_in = Arc::clone(&input_uni);
                input_streams.spawn(async move {
                    while let Ok(Some(ev)) = rx.recv().await {
                        let Ok(mut gate) = gate_in.lock() else { break };
                        if !gate.allowed(&input_in)
                            && !matches!(ev, ReliableInputEvent::ReleaseAllKeys)
                        {
                            continue;
                        }
                        match ev {
                            ReliableInputEvent::MouseButton {
                                point,
                                button,
                                state,
                            } => {
                                let btn = match button {
                                    MouseButton::Right => "right",
                                    MouseButton::Middle => "middle",
                                    _ => "left",
                                };
                                cb_in.on_pointer_event(
                                    "button".to_string(),
                                    point.x,
                                    point.y,
                                    btn.to_string(),
                                    state == KeyState::Pressed,
                                    0.0,
                                );
                            }
                            ReliableInputEvent::MouseWheel { point, delta_y, .. } => {
                                cb_in.on_pointer_event(
                                    "wheel".to_string(),
                                    point.x,
                                    point.y,
                                    String::new(),
                                    false,
                                    delta_y,
                                );
                            }
                            ReliableInputEvent::Key { hid_usage, state } => {
                                gate.keys.record(hid_usage, state);
                                cb_in.on_key_event(hid_usage, state == KeyState::Pressed);
                            }
                            ReliableInputEvent::ReleaseAllKeys => gate.reset(cb_in.as_ref()),
                        }
                    }
                });
            }
        }
        std::future::pending::<()>().await;
    };

    // 4. Control stream handler (DirectUpgradeOffer, RequestKeyframe, SystemShortcut).
    let (mut ctrl_tx, mut ctrl_rx) = session.control.split();
    let (out_tx, mut out_rx) = mpsc::channel::<ControlMessage>(16);
    let ctrl_send_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ctrl_tx.send(&msg).await.is_err() {
                break;
            }
        }
    });

    let conn_ctrl = conn.clone();
    let gate_ctrl = Arc::clone(&host_input);
    let cb_ctrl = Arc::clone(&cb);
    let ctrl_recv_task = tokio::spawn(async move {
        while let Ok(Some(msg)) = ctrl_rx.recv().await {
            match msg {
                ControlMessage::RequestKeyframe { .. } => {
                    cb_ctrl.on_request_keyframe();
                }
                ControlMessage::DirectUpgradeOffer(viewer_offer) => {
                    let conn_p = conn_ctrl.clone();
                    let tx_p = out_tx.clone();
                    let cb_p = Arc::clone(&cb_ctrl);
                    tokio::spawn(async move {
                        if let Ok(prep) = DirectPunchPrepared::prepare(&[], false).await {
                            let _ = tx_p
                                .send(ControlMessage::DirectUpgradeOffer(prep.offer.clone()))
                                .await;
                            let local_secret = conn_p.local_secret_key().clone();
                            let remote_id = conn_p.remote_id();
                            if let Ok(link) = prep
                                .punch_and_establish(true, &local_secret, remote_id, viewer_offer)
                                .await
                            {
                                conn_p.attach_direct_link(link);
                                cb_p.on_request_keyframe();
                            }
                        }
                    });
                }
                ControlMessage::SetInputMode { view_only, .. } => {
                    let Ok(mut gate) = gate_ctrl.lock() else {
                        break;
                    };
                    gate.view_only = view_only;
                    if view_only {
                        gate.reset(cb_ctrl.as_ref());
                    }
                }
                ControlMessage::SendSystemShortcut(sc) => {
                    let Ok(gate) = gate_ctrl.lock() else { break };
                    if !gate.allowed(&input_enabled) {
                        continue;
                    }
                    let code = match sc {
                        SystemShortcut::ShowDesktop => 0xE3,  // Home
                        SystemShortcut::SwitchWindow => 0x2B, // Recents
                        _ => 0x29,                            // Back
                    };
                    cb_ctrl.on_key_event(code, true);
                    cb_ctrl.on_key_event(code, false);
                }
                _ => {}
            }
        }
    });

    tokio::select! {
        _ = accept_input => {}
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

    if let Ok(mut g) = active_video_tx.lock() {
        *g = None;
    }
    conn.close(0, b"mobile session ended");
    // Hold the desktop gate until every old input callback has returned. A detached
    // stream could otherwise deliver events under the next controller's permissions.
    video_task.abort();
    dg_task.abort();
    ctrl_send_task.abort();
    ctrl_recv_task.abort();
    input_streams.shutdown().await;
    let _ = tokio::join!(video_task, dg_task, ctrl_send_task, ctrl_recv_task);
    if let Ok(mut gate) = host_input.lock() {
        gate.reset(cb.as_ref());
    }
    cb.on_capture_stop();
    cb.on_status_changed(
        true,
        relay_online,
        None,
        "等待电脑端连接（已恢复就绪）".to_string(),
    );
}

// ============================================================================
// Live Remote Desktop Viewer Session (`MobileViewerSession`)
// ============================================================================

#[derive(uniffi::Object)]
pub struct MobileViewerSession {
    rt: Arc<Runtime>,
    reliable_tx: mpsc::UnboundedSender<ReliableInputEvent>,
    pointer_tx: mpsc::UnboundedSender<PointerMoveDatagram>,
    ctrl_cmd_tx: mpsc::UnboundedSender<ControlMessage>,
    view_only: Arc<AtomicBool>,
    // Display ids the Host announced for the live connection; `None` until the first
    // handshake. Fail-closed: an unannounced, cleared or unknown display never receives input.
    known_displays: Arc<Mutex<Option<HashSet<u32>>>>,
    // Bumped by every mode change, revocation and disconnect, so a delayed key release can
    // tell that the permission or connection it was queued under no longer applies.
    input_epoch: Arc<AtomicU64>,
    stop_tx: watch::Sender<bool>,
}

impl MobileViewerSession {
    /// Reject pointer input that cannot address a real remote pixel: a non-finite coordinate
    /// (`NaN` or `±Inf`), or a display the Host never announced. Both would otherwise land on
    /// an arbitrary screen or overflow a Host scroll delta.
    fn accepts_point(&self, display_id: u32, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        match self.known_displays.lock() {
            // Fail-closed in every uncertain state: no handshake yet, an emptied display set,
            // a removed display id, or a poisoned lock.
            Ok(known) => match known.as_ref() {
                Some(ids) => ids.contains(&display_id),
                None => false,
            },
            Err(_) => false,
        }
    }
}

fn publish_known_displays(slot: &Arc<Mutex<Option<HashSet<u32>>>>, displays: &[DisplayDescriptor]) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(displays.iter().map(|d| d.display_id).collect());
    }
}

#[uniffi::export]
impl MobileViewerSession {
    pub fn send_pointer_move(&self, display_id: u32, x: f32, y: f32, dx: i16, dy: i16) {
        if self.view_only.load(Ordering::SeqCst) || !self.accepts_point(display_id, x, y) {
            return;
        }
        let _ = self.pointer_tx.send(PointerMoveDatagram {
            point: NormalizedPoint {
                display_id,
                x: x.clamp(0.0, 1.0),
                y: y.clamp(0.0, 1.0),
            },
            relative_dx: dx,
            relative_dy: dy,
        });
    }

    pub fn send_mouse_button(
        &self,
        display_id: u32,
        x: f32,
        y: f32,
        button: String,
        pressed: bool,
    ) {
        if self.view_only.load(Ordering::SeqCst) || !self.accepts_point(display_id, x, y) {
            return;
        }
        let btn = match button.trim().to_ascii_lowercase().as_str() {
            "right" => MouseButton::Right,
            "middle" => MouseButton::Middle,
            "back" => MouseButton::Back,
            "forward" => MouseButton::Forward,
            _ => MouseButton::Left,
        };
        let _ = self.reliable_tx.send(ReliableInputEvent::MouseButton {
            point: NormalizedPoint {
                display_id,
                x: x.clamp(0.0, 1.0),
                y: y.clamp(0.0, 1.0),
            },
            button: btn,
            state: if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            },
        });
    }

    pub fn send_mouse_wheel(&self, display_id: u32, x: f32, y: f32, delta_x: f32, delta_y: f32) {
        // A non-finite delta would reach a Host scroll conversion such as `Int32(deltaY.rounded())`.
        if self.view_only.load(Ordering::SeqCst)
            || !self.accepts_point(display_id, x, y)
            || !delta_x.is_finite()
            || !delta_y.is_finite()
        {
            return;
        }
        let _ = self.reliable_tx.send(ReliableInputEvent::MouseWheel {
            point: NormalizedPoint {
                display_id,
                x: x.clamp(0.0, 1.0),
                y: y.clamp(0.0, 1.0),
            },
            delta_x,
            delta_y,
            pixel_precise: true,
        });
    }

    pub fn send_key(&self, hid_usage: u16, pressed: bool) {
        if self.view_only.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.reliable_tx.send(ReliableInputEvent::Key {
            hid_usage,
            state: if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            },
        });
    }

    /// Press a multi-key HID chord in order and release in reverse order (for mobile toolbar buttons).
    pub fn send_shortcut_sequence(&self, hid_usages: Vec<u16>) {
        if self.view_only.load(Ordering::SeqCst) || hid_usages.is_empty() {
            return;
        }
        let tx = self.reliable_tx.clone();
        let epoch = self.input_epoch.load(Ordering::SeqCst);
        let epoch_flag = Arc::clone(&self.input_epoch);
        let view_only = Arc::clone(&self.view_only);
        let stop_rx = self.stop_tx.subscribe();
        // Queue presses before returning, so a later mode reset cannot overtake them.
        for &code in &hid_usages {
            self.send_key(code, true);
        }
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(16)).await;
            // A mode change, revocation or disconnect already reset the Host key state, and a
            // release queued for a closed connection must never land on its replacement.
            if *stop_rx.borrow()
                || stop_rx.has_changed().is_err()
                || view_only.load(Ordering::SeqCst)
                || epoch_flag.load(Ordering::SeqCst) != epoch
            {
                return;
            }
            for &code in hid_usages.iter().rev() {
                let _ = tx.send(ReliableInputEvent::Key {
                    hid_usage: code,
                    state: KeyState::Released,
                });
            }
        });
    }

    pub fn send_system_shortcut(&self, name: String) {
        if self.view_only.load(Ordering::SeqCst) {
            return;
        }
        let sc = match name.trim().to_ascii_lowercase().as_str() {
            "ctrl_alt_del" => SystemShortcut::CtrlAltDel,
            "lock" => SystemShortcut::LockScreen,
            "task_mgr" => SystemShortcut::TaskManager,
            "show_desktop" => SystemShortcut::ShowDesktop,
            "switch_window" => SystemShortcut::SwitchWindow,
            "search" => SystemShortcut::SpotlightOrSearch,
            _ => return,
        };
        let _ = self
            .ctrl_cmd_tx
            .send(ControlMessage::SendSystemShortcut(sc));
    }

    pub fn send_clipboard_text(&self, text: String) {
        let _ = self.ctrl_cmd_tx.send(ControlMessage::ClipboardText(text));
    }

    pub fn select_display(&self, display_id: u32) {
        let _ = self
            .ctrl_cmd_tx
            .send(ControlMessage::SelectDisplay { display_id });
    }

    pub fn request_keyframe(&self, display_id: u32) {
        let _ = self.ctrl_cmd_tx.send(ControlMessage::RequestKeyframe {
            display_id,
            reason: KeyframeReason::PacketLoss,
        });
    }

    pub fn update_quality(&self, quality_preset: String, target_fps: u16) {
        let _ = self
            .ctrl_cmd_tx
            .send(ControlMessage::UpdatePreference(SessionPreference {
                quality_preset: parse_quality_preset(&quality_preset),
                target_fps: target_fps.clamp(15, 60),
                prefer_444: false,
                match_viewer_resolution: false,
                modifier_map: ModifierMapMode::Native,
                invert_scroll: false,
                enable_clipboard_sync: true,
                enable_audio: false,
            }));
    }

    pub fn set_view_only(&self, view_only: bool) {
        // SeqCst pairs the mode flag with the epoch bump and the reset below, so a delayed
        // key release observes a consistent (mode, epoch) pair.
        self.input_epoch.fetch_add(1, Ordering::SeqCst);
        let was_view_only = self.view_only.swap(view_only, Ordering::SeqCst);
        if view_only && !was_view_only {
            // Ordered after the last press, even if the control stream arrives first.
            let _ = self.reliable_tx.send(ReliableInputEvent::ReleaseAllKeys);
        }
        let _ = self.ctrl_cmd_tx.send(ControlMessage::SetInputMode {
            relative_mouse: false,
            view_only,
        });
    }

    pub fn set_privacy_screen(&self, enabled: bool) {
        let _ = self
            .ctrl_cmd_tx
            .send(ControlMessage::SetPrivacyScreen(PrivacyScreenConfig {
                enabled,
                mode: PrivacyScreenMode::SolidBlack,
                block_local_input: false,
            }));
    }

    pub fn send_power_action(&self, action: String) {
        let act = match action.trim().to_ascii_lowercase().as_str() {
            "lock" => RemotePowerAction::LockScreen,
            "sleep" => RemotePowerAction::Sleep,
            "restart" => RemotePowerAction::Restart,
            "shutdown" => RemotePowerAction::Shutdown,
            _ => return,
        };
        let _ = self.ctrl_cmd_tx.send(ControlMessage::PowerAction(act));
    }

    pub fn disconnect(&self) {
        // Invalidate queued delayed releases before the connection is torn down.
        self.input_epoch.fetch_add(1, Ordering::SeqCst);
        let _ = self.reliable_tx.send(ReliableInputEvent::ReleaseAllKeys);
        let _ = self.stop_tx.send(true);
    }
}

enum MobileViewerCycleOutcome {
    HandoverReady {
        new_conn: Box<AetherConnection>,
        switch_event: aether_core::transport::relay_failover::RelaySwitchEvent,
    },
    AutoReconnect {
        last_reason: String,
    },
    Finished(String),
}

async fn wait_mobile_stop(stop_rx: &mut watch::Receiver<bool>) {
    if *stop_rx.borrow() {
        return;
    }
    loop {
        if stop_rx.changed().await.is_err() || *stop_rx.borrow() {
            return;
        }
    }
}

fn is_mobile_intentional_remote_close(
    conn: &AetherConnection,
    replacement_ready: bool,
) -> Option<String> {
    let (code, reason) = conn.application_close_reason()?;
    if code == aether_core::transport::iroh_backend::CLOSE_CODE_UNAUTHORIZED {
        return Some("远端拒绝连接（未在被控端授权列表中）".to_string());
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

async fn dial_mobile_peer_for_handover(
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
            _ = wait_mobile_stop(&mut stop_rx) => return None,
            res = tokio::time::timeout(Duration::from_secs(4), connect_fut) => res,
        };
        if let Ok(Ok(conn)) = attempt {
            return Some(conn);
        }
        tokio::select! {
            _ = wait_mobile_stop(&mut stop_rx) => return None,
            _ = tokio::time::sleep(Duration::from_millis(400)) => {}
        }
    }
    None
}

// reason: internal viewer pipeline wiring UniFFI session channels across seamless handovers
#[allow(clippy::too_many_arguments)]
async fn run_mobile_viewer_pipeline(
    pool: Arc<EndpointPool>,
    viewer_cfg: ViewerConfig,
    target_addr: EndpointAddr,
    mut reliable_rx: mpsc::UnboundedReceiver<ReliableInputEvent>,
    mut pointer_rx: mpsc::UnboundedReceiver<PointerMoveDatagram>,
    mut ctrl_cmd_rx: mpsc::UnboundedReceiver<ControlMessage>,
    view_only_flag: Arc<AtomicBool>,
    known_displays: Arc<Mutex<Option<HashSet<u32>>>>,
    mut stop_rx: watch::Receiver<bool>,
    callback: Arc<dyn MobileViewerCallback>,
) -> anyhow::Result<String> {
    let endpoint = pool
        .acquire(
            &viewer_cfg.transport,
            Role::Viewer(target_addr.id),
            Some(stop_rx.clone()),
        )
        .await?;
    let multi_relay_enabled = endpoint.configured_relay_urls().len() >= 2;
    let mut relay_switch_rx = endpoint.subscribe_relay_switches();

    let active_reliable_tx: Arc<
        std::sync::RwLock<Option<mpsc::UnboundedSender<ReliableInputEvent>>>,
    > = Arc::new(std::sync::RwLock::new(None));
    let active_pointer_tx: Arc<
        std::sync::RwLock<Option<mpsc::UnboundedSender<PointerMoveDatagram>>>,
    > = Arc::new(std::sync::RwLock::new(None));
    let rel_slot = Arc::clone(&active_reliable_tx);
    let rel_router = tokio::spawn(async move {
        while let Some(ev) = reliable_rx.recv().await {
            if let Ok(g) = rel_slot.read() {
                if let Some(tx) = g.as_ref() {
                    let _ = tx.send(ev);
                }
            }
        }
    });
    let ptr_slot = Arc::clone(&active_pointer_tx);
    let ptr_router = tokio::spawn(async move {
        while let Some(pt) = pointer_rx.recv().await {
            if let Ok(g) = ptr_slot.read() {
                if let Some(tx) = g.as_ref() {
                    let _ = tx.send(pt);
                }
            }
        }
    });

    let mut saved_select_display: Option<ControlMessage> = None;
    let mut saved_update_pref: Option<ControlMessage> = None;
    let mut saved_privacy_cmd: Option<ControlMessage> = None;
    let mut pre_connected: Option<AetherConnection> = None;
    let mut is_handover = false;
    let mut pending_post_notice: Option<String> = None;
    let mut auto_reconnect_streak: u32 = 0;

    let final_result: anyhow::Result<String> = loop {
        if *stop_rx.borrow() {
            if let Some(stale) = pre_connected.take() {
                stale.close(0, b"mobile user disconnect");
            }
            break Ok("已主动断开连接".to_string());
        }
        let conn = if let Some(ready) = pre_connected.take() {
            ready
        } else {
            let dial_addr = if let Some(active_relay) = endpoint.active_relay_url() {
                endpoint.peer_addr_with_relay(&target_addr, &active_relay)
            } else {
                target_addr.clone()
            };
            let connect_fut = endpoint.connect(dial_addr);
            let dial_timeout = if is_handover {
                Duration::from_secs(8)
            } else {
                Duration::from_secs(22)
            };
            tokio::select! {
                _ = wait_mobile_stop(&mut stop_rx) => {
                    break Ok("已取消连接".to_string());
                }
                res = tokio::time::timeout(dial_timeout, connect_fut) => {
                    match res {
                        Ok(Ok(c)) => c,
                        Ok(Err(e)) => {
                            if is_handover && multi_relay_enabled && auto_reconnect_streak < 3 {
                                auto_reconnect_streak += 1;
                                tokio::select! {
                                    _ = wait_mobile_stop(&mut stop_rx) => break Ok("已主动断开连接".to_string()),
                                    _ = tokio::time::sleep(Duration::from_millis(800)) => continue,
                                }
                            }
                            break Err(e.into());
                        }
                        Err(_) => {
                            if is_handover && multi_relay_enabled && auto_reconnect_streak < 3 {
                                auto_reconnect_streak += 1;
                                continue;
                            }
                            break Err(anyhow::anyhow!(
                                "连接超时（请确认电脑端已开启被控、中继配置一致且已信任本机 ID）"
                            ));
                        }
                    }
                }
            }
        };

        let cycle_started_at = Instant::now();
        let outcome = run_mobile_viewer_single_connection(
            &endpoint,
            conn.clone(),
            &viewer_cfg,
            &target_addr,
            multi_relay_enabled,
            is_handover,
            pending_post_notice.take(),
            &active_reliable_tx,
            &active_pointer_tx,
            &mut ctrl_cmd_rx,
            &mut saved_select_display,
            &mut saved_update_pref,
            &mut saved_privacy_cmd,
            &view_only_flag,
            &known_displays,
            &mut stop_rx,
            &mut relay_switch_rx,
            &callback,
        )
        .await;

        // Close this cycle's streams even on an early error. Other roles stay connected.
        conn.close(0, b"mobile viewer cycle ended");
        if cycle_started_at.elapsed() >= Duration::from_secs(10) {
            auto_reconnect_streak = 0;
        }

        match outcome {
            Ok(MobileViewerCycleOutcome::HandoverReady {
                new_conn,
                switch_event,
            }) => {
                if *stop_rx.borrow() {
                    new_conn.close(0, b"mobile user disconnect");
                    break Ok("已主动断开连接".to_string());
                }
                is_handover = true;
                auto_reconnect_streak = 0;
                pre_connected = Some(*new_conn);
                pending_post_notice = Some(if switch_event.is_primary {
                    "已无感切回优先主中继".to_string()
                } else {
                    format!("已无感切换至备用中继 #{}", switch_event.to_index)
                });
                continue;
            }
            Ok(MobileViewerCycleOutcome::AutoReconnect { last_reason }) => {
                if *stop_rx.borrow() || !multi_relay_enabled || auto_reconnect_streak >= 3 {
                    break Ok(last_reason);
                }
                is_handover = true;
                auto_reconnect_streak += 1;
                if !*stop_rx.borrow() {
                    callback
                        .on_host_notice(1, "中继波动，正在自动切换备用中继恢复连接…".to_string());
                }
                tokio::select! {
                    _ = wait_mobile_stop(&mut stop_rx) => break Ok("已主动断开连接".to_string()),
                    _ = tokio::time::timeout(Duration::from_secs(3), relay_switch_rx.recv()) => {}
                }
                pending_post_notice = Some("已自动切换中继并恢复连接".to_string());
                continue;
            }
            Ok(MobileViewerCycleOutcome::Finished(reason)) => break Ok(reason),
            Err(err) => {
                if is_handover
                    && multi_relay_enabled
                    && auto_reconnect_streak < 3
                    && !*stop_rx.borrow()
                {
                    auto_reconnect_streak += 1;
                    tokio::select! {
                        _ = wait_mobile_stop(&mut stop_rx) => break Ok("已主动断开连接".to_string()),
                        _ = tokio::time::sleep(Duration::from_millis(600)) => continue,
                    }
                }
                break Err(err);
            }
        }
    };

    if let Ok(mut g) = active_reliable_tx.write() {
        *g = None;
    }
    if let Ok(mut g) = active_pointer_tx.write() {
        *g = None;
    }
    rel_router.abort();
    ptr_router.abort();
    endpoint.release().await;
    if let Ok(ref reason) = final_result {
        info!(reason = %reason, "mobile viewer pipeline stopped");
    }
    final_result
}

fn mobile_viewer_caps() -> ClientCapabilities {
    // Prefer 8-bit H.264 / HEVC so every Android MediaCodec & Apple VideoToolbox Surface decodes
    // smoothly with zero 10-bit format mismatch.
    ClientCapabilities {
        protocol_version: PROTOCOL_VERSION,
        os: mobile_os_kind(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        supported_codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
        supported_chroma: vec![ChromaSubsampling::Yuv420],
        supported_bit_depths: vec![BitDepth::Bit8],
        supports_still_rgb_refinement: false,
        max_width: 2560,
        max_height: 1600,
        max_fps: 60,
    }
}

// reason: internal single-connection mobile viewer cycle sharing router handles across handovers
#[allow(clippy::too_many_arguments)]
async fn run_mobile_viewer_single_connection(
    endpoint: &AetherEndpoint,
    conn: AetherConnection,
    viewer_cfg: &ViewerConfig,
    target_addr: &EndpointAddr,
    multi_relay_enabled: bool,
    is_handover: bool,
    post_handover_notice: Option<String>,
    active_reliable_tx: &Arc<std::sync::RwLock<Option<mpsc::UnboundedSender<ReliableInputEvent>>>>,
    active_pointer_tx: &Arc<std::sync::RwLock<Option<mpsc::UnboundedSender<PointerMoveDatagram>>>>,
    ctrl_cmd_rx: &mut mpsc::UnboundedReceiver<ControlMessage>,
    saved_select_display: &mut Option<ControlMessage>,
    saved_update_pref: &mut Option<ControlMessage>,
    saved_privacy_cmd: &mut Option<ControlMessage>,
    view_only_flag: &Arc<AtomicBool>,
    known_displays: &Arc<Mutex<Option<HashSet<u32>>>>,
    stop_rx: &mut watch::Receiver<bool>,
    relay_switch_rx: &mut tokio::sync::broadcast::Receiver<
        aether_core::transport::relay_failover::RelaySwitchEvent,
    >,
    callback: &Arc<dyn MobileViewerCallback>,
) -> anyhow::Result<MobileViewerCycleOutcome> {
    let target_id_text = target_addr.id.to_string();

    let caps = mobile_viewer_caps();

    let session = tokio::select! {
        _ = wait_mobile_stop(stop_rx) => {
            conn.close(0, b"mobile user disconnect");
            return Ok(MobileViewerCycleOutcome::Finished("已主动断开连接".to_string()));
        }
        res = viewer_perform_handshake(&conn, viewer_cfg, caps, None) => match res {
            Ok(s) => s,
            Err(e) => {
                if let Some(reason) = is_mobile_intentional_remote_close(&conn, false) {
                    return Ok(MobileViewerCycleOutcome::Finished(reason));
                }
                conn.close(1, b"handshake error");
                return Err(e.into());
            }
        }
    };
    if *stop_rx.borrow() {
        conn.close(0, b"mobile user disconnect");
        return Ok(MobileViewerCycleOutcome::Finished(
            "已主动断开连接".to_string(),
        ));
    }

    // Publish input routes only after stream setup succeeds.
    let input_tx = match conn.open_reliable_input_stream().await {
        Ok(stream) => stream,
        Err(err) => {
            if let Some(reason) = is_mobile_intentional_remote_close(&conn, false) {
                return Ok(MobileViewerCycleOutcome::Finished(reason));
            }
            return Err(err.into());
        }
    };

    let negotiated = session.negotiated;
    let disp_w = session.displays.first().map(|d| d.width).unwrap_or(1920);
    let disp_h = session.displays.first().map(|d| d.height).unwrap_or(1080);
    publish_known_displays(known_displays, &session.displays);

    if !is_handover {
        callback.on_connected(MobileViewerConnectInfo {
            host_name: session.host_name.clone(),
            host_id: target_id_text,
            host_os: os_kind_label(session.host_os),
            codec: codec_label(negotiated.codec),
            bit_depth: match negotiated.bit_depth {
                BitDepth::Bit10 => 10,
                BitDepth::Bit8 => 8,
            },
            display_width: disp_w,
            display_height: disp_h,
            displays: session.displays.iter().map(to_mobile_display).collect(),
        });
    } else {
        callback.on_displays_updated(session.displays.iter().map(to_mobile_display).collect());
        if let Some(notice) = post_handover_notice {
            callback.on_host_notice(0, notice);
        }
    }

    let (cycle_rel_tx, cycle_rel_rx) = mpsc::unbounded_channel();
    let (cycle_ptr_tx, cycle_ptr_rx) = mpsc::unbounded_channel();
    if let Ok(mut g) = active_reliable_tx.write() {
        *g = Some(cycle_rel_tx);
    }
    if let Ok(mut g) = active_pointer_tx.write() {
        *g = Some(cycle_ptr_tx);
    }

    let input_task = spawn_reliable_input_sender(conn.clone(), input_tx, cycle_rel_rx);
    let ptr_task = spawn_pointer_coalescer(conn.clone(), cycle_ptr_rx);

    let (mut ctrl_sender, mut ctrl_receiver) = session.control.split();
    let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::channel::<ControlMessage>(32);
    let direct_offer_tx = spawn_viewer_direct_upgrade(conn.clone(), ctrl_out_tx.clone());
    if view_only_flag.load(Ordering::SeqCst) {
        let _ = ctrl_out_tx.try_send(ControlMessage::SetInputMode {
            relative_mouse: false,
            view_only: true,
        });
    }
    if is_handover {
        if let Some(cmd) = saved_select_display.clone() {
            let _ = ctrl_out_tx.try_send(cmd);
        }
        if let Some(cmd) = saved_update_pref.clone() {
            let _ = ctrl_out_tx.try_send(cmd);
        }
        if let Some(cmd) = saved_privacy_cmd.clone() {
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

    let ctrl_tx_task = tokio::spawn(async move {
        while let Some(msg) = ctrl_out_rx.recv().await {
            if ctrl_sender.send(&msg).await.is_err() {
                break;
            }
        }
    });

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
                    warn!(error = %e, "mobile viewer uni-stream acceptor ended");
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

    let mut sequencer = VideoFrameSequencer::default();
    let mut reassembler = FecReassembler::default();
    let mut ping_interval = tokio::time::interval(Duration::from_millis(500));
    let mut ping_seq = 0u32;
    let mut frame_count = 0u32;
    let mut window_bytes = 0u64;
    let mut fec_recoveries = 0u32;
    let mut fps_window_start = Instant::now();
    let mut last_peer_activity = Instant::now();
    let mut last_rtt_ms = 0.0f32;
    let mut queue_delay_tracker = aether_core::media::adaptive::DelayGradientTracker::default();
    let mut last_pli_sent = Instant::now() - Duration::from_secs(1);
    let mut end_reason = "远端已关闭会话".to_string();

    let emit_frame = |raw_enc: EncodedFrame,
                      sequencer: &mut VideoFrameSequencer,
                      last_pli_sent: &mut Instant,
                      ctrl_out_tx: &mpsc::Sender<ControlMessage>,
                      cb: &Arc<dyn MobileViewerCallback>| {
        let now = Instant::now();
        let outcome = sequencer.push(raw_enc, now);
        if let Some(disp) = outcome.request_pli_display {
            if last_pli_sent.elapsed() >= Duration::from_millis(350) {
                *last_pli_sent = now;
                let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                    display_id: disp,
                    reason: KeyframeReason::PacketLoss,
                });
            }
        }
        for enc in outcome.ready {
            cb.on_video_frame(MobileEncodedFrame {
                frame_id: enc.frame_id,
                display_id: enc.display_id,
                codec: codec_label(enc.codec),
                is_keyframe: enc.is_keyframe,
                timestamp_us: enc.timestamp_us,
                payload: enc.payload.to_vec(),
            });
        }
    };

    let mut cycle_outcome: Option<MobileViewerCycleOutcome> = None;
    let (handover_tx, mut handover_rx) = mpsc::channel::<(
        AetherConnection,
        aether_core::transport::relay_failover::RelaySwitchEvent,
    )>(1);
    let mut handover_task: Option<tokio::task::JoinHandle<()>> = None;

    loop {
        tokio::select! {
            _ = wait_mobile_stop(stop_rx) => {
                end_reason = "已主动断开连接".to_string();
                conn.close(0, b"mobile user disconnect");
                cycle_outcome = Some(MobileViewerCycleOutcome::Finished(end_reason.clone()));
                break;
            }
            Ok(sw) = relay_switch_rx.recv() => {
                let metrics = conn.link_metrics(0.0);
                if metrics.path_mode == PathMode::DirectP2p {
                    info!(
                        to = %sw.to_url,
                        is_primary = sw.is_primary,
                        "mobile relay switched while on DirectP2p; keeping live direct link untouched"
                    );
                } else {
                    let notice = if sw.is_primary {
                        "高优先级主中继已恢复，正在无感切回…".to_string()
                    } else {
                        format!("主中继异常，正在无感切至备用中继 #{}…", sw.to_index)
                    };
                    callback.on_host_notice(0, notice);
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
                            dial_mobile_peer_for_handover(ep_c, addr_c, to_url, stop_c).await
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
                    "mobile Make-Before-Break handover ready; swapping active relay stream"
                );
                cycle_outcome = Some(MobileViewerCycleOutcome::HandoverReady {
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
                    let _ = ctrl_out_tx.try_send(ControlMessage::Heartbeat { unix_ms: now / 1000 });
                }
                if let Some(disp) = sequencer.poll_gap_timeout(Instant::now()) {
                    if last_pli_sent.elapsed() >= Duration::from_millis(350) {
                        last_pli_sent = Instant::now();
                        let _ = ctrl_out_tx.try_send(ControlMessage::RequestKeyframe {
                            display_id: disp,
                            reason: KeyframeReason::PacketLoss,
                        });
                    }
                }
                if last_peer_activity.elapsed() >= Duration::from_secs(10) {
                    end_reason = "远端连接超时无响应".to_string();
                    break;
                }

                let elapsed = fps_window_start.elapsed().as_secs_f32();
                if elapsed >= 0.9 {
                    let fps = (frame_count as f32) / elapsed;
                    let bitrate_kbps = ((window_bytes as f32) * 8.0) / (elapsed * 1000.0);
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
                        decode_ms: 0.0,
                        fps,
                        bitrate_kbps: bitrate_kbps.round() as u32,
                    }));
                    callback.on_telemetry(MobileTelemetry {
                        path_mode: path_mode_label(metrics.path_mode),
                        delivery_mode: delivery_mode_label(metrics.delivery_mode),
                        rtt_ms,
                        fps,
                        bitrate_kbps,
                        packet_loss_pct: loss_pct,
                        fec_recoveries,
                    });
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
                let Ok((hdr, _)) = DatagramHeader::decode(raw.clone()) else { continue };
                match hdr.kind {
                    DatagramKind::VideoShard => {
                        window_bytes = window_bytes.saturating_add(raw.len() as u64);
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
                                emit_frame(
                                    EncodedFrame {
                                        frame_id: frame.frame_id,
                                        display_id: frame.display_id,
                                        codec: frame.codec,
                                        chroma: frame.chroma,
                                        bit_depth: frame.bit_depth,
                                        is_keyframe: frame.is_keyframe,
                                        timestamp_us: frame.timestamp_us,
                                        encode_us: 0,
                                        payload: frame.payload,
                                    },
                                    &mut sequencer,
                                    &mut last_pli_sent,
                                    &ctrl_out_tx,
                                    callback,
                                );
                            }
                            Ok(ReassembleOutcome::Incomplete { lost_frames }) => {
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
                                last_rtt_ms = receive_us.saturating_sub(probe.echoed_timestamp_us) as f32 / 1000.0;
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
                if let IncomingUniChannel::VideoFrame { header, payload } = uni {
                    window_bytes = window_bytes.saturating_add(payload.len() as u64);
                    frame_count += 1;
                    emit_frame(
                        EncodedFrame {
                            frame_id: header.frame_id,
                            display_id: header.display_id,
                            codec: header.codec,
                            chroma: header.chroma,
                            bit_depth: header.bit_depth,
                            is_keyframe: header.is_keyframe,
                            timestamp_us: header.timestamp_us,
                            encode_us: header.encode_us,
                            payload,
                        },
                        &mut sequencer,
                        &mut last_pli_sent,
                        &ctrl_out_tx,
                        callback,
                    );
                }
            }
            maybe_cmd = ctrl_cmd_rx.recv() => {
                if let Some(cmd) = maybe_cmd {
                    match &cmd {
                        ControlMessage::SelectDisplay { .. } => *saved_select_display = Some(cmd.clone()),
                        ControlMessage::UpdatePreference(_) => *saved_update_pref = Some(cmd.clone()),
                        ControlMessage::SetPrivacyScreen(_) => *saved_privacy_cmd = Some(cmd.clone()),
                        _ => {}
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
                    Some(Some(ControlMessage::DisplaysUpdated(displays))) => {
                        publish_known_displays(known_displays, &displays);
                        callback.on_displays_updated(displays.iter().map(to_mobile_display).collect());
                    }
                    Some(Some(ControlMessage::PrivacyScreenState(st))) => {
                        callback.on_privacy_state(st.active);
                    }
                    Some(Some(ControlMessage::ClipboardText(text))) => {
                        callback.on_clipboard_text(text);
                    }
                    Some(Some(ControlMessage::HostNotice { level, message })) => {
                        callback.on_host_notice(level, message);
                    }
                    Some(Some(_)) => {}
                    Some(None) | None => {
                        end_reason = "远端控制流已关闭".to_string();
                        break;
                    }
                }
            }
        }
    }

    if let Ok(mut g) = active_reliable_tx.write() {
        *g = None;
    }
    if let Ok(mut g) = active_pointer_tx.write() {
        *g = None;
    }

    let had_handover_in_flight = handover_task.is_some();
    if cycle_outcome.is_none() && had_handover_in_flight && !*stop_rx.borrow() {
        tokio::select! {
            _ = wait_mobile_stop(stop_rx) => {
                cycle_outcome = Some(MobileViewerCycleOutcome::Finished("已主动断开连接".to_string()));
            }
            maybe_ready = tokio::time::timeout(Duration::from_millis(500), handover_rx.recv()) => {
                if let Ok(Some((new_conn, sw))) = maybe_ready {
                    cycle_outcome = Some(MobileViewerCycleOutcome::HandoverReady {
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
    input_task.abort();
    ptr_task.abort();
    ctrl_tx_task.abort();
    uni_rx_task.abort();
    ctrl_rx_task.abort();
    // A queued connection never overrides cancellation, revocation or a host stop.
    let ready = matches!(
        &cycle_outcome,
        Some(MobileViewerCycleOutcome::HandoverReady { .. })
    );
    if let Some(reason) = is_mobile_intentional_remote_close(&conn, ready) {
        return Ok(MobileViewerCycleOutcome::Finished(reason));
    }
    if let Some(MobileViewerCycleOutcome::HandoverReady { new_conn, .. }) = &cycle_outcome {
        if *stop_rx.borrow() {
            new_conn.close(0, b"user disconnect");
            return Ok(MobileViewerCycleOutcome::Finished(
                "已主动断开连接".to_string(),
            ));
        }
        if let Some(reason) = is_mobile_intentional_remote_close(new_conn, false) {
            return Ok(MobileViewerCycleOutcome::Finished(reason));
        }
        conn.close(0, b"mobile relay handover");
    }
    if let Some(outcome) = cycle_outcome {
        return Ok(outcome);
    }
    if multi_relay_enabled && !*stop_rx.borrow() {
        return Ok(MobileViewerCycleOutcome::AutoReconnect {
            last_reason: end_reason,
        });
    }
    Ok(MobileViewerCycleOutcome::Finished(end_reason))
}

// ============================================================================
// Live Headless Tunnel Session (`MobileTunnelSession`: Multi-PTY, Multi-Port, Files)
// ============================================================================

enum MobileForwardEntry {
    Local {
        summary: String,
        handle: ActiveLocalForward,
    },
    Reverse {
        summary: String,
        handle: ActiveReverseForward,
    },
}

impl MobileForwardEntry {
    fn stats(&self, rule_id: u64) -> MobileForwardStats {
        match self {
            Self::Local { summary, handle } => {
                let s = handle.stats();
                MobileForwardStats {
                    rule_id,
                    kind: "local".to_string(),
                    summary: summary.clone(),
                    active_connections: s.active_connections,
                    total_connections: s.total_connections,
                    bytes_tx: s.bytes_tx,
                    bytes_rx: s.bytes_rx,
                }
            }
            Self::Reverse { summary, handle } => {
                let s = handle.stats();
                MobileForwardStats {
                    rule_id,
                    kind: "reverse".to_string(),
                    summary: summary.clone(),
                    active_connections: s.active_connections,
                    total_connections: s.total_connections,
                    bytes_tx: s.bytes_tx,
                    bytes_rx: s.bytes_rx,
                }
            }
        }
    }

    fn stop(self) {
        match self {
            Self::Local { handle, .. } => handle.stop(),
            Self::Reverse { handle, .. } => handle.stop(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct MobileTunnelSession {
    rt: Arc<Runtime>,
    local_peer_id: String,
    endpoint: Mutex<Option<Lease>>,
    client: TunnelClient,
    info: MobileTunnelInfo,
    ptys: Mutex<HashMap<u64, Arc<tokio::sync::Mutex<PtyClientWriter>>>>,
    forwards: Mutex<HashMap<u64, MobileForwardEntry>>,
}

impl Drop for MobileTunnelSession {
    fn drop(&mut self) {
        self.client.close();
    }
}

impl MobileTunnelSession {
    /// Query recent tunnel audit entries without adding a new UniFFI surface.
    pub fn query_audit_raw(&self, limit: u32) -> Result<Vec<MobileAuditEntry>, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            let entries = client
                .query_audit(limit)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("读取审计日志失败：{e}"),
                })?;
            Ok(entries
                .into_iter()
                .map(
                    |AuditLogEntry {
                         timestamp_unix_ms,
                         peer_id,
                         action,
                         detail,
                         allowed,
                     }| {
                        MobileAuditEntry {
                            timestamp_unix_ms,
                            peer_id,
                            action,
                            detail,
                            allowed,
                        }
                    },
                )
                .collect())
        })
    }
}

#[uniffi::export]
impl MobileTunnelSession {
    pub fn info(&self) -> MobileTunnelInfo {
        let metrics = self.client.link_metrics();
        let mut out = self.info.clone();
        out.path_mode = path_mode_label(metrics.path_mode);
        out.rtt_ms = metrics.rtt_ms;
        out
    }

    /// Open a concurrent interactive remote PTY terminal identified by `pty_id`.
    pub fn open_pty(
        &self,
        pty_id: u64,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
        callback: Box<dyn MobilePtyCallback>,
    ) -> Result<(), MobileError> {
        let client = self.client.clone();
        let cb: Arc<dyn MobilePtyCallback> = Arc::from(callback);
        let session = self.rt.block_on(async move {
            client
                .open_pty(PtyOpenRequest {
                    cols: cols.max(40),
                    rows: rows.max(12),
                    shell: None,
                    cwd,
                })
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("打开远端终端失败：{e}"),
                })
        })?;

        let (writer, mut reader) = session.split();
        let writer_arc = Arc::new(tokio::sync::Mutex::new(writer));
        if let Ok(mut guard) = self.ptys.lock() {
            guard.insert(pty_id, Arc::clone(&writer_arc));
        }

        let writer_reply = Arc::clone(&writer_arc);
        self.rt.spawn(async move {
            loop {
                match reader.recv().await {
                    Ok(Some(PtyServerMessage::Output(bytes))) => {
                        if contains_dsr_cursor_query(&bytes) {
                            let mut w = writer_reply.lock().await;
                            let _ = w.send_input(b"\x1b[1;1R".to_vec()).await;
                        }
                        let clean = strip_ansi_escapes(&String::from_utf8_lossy(&bytes));
                        if !clean.is_empty() {
                            cb.on_output(pty_id, clean);
                        }
                    }
                    Ok(Some(PtyServerMessage::Exit { code, error })) => {
                        let msg = error.unwrap_or_else(|| format!("终端已退出 (code={code})"));
                        cb.on_exited(pty_id, code, msg);
                        break;
                    }
                    Ok(None) => {
                        cb.on_exited(pty_id, 0, "终端会话已结束".to_string());
                        break;
                    }
                    Err(e) => {
                        cb.on_exited(pty_id, -1, format!("终端读取中断：{e}"));
                        break;
                    }
                }
            }
        });
        Ok(())
    }

    pub fn pty_write(&self, pty_id: u64, text: String) -> Result<(), MobileError> {
        self.pty_write_bytes(pty_id, text.into_bytes())
    }

    pub fn pty_write_bytes(&self, pty_id: u64, data: Vec<u8>) -> Result<(), MobileError> {
        let writer = self
            .ptys
            .lock()
            .ok()
            .and_then(|g| g.get(&pty_id).cloned())
            .ok_or_else(|| MobileError::Message {
                msg: "该终端会话未连接或已关闭".to_string(),
            })?;
        self.rt.block_on(async move {
            let mut w = writer.lock().await;
            w.send_input(data).await.map_err(|e| MobileError::Message {
                msg: format!("终端写入失败：{e}"),
            })
        })
    }

    pub fn pty_resize(&self, pty_id: u64, cols: u16, rows: u16) -> Result<(), MobileError> {
        let writer = self
            .ptys
            .lock()
            .ok()
            .and_then(|g| g.get(&pty_id).cloned())
            .ok_or_else(|| MobileError::Message {
                msg: "该终端会话未连接".to_string(),
            })?;
        self.rt.block_on(async move {
            let mut w = writer.lock().await;
            w.resize(cols.max(40), rows.max(12))
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("调整终端尺寸失败：{e}"),
                })
        })
    }

    pub fn pty_close(&self, pty_id: u64) {
        let writer = self.ptys.lock().ok().and_then(|mut g| g.remove(&pty_id));
        if let Some(w) = writer {
            self.rt.spawn(async move {
                w.lock().await.close().await;
            });
        }
    }

    pub fn run_exec(&self, command: String, cwd: Option<String>) -> Result<String, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            let mut output = String::new();
            let code = client
                .exec_streaming(
                    ExecRequest {
                        command,
                        args: Vec::new(),
                        cwd,
                    },
                    |ev| match ev {
                        ExecEvent::Stdout(b) | ExecEvent::Stderr(b) => {
                            output.push_str(&strip_ansi_escapes(&String::from_utf8_lossy(&b)));
                        }
                        ExecEvent::Exit { .. } => {}
                    },
                )
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("命令执行失败：{e}"),
                })?;
            if output.is_empty() {
                output = format!("[exit {code}]");
            }
            Ok(output)
        })
    }

    /// Add a local TCP port forward: phone `127.0.0.1:listen_port` -> remote `target_host:target_port`.
    pub fn add_local_forward(
        &self,
        rule_id: u64,
        listen_port: u16,
        target_host: String,
        target_port: u16,
    ) -> Result<MobileForwardStats, MobileError> {
        let listen_addr: SocketAddr =
            format!("127.0.0.1:{listen_port}")
                .parse()
                .map_err(|e| MobileError::Message {
                    msg: format!("本地端口无效：{e}"),
                })?;
        let client = self.client.clone();
        let target_h = if target_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            target_host.trim().to_string()
        };
        let handle = self.rt.block_on(async move {
            client
                .start_local_forward(listen_addr, target_h.clone(), target_port)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("启动本地端口映射失败：{e}"),
                })
        })?;
        let summary = format!(
            "本机 :{} -> 远端 {}:{}",
            handle.bound_addr.port(),
            handle.target_host,
            handle.target_port
        );
        let entry = MobileForwardEntry::Local { summary, handle };
        let stats = entry.stats(rule_id);
        if let Ok(mut guard) = self.forwards.lock() {
            if let Some(old) = guard.insert(rule_id, entry) {
                old.stop();
            }
        }
        Ok(stats)
    }

    /// Add a reverse TCP port forward: remote `127.0.0.1:remote_port` -> phone `local_host:local_port`.
    pub fn add_reverse_forward(
        &self,
        rule_id: u64,
        remote_port: u16,
        local_host: String,
        local_port: u16,
    ) -> Result<MobileForwardStats, MobileError> {
        let host = if local_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            local_host.trim().to_string()
        };
        let local_target: SocketAddr =
            format!("{host}:{local_port}")
                .parse()
                .map_err(|e| MobileError::Message {
                    msg: format!("本机目标地址无效：{e}"),
                })?;
        let client = self.client.clone();
        let handle = self.rt.block_on(async move {
            client
                .start_reverse_forward(remote_port, local_target)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("启动反向端口映射失败：{e}"),
                })
        })?;
        let summary = format!(
            "远端 :{} -> 本机 {}",
            handle.bound_remote_port, handle.local_target
        );
        let entry = MobileForwardEntry::Reverse { summary, handle };
        let stats = entry.stats(rule_id);
        if let Ok(mut guard) = self.forwards.lock() {
            if let Some(old) = guard.insert(rule_id, entry) {
                old.stop();
            }
        }
        Ok(stats)
    }

    pub fn list_forwards(&self) -> Vec<MobileForwardStats> {
        let mut out = Vec::new();
        if let Ok(guard) = self.forwards.lock() {
            for (&id, entry) in guard.iter() {
                out.push(entry.stats(id));
            }
        }
        out.sort_by_key(|s| s.rule_id);
        out
    }

    pub fn remove_forward(&self, rule_id: u64) {
        if let Ok(mut guard) = self.forwards.lock() {
            if let Some(entry) = guard.remove(&rule_id) {
                entry.stop();
            }
        }
    }

    pub fn fs_list(&self, path: String) -> Result<MobileFsListResult, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            let resp = client
                .fs_list(path)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("读取远端目录失败：{e}"),
                })?;
            Ok(MobileFsListResult {
                resolved_path: resp.resolved_path,
                parent_path: resp.parent_path,
                entries: resp
                    .entries
                    .into_iter()
                    .map(|e| MobileFsEntry {
                        name: e.name,
                        path: e.path,
                        is_dir: e.is_dir,
                        size_bytes: e.size_bytes,
                        modified_unix_secs: e.modified_unix_secs,
                    })
                    .collect(),
            })
        })
    }

    pub fn fs_mkdir(&self, path: String) -> Result<(), MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            client
                .fs_mkdir(path)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("新建目录失败：{e}"),
                })
        })
    }

    pub fn fs_remove(&self, path: String, recursive: bool) -> Result<(), MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            client
                .fs_remove(path, recursive)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("删除失败：{e}"),
                })
        })
    }

    pub fn fs_rename(&self, from: String, to: String) -> Result<(), MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            client
                .fs_rename(from, to)
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("重命名失败：{e}"),
                })
        })
    }

    pub fn push_file(
        &self,
        local_path: String,
        remote_path: String,
        overwrite: bool,
        callback: Option<Box<dyn MobileTransferCallback>>,
    ) -> Result<String, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            client
                .push_file(
                    Path::new(&local_path),
                    remote_path,
                    overwrite,
                    |done, total| {
                        if let Some(cb) = &callback {
                            cb.on_progress(done, total);
                        }
                    },
                )
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("上传文件失败：{e}"),
                })
        })
    }

    pub fn pull_file(
        &self,
        remote_path: String,
        local_path: String,
        callback: Option<Box<dyn MobileTransferCallback>>,
    ) -> Result<String, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            client
                .pull_file(remote_path, Path::new(&local_path), |done, total| {
                    if let Some(cb) = &callback {
                        cb.on_progress(done, total);
                    }
                })
                .await
                .map_err(|e| MobileError::Message {
                    msg: format!("下载文件失败：{e}"),
                })
        })
    }

    pub fn query_agent_catalog(
        &self,
        skill_filter: Option<String>,
    ) -> Result<MobileAgentCatalog, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            agent_hub_ffi::tunnel_query_agent_catalog(&client, skill_filter).await
        })
    }

    pub fn call_agent_rpc(
        &self,
        agent_id: String,
        jsonrpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
    ) -> Result<MobileAgentRpcResponse, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            agent_hub_ffi::tunnel_call_agent_rpc(
                &client,
                agent_id,
                jsonrpc_body,
                caller_agent,
                trace_id,
                hop_count,
            )
            .await
        })
    }

    pub fn call_agent_rpc_stream(
        &self,
        agent_id: String,
        jsonrpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        hop_count: u8,
        callback: Box<dyn MobileAgentStreamCallback>,
    ) -> Result<(), MobileError> {
        let client = self.client.clone();
        let cb: Arc<dyn MobileAgentStreamCallback> = Arc::from(callback);
        self.rt.block_on(async move {
            agent_hub_ffi::tunnel_call_agent_rpc_stream(
                &client,
                agent_id,
                jsonrpc_body,
                caller_agent,
                trace_id,
                hop_count,
                cb,
            )
            .await
        })
    }

    // reason: UniFFI exported method signature takes flat primitive arguments across the FFI boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn call_agent_rpc_v2(
        &self,
        agent_id: String,
        jsonrpc_body: String,
        caller_agent: Option<String>,
        trace_id: Option<String>,
        request_id: Option<String>,
        hop_count: u8,
        approval_ticket: Option<MobileApprovalTicket>,
    ) -> Result<MobileAgentRpcResponseV2, MobileError> {
        let client = self.client.clone();
        let local_peer = self.local_peer_id.clone();
        self.rt.block_on(async move {
            agent_hub_ffi::tunnel_call_agent_rpc_v2(
                &client,
                &local_peer,
                agent_id,
                jsonrpc_body,
                caller_agent,
                trace_id,
                request_id,
                hop_count,
                approval_ticket,
            )
            .await
        })
    }

    pub fn send_approval_decision(
        &self,
        decision: MobileApprovalDecision,
    ) -> Result<MobileApprovalStatusEvent, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            agent_hub_ffi::tunnel_send_approval_decision(&client, decision).await
        })
    }

    pub fn query_approval_status(
        &self,
        challenge_id: String,
        request_id: String,
    ) -> Result<MobileApprovalStatusEvent, MobileError> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            agent_hub_ffi::tunnel_query_approval_status(&client, challenge_id, request_id).await
        })
    }

    pub fn disconnect(&self) {
        if let Ok(mut guard) = self.forwards.lock() {
            for (_, entry) in guard.drain() {
                entry.stop();
            }
        }
        if let Ok(mut guard) = self.ptys.lock() {
            for (_, writer) in guard.drain() {
                self.rt.spawn(async move {
                    writer.lock().await.close().await;
                });
            }
        }
        self.client.close();
        if let Ok(mut endpoint) = self.endpoint.lock() {
            drop(endpoint.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CaptureEvents(mpsc::UnboundedSender<String>);

    impl MobileHostCallback for CaptureEvents {
        fn on_status_changed(&self, _: bool, _: bool, _: Option<String>, _: String) {}
        fn on_peer_connected(&self, id: String, _: String, _: String) {
            self.0.send(id).unwrap();
        }
        fn on_capture_start(&self, _: u32, _: u32, _: u16, _: u32) {
            self.0.send("start".into()).unwrap();
        }
        fn on_capture_stop(&self) {
            self.0.send("stop".into()).unwrap();
        }
        fn on_request_keyframe(&self) {}
        fn on_pointer_event(&self, _: String, _: f32, _: f32, _: String, _: bool, _: f32) {}
        fn on_key_event(&self, hid: u16, pressed: bool) {
            self.0.send(format!("{hid}:{pressed}")).unwrap();
        }
    }

    #[test]
    fn tunnel_cannot_replace_capture_peer_and_keys_release_before_handover() {
        let (rt, pool) = EndpointPool::for_identity(&SecretKey::generate()).unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let cfg = TransportConfig::loopback();
                let first = AetherEndpoint::bind(cfg.clone(), None).await.unwrap();
                let second = AetherEndpoint::bind(cfg.clone(), None).await.unwrap();
                let mut transport = cfg;
                transport.allowed_peer_ids = vec![
                    first.endpoint_id().to_string(),
                    second.endpoint_id().to_string(),
                ];
                let (stop, rx) = watch::channel(false);
                let (tx, mut events) = mpsc::unbounded_channel();
                let shared = Arc::new(Mutex::new(None));
                let host = tokio::spawn(run_mobile_host_loop(
                    pool,
                    HostConfig {
                        transport,
                        ..Default::default()
                    },
                    720,
                    1280,
                    rx,
                    shared.clone(),
                    Arc::new(Mutex::new(vec![
                        first.endpoint_id().to_string(),
                        second.endpoint_id().to_string(),
                    ])),
                    Arc::new(Mutex::new(None)),
                    Arc::new(Mutex::new(None)),
                    Arc::new(AtomicBool::new(true)),
                    Arc::new(CaptureEvents(tx)),
                ));
                let addr = loop {
                    if let Some(ep) = shared.lock().unwrap().as_ref() {
                        break ep.endpoint_addr();
                    }
                    tokio::task::yield_now().await;
                };
                let dial = |ep: AetherEndpoint| {
                    let target = addr.clone();
                    async move {
                        let conn = ep.connect(target).await.unwrap();
                        let session = viewer_perform_handshake(
                            &conn,
                            &ViewerConfig::default(),
                            mobile_viewer_caps(),
                            None,
                        )
                        .await
                        .unwrap();
                        (conn, session)
                    }
                };
                let (conn, _session) = dial(first.clone()).await;
                assert_eq!(
                    events.recv().await.unwrap(),
                    first.endpoint_id().to_string()
                );
                assert_eq!(events.recv().await.unwrap(), "start");
                let probe = second.connect_tunnel(addr.clone()).await.unwrap();
                // Send only the operation tag. Denial must precede reading a body or
                // invoking any file, terminal, forwarding or Agent Hub operation.
                for kind in [
                    TunnelStreamKind::Exec,
                    TunnelStreamKind::PtyShell,
                    TunnelStreamKind::FilePush,
                    TunnelStreamKind::FilePull,
                    TunnelStreamKind::FsList,
                    TunnelStreamKind::TcpForward,
                    TunnelStreamKind::AgentRpc,
                ] {
                    let (mut send, mut recv) = probe.open_raw_bi().await.unwrap();
                    send.write_all(&[kind as u8]).await.unwrap();
                    assert_eq!(recv.read(&mut [0]).await.unwrap(), None, "{kind:?}");
                }
                let tunnel = TunnelClient::new(probe);
                tunnel.ping().await.unwrap();
                let info_denied = tunnel.info().await.is_err();
                let version_denied = tunnel.version().await.is_err();
                tunnel.ping().await.unwrap();
                tunnel.close();
                let rejected = second.connect(addr.clone()).await.unwrap();
                let mut invalid = rejected.open_control_stream().await.unwrap();
                invalid
                    .send(&ControlMessage::SetInputMode {
                        relative_mouse: false,
                        view_only: true,
                    })
                    .await
                    .unwrap();
                rejected.closed().await;
                assert!(
                    info_denied && version_denied,
                    "desktop grants must only allow ping"
                );
                let mut input = conn.open_reliable_input_stream().await.unwrap();
                input
                    .send(&ReliableInputEvent::Key {
                        hid_usage: 4,
                        state: KeyState::Pressed,
                    })
                    .await
                    .unwrap();
                assert_eq!(events.recv().await.unwrap(), "4:true");
                let (replacement, _second_session) = dial(second.clone()).await;
                assert_eq!(events.recv().await.unwrap(), "4:false");
                assert_eq!(events.recv().await.unwrap(), "stop");
                assert_eq!(
                    events.recv().await.unwrap(),
                    second.endpoint_id().to_string()
                );
                assert_eq!(events.recv().await.unwrap(), "start");
                let listener = shared.lock().unwrap().clone().unwrap();
                listener.set_allowed_peer_ids(vec![second.endpoint_id().to_string()]);
                assert!(!replacement.is_closed());
                let mut keys = replacement.open_reliable_input_stream().await.unwrap();
                keys.send(&ReliableInputEvent::Key {
                    hid_usage: 5,
                    state: KeyState::Pressed,
                })
                .await
                .unwrap();
                assert_eq!(events.recv().await.unwrap(), "5:true");
                listener.set_allowed_peer_ids(Vec::new());
                listener.set_allowed_peer_ids(vec![second.endpoint_id().to_string()]);
                replacement.closed().await;
                assert_eq!(events.recv().await.unwrap(), "5:false");
                assert_eq!(events.recv().await.unwrap(), "stop");
                stop.send(true).unwrap();
                host.await.unwrap().unwrap();
                assert!(events.recv().await.is_none());
            })
            .await
            .unwrap();
        });
    }

    #[test]
    fn mobile_host_reports_only_live_endpoint_addresses() {
        let (rt, _pool) = EndpointPool::for_identity(&SecretKey::generate()).unwrap();
        let host = MobileHostSession {
            _runtime: rt.clone(),
            stop_tx: watch::channel(false).0,
            shared_endpoint: Arc::new(Mutex::new(None)),
            desired: Arc::default(),
            active_video_tx: Arc::new(Mutex::new(None)),
            active_peer_stop: Arc::new(Mutex::new(None)),
            input_enabled: Arc::new(AtomicBool::new(true)),
            frame_seq: Arc::new(AtomicU32::new(1)),
        };
        assert!(host.direct_addrs().is_empty());
        rt.block_on(async {
            let endpoint = AetherEndpoint::bind(TransportConfig::loopback(), None)
                .await
                .unwrap();
            let addr = endpoint.endpoint_addr();
            *host.shared_endpoint.lock().unwrap() = Some(endpoint);
            let direct = host.direct_addrs();
            assert!(!direct.is_empty());
            for socket in direct {
                let socket = socket.parse::<SocketAddr>().unwrap();
                assert_ne!(socket.port(), 0);
                assert!(addr.ip_addrs().any(|bound| *bound == socket));
            }
            host.shared_endpoint.lock().unwrap().take();
            assert!(host.direct_addrs().is_empty());
        });
    }

    #[tokio::test]
    async fn mobile_host_retries_failed_handshake_until_closed() {
        let mut attempts = 0;
        let result = accept_mobile_peer(|| {
            attempts += 1;
            std::future::ready(Err(if attempts == 1 {
                TransportError::Connection("interrupted handshake".into())
            } else {
                TransportError::EndpointClosed
            }))
        })
        .await;
        assert!(matches!(result, Err(TransportError::EndpointClosed)));
        assert_eq!(attempts, 2);
    }

    #[test]
    fn mobile_host_requires_both_local_permission_and_viewer_input_mode() {
        let enabled = AtomicBool::new(true);
        let mut gate = MobileHostInput::default();
        assert!(gate.allowed(&enabled));
        gate.view_only = true;
        assert!(!gate.allowed(&enabled));
        enabled.store(false, Ordering::Release);
        gate.view_only = false;
        assert!(!gate.allowed(&enabled));
    }

    type ViewerChannels = (
        MobileViewerSession,
        mpsc::UnboundedReceiver<ReliableInputEvent>,
        mpsc::UnboundedReceiver<PointerMoveDatagram>,
        mpsc::UnboundedReceiver<ControlMessage>,
    );

    fn viewer_session(known_displays: Option<HashSet<u32>>) -> ViewerChannels {
        let (reliable_tx, reliable_rx) = mpsc::unbounded_channel();
        let (pointer_tx, pointer_rx) = mpsc::unbounded_channel();
        let (ctrl_cmd_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (stop_tx, _) = watch::channel(false);
        (
            MobileViewerSession {
                rt: Arc::new(
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap(),
                ),
                reliable_tx,
                pointer_tx,
                ctrl_cmd_tx,
                view_only: Arc::new(AtomicBool::new(false)),
                known_displays: Arc::new(Mutex::new(known_displays)),
                input_epoch: Arc::new(AtomicU64::new(0)),
                stop_tx,
            },
            reliable_rx,
            pointer_rx,
            ctrl_rx,
        )
    }

    fn queued_input(
        reliable: &mut mpsc::UnboundedReceiver<ReliableInputEvent>,
        pointer: &mut mpsc::UnboundedReceiver<PointerMoveDatagram>,
        ctrl: &mut mpsc::UnboundedReceiver<ControlMessage>,
    ) -> usize {
        let mut queued = 0;
        while reliable.try_recv().is_ok() {
            queued += 1;
        }
        while pointer.try_recv().is_ok() {
            queued += 1;
        }
        while ctrl.try_recv().is_ok() {
            queued += 1;
        }
        queued
    }

    #[test]
    fn entering_view_only_resets_keyboard_and_mouse_before_blocking_more_input() {
        // The real path announces displays at handshake; fail-closed means an unannounced
        // session would drop every pointer event.
        let (session, mut reliable_rx, mut pointer_rx, mut ctrl_rx) =
            viewer_session(Some([0u32].into_iter().collect()));
        session.send_key(0xe0, true);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        session.set_view_only(true);
        assert!(matches!(
            ctrl_rx.try_recv(),
            Ok(ControlMessage::SetInputMode {
                view_only: true,
                ..
            })
        ));
        assert!(matches!(
            reliable_rx.try_recv(),
            Ok(ReliableInputEvent::Key {
                state: KeyState::Pressed,
                ..
            })
        ));
        assert!(matches!(
            reliable_rx.try_recv(),
            Ok(ReliableInputEvent::MouseButton {
                state: KeyState::Pressed,
                ..
            })
        ));
        assert_eq!(
            reliable_rx.try_recv().unwrap(),
            ReliableInputEvent::ReleaseAllKeys
        );
        session.send_key(0xe0, false);
        session.send_key(4, true);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), false);
        session.send_mouse_button(0, 0.5, 0.5, "right".into(), true);
        session.send_pointer_move(0, 0.5, 0.5, 0, 0);
        session.send_system_shortcut("lock".into());
        assert!(reliable_rx.try_recv().is_err());
        assert!(pointer_rx.try_recv().is_err());
        assert!(ctrl_rx.try_recv().is_err());
        session.set_view_only(false);
        session.send_key(4, true);
        assert!(matches!(
            reliable_rx.try_recv(),
            Ok(ReliableInputEvent::Key { hid_usage: 4, .. })
        ));
    }

    #[test]
    fn mobile_relay_slots_are_preserved_before_trimming() {
        let servers = build_transport_config(
            "https://a.example,https://b.example,https://c.example",
            "\r\nsecond",
        )
        .effective_relay_servers();
        assert_eq!(servers[0].auth_token, None);
        assert_eq!(servers[1].auth_token.as_deref(), Some("second"));
        assert_eq!(servers[2].auth_token, None);
    }

    #[test]
    fn mobile_ffi_exports_protocol_profiles_pairing_and_touch_mapping() {
        assert_eq!(protocol_version(), aether_core::protocol::PROTOCOL_VERSION);
        assert_eq!(recommended_delivery_mode(true), "p2p_datagram_fec");
        assert_eq!(recommended_delivery_mode(false), "relay_cancellable_stream");

        let cell = mobile_recommended_profile(true);
        let wifi = mobile_recommended_profile(false);
        assert!(cell.initial_bitrate_kbps < wifi.initial_bitrate_kbps);
        assert!(!cell.enable_still_rgb && wifi.enable_still_rgb);

        let inv = parse_pair_uri(
            "aether://pair?id=2aa03c1148292f7d871a7e962138e24ffe91de450293f4a31d3258437608a98a&name=MacBook&relay=https%3A%2F%2Frelay.example.com".into(),
        )
        .expect("parse mobile pair uri");
        assert_eq!(inv.device_name, "MacBook");
        assert_eq!(inv.relay_url, "https://relay.example.com");

        let pt = map_touch_to_remote_point(500.0, 500.0, 1000.0, 1000.0, 1920.0, 1080.0);
        assert!((pt.x - 0.5).abs() < 0.01 && (pt.y - 0.5).abs() < 0.01);
        assert_eq!(
            virtual_shortcut_hid_sequence("ctrl_c".into()),
            vec![0xE0, 0x06]
        );
    }

    #[test]
    fn mobile_core_persists_ed25519_identity_and_builds_pair_uri() {
        let tmp =
            std::env::temp_dir().join(format!("aether-mobile-ffi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let core1 = AetherMobileCore::new(tmp.to_string_lossy().to_string(), "Pixel 9".into())
            .expect("init mobile core 1");
        let core2 = AetherMobileCore::new(tmp.to_string_lossy().to_string(), "Pixel 9".into())
            .expect("init mobile core 2");
        assert_eq!(core1.local_endpoint_id(), core2.local_endpoint_id());
        let uri = core1.build_pair_uri("https://relay.example.com".into());
        let parsed = parse_pair_uri(uri).expect("parse generated pair uri");
        assert_eq!(parsed.endpoint_id, core1.local_endpoint_id());
        assert_eq!(parsed.device_name, "Pixel 9");

        // Multi-relay comma-joined URLs must round-trip cleanly into primary + backup_relay params.
        let multi_uri = core1.build_pair_uri(
            "https://primary.example.com,https://backup1.example.com,https://backup2.example.com"
                .into(),
        );
        assert!(multi_uri.contains("backup_relay="));
        let parsed_multi = parse_pair_uri(multi_uri).expect("parse multi-relay pair uri");
        assert_eq!(
            parsed_multi.relay_url,
            "https://primary.example.com,https://backup1.example.com,https://backup2.example.com"
        );
        let share_uri = core1.build_share_uri(
            "https://primary.example.com,https://backup1.example.com".into(),
            "tok-1".into(),
            true,
        );
        assert!(share_uri.contains("backup_relay="));
        let parsed_share = parse_pair_uri(share_uri).expect("parse multi-relay share uri");
        assert_eq!(
            parsed_share.relay_url,
            "https://primary.example.com,https://backup1.example.com"
        );
        assert_eq!(parsed_share.relay_token, "tok-1");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn touch_mapping_clamps_letterbox_non_finite_and_axis_transpose_symmetry() {
        let center = map_touch_to_remote_point(500.0, 500.0, 1000.0, 1000.0, 1920.0, 1080.0);
        assert!((center.x - 0.5).abs() < 0.01 && (center.y - 0.5).abs() < 0.01);

        // Letterbox bars address no remote pixel: they must clamp to the video edges.
        let top_bar = map_touch_to_remote_point(500.0, 0.0, 1000.0, 1000.0, 1920.0, 1080.0);
        let bottom_bar = map_touch_to_remote_point(500.0, 999.0, 1000.0, 1000.0, 1920.0, 1080.0);
        assert_eq!(top_bar.y, 0.0);
        assert_eq!(bottom_bar.y, 1.0);
        assert!((top_bar.x - 0.5).abs() < 0.01 && (bottom_bar.x - 0.5).abs() < 0.01);

        // Pillarbox bars on a wide viewport showing a square remote screen.
        let left_bar = map_touch_to_remote_point(0.0, 540.0, 1920.0, 1080.0, 1000.0, 1000.0);
        let right_bar = map_touch_to_remote_point(1919.0, 540.0, 1920.0, 1080.0, 1000.0, 1000.0);
        assert_eq!(left_bar.x, 0.0);
        assert_eq!(right_bar.x, 1.0);

        // Degenerate sizes must stay finite and inside [0, 1].
        for (vw, vh, vw2, vh2) in [
            (0.0, 0.0, 0.0, 0.0),
            (1.0, 1.0, 1.0, 1.0),
            (-100.0, -100.0, -1.0, -1.0),
            (f32::NAN, f32::NAN, f32::NAN, f32::NAN),
            (f32::INFINITY, f32::INFINITY, f32::INFINITY, f32::INFINITY),
            (1000.0, 1000.0, f32::INFINITY, f32::NEG_INFINITY),
        ] {
            let pt = map_touch_to_remote_point(10.0, 10.0, vw, vh, vw2, vh2);
            assert!(pt.x.is_finite() && pt.y.is_finite(), "{vw}x{vh} -> {pt:?}");
            assert!((0.0..=1.0).contains(&pt.x) && (0.0..=1.0).contains(&pt.y));
        }

        // A NaN sample has no defined remote position: it must read as zero, never as NaN.
        let nan = map_touch_to_remote_point(f32::NAN, f32::NAN, 1000.0, 1000.0, 1920.0, 1080.0);
        assert_eq!((nan.x, nan.y), (0.0, 0.0));

        let negative = map_touch_to_remote_point(-500.0, -500.0, 1000.0, 1000.0, 1920.0, 1080.0);
        assert_eq!((negative.x, negative.y), (0.0, 0.0));
        let beyond = map_touch_to_remote_point(5000.0, 5000.0, 1000.0, 1000.0, 1920.0, 1080.0);
        assert_eq!((beyond.x, beyond.y), (1.0, 1.0));
        let infinite = map_touch_to_remote_point(
            f32::INFINITY,
            f32::NEG_INFINITY,
            1000.0,
            1000.0,
            1920.0,
            1080.0,
        );
        assert_eq!((infinite.x, infinite.y), (0.0, 0.0));

        // A zero video dimension keeps the platform zero-video fallback: no 1/1080 aspect
        // ratio that would stretch every touch point.
        let zero_video = map_touch_to_remote_point(500.0, 500.0, 1000.0, 1000.0, 0.0, 1080.0);
        assert!(
            (zero_video.x - 0.5).abs() < 0.01 && (zero_video.y - 0.5).abs() < 0.01,
            "zero video width must not distort the mapping: {zero_video:?}"
        );

        // Axis-transpose symmetry check only: swapping viewport, video and touch axes must
        // transpose the result. It does not claim 0/90/180/270 degree rotation parameters.
        for (x, y) in [(120.0, 640.0), (0.0, 0.0), (799.0, 1599.0), (37.5, 811.25)] {
            let upright = map_touch_to_remote_point(x, y, 800.0, 1600.0, 1920.0, 1080.0);
            let rotated = map_touch_to_remote_point(y, x, 1600.0, 800.0, 1080.0, 1920.0);
            assert!(
                (rotated.x - upright.y).abs() < 1e-4 && (rotated.y - upright.x).abs() < 1e-4,
                "rotation mismatch at ({x}, {y}): {upright:?} vs {rotated:?}"
            );
        }

        // Every mapped point stays a finite clamped coordinate across resolutions.
        for step in 0..64 {
            let x = step as f32 * 37.0 - 500.0;
            let y = step as f32 * 91.0 - 200.0;
            let pt = map_touch_to_remote_point(x, y, 1170.0, 2532.0, 2560.0, 1600.0);
            assert!(pt.x.is_finite() && pt.y.is_finite());
            assert!((0.0..=1.0).contains(&pt.x) && (0.0..=1.0).contains(&pt.y));
        }
    }

    #[test]
    fn pointer_input_for_nan_or_unannounced_display_never_reaches_the_wire() {
        let known: HashSet<u32> = [0u32, 1].into_iter().collect();
        let (session, mut reliable_rx, mut pointer_rx, mut ctrl_rx) = viewer_session(Some(known));

        session.send_pointer_move(0, 0.25, 0.75, 1, -1);
        session.send_mouse_button(1, 0.5, 0.5, "right".into(), true);
        session.send_mouse_wheel(1, 0.5, 0.5, 0.0, -1.0);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            3
        );

        // Wrong screen: the Host never announced display 7.
        session.send_pointer_move(7, 0.5, 0.5, 0, 0);
        session.send_mouse_button(7, 0.5, 0.5, "left".into(), true);
        session.send_mouse_wheel(7, 0.5, 0.5, 0.0, 1.0);
        // NaN coordinates and deltas address no remote pixel.
        session.send_pointer_move(0, f32::NAN, 0.5, 0, 0);
        session.send_mouse_button(0, 0.5, f32::NAN, "left".into(), true);
        session.send_mouse_wheel(0, 0.5, 0.5, f32::NAN, 1.0);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, f32::NAN);
        // ±Inf is equally undefined: it must not reach a Host scroll conversion.
        session.send_pointer_move(0, f32::INFINITY, 0.5, 0, 0);
        session.send_pointer_move(0, 0.5, f32::NEG_INFINITY, 0, 0);
        session.send_mouse_button(0, f32::INFINITY, f32::NEG_INFINITY, "left".into(), true);
        session.send_mouse_wheel(0, 0.5, 0.5, f32::INFINITY, 1.0);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, f32::NEG_INFINITY);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            0
        );

        // Keys carry no display, and switching screens stays a control command.
        session.send_key(4, true);
        session.select_display(1);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            2
        );

        // Fail-closed before the first handshake: an unannounced session drops pointer input.
        let (unannounced, mut rel, mut ptr, mut ctrl) = viewer_session(None);
        unannounced.send_pointer_move(0, 0.5, 0.5, 0, 0);
        unannounced.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        unannounced.send_mouse_wheel(0, 0.5, 0.5, 0.0, 1.0);
        assert_eq!(queued_input(&mut rel, &mut ptr, &mut ctrl), 0);
    }
    fn announced_display(display_id: u32) -> DisplayDescriptor {
        DisplayDescriptor {
            display_id,
            name: format!("screen {display_id}"),
            width: 720,
            height: 1280,
            scale_factor_milli: 1000,
            refresh_hz: 60,
            is_virtual: false,
            is_primary: display_id == 0,
        }
    }

    #[test]
    fn displays_updated_clearing_and_removal_drop_pointer_input() {
        let (session, mut reliable_rx, mut pointer_rx, mut ctrl_rx) =
            viewer_session(Some([0u32, 1].into_iter().collect()));
        let slot = Arc::clone(&session.known_displays);

        session.send_pointer_move(0, 0.5, 0.5, 0, 0);
        session.send_mouse_button(1, 0.5, 0.5, "left".into(), true);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            2
        );

        // `DisplaysUpdated(vec![])` must stop pointer input entirely, not fail open.
        publish_known_displays(&slot, &[]);
        session.send_pointer_move(0, 0.5, 0.5, 0, 0);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, 1.0);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            0
        );

        // Removing one display id blocks only that screen.
        publish_known_displays(&slot, &[announced_display(1)]);
        session.send_pointer_move(0, 0.5, 0.5, 0, 0);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            0
        );
        session.send_pointer_move(1, 0.5, 0.5, 0, 0);
        session.send_mouse_wheel(1, 0.5, 0.5, 0.0, 1.0);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            2
        );
    }

    #[test]
    fn view_only_blocks_every_input_path_and_keeps_control_commands() {
        let known: HashSet<u32> = [0u32].into_iter().collect();
        let (session, mut reliable_rx, mut pointer_rx, mut ctrl_rx) = viewer_session(Some(known));
        session.set_view_only(true);
        assert!(matches!(
            reliable_rx.try_recv(),
            Ok(ReliableInputEvent::ReleaseAllKeys)
        ));
        assert!(matches!(
            ctrl_rx.try_recv(),
            Ok(ControlMessage::SetInputMode {
                view_only: true,
                ..
            })
        ));

        session.send_pointer_move(0, 0.5, 0.5, 0, 0);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), false);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, 1.0);
        session.send_key(4, true);
        session.send_key(4, false);
        session.send_shortcut_sequence(vec![0xE0, 0x06]);
        session.send_system_shortcut("lock".into());
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            0,
            "read-only must send zero input events"
        );

        // Read-only must not break non-input control commands.
        session.select_display(0);
        session.request_keyframe(0);
        session.update_quality("smooth".into(), 30);
        assert_eq!(
            queued_input(&mut reliable_rx, &mut pointer_rx, &mut ctrl_rx),
            3
        );

        session.set_view_only(false);
        assert!(matches!(
            ctrl_rx.try_recv(),
            Ok(ControlMessage::SetInputMode {
                view_only: false,
                ..
            })
        ));
        session.send_key(4, true);
        assert!(matches!(
            reliable_rx.try_recv(),
            Ok(ReliableInputEvent::Key { hid_usage: 4, .. })
        ));
    }

    #[test]
    fn delayed_shortcut_releases_respect_mode_change_and_disconnect() {
        // Baseline: with no mode change the delayed releases still arrive, in reverse order.
        let (plain, mut plain_rx, _, _) = viewer_session(Some([0u32].into_iter().collect()));
        plain.send_shortcut_sequence(vec![0xE0, 0x06]);
        assert!(matches!(
            plain_rx.try_recv(),
            Ok(ReliableInputEvent::Key {
                hid_usage: 0xE0,
                state: KeyState::Pressed
            })
        ));
        assert!(matches!(
            plain_rx.try_recv(),
            Ok(ReliableInputEvent::Key {
                hid_usage: 0x06,
                state: KeyState::Pressed
            })
        ));
        plain
            .rt
            .block_on(async { tokio::time::sleep(Duration::from_millis(60)).await });
        assert!(matches!(
            plain_rx.try_recv(),
            Ok(ReliableInputEvent::Key {
                hid_usage: 0x06,
                state: KeyState::Released
            })
        ));
        assert!(matches!(
            plain_rx.try_recv(),
            Ok(ReliableInputEvent::Key {
                hid_usage: 0xE0,
                state: KeyState::Released
            })
        ));

        // Entering read-only already resets the Host key state, so late releases must be dropped.
        let (readonly, mut readonly_rx, _, _) = viewer_session(Some([0u32].into_iter().collect()));
        readonly.send_shortcut_sequence(vec![0xE0, 0x06]);
        while readonly_rx.try_recv().is_ok() {}
        readonly.set_view_only(true);
        assert!(matches!(
            readonly_rx.try_recv(),
            Ok(ReliableInputEvent::ReleaseAllKeys)
        ));
        readonly
            .rt
            .block_on(async { tokio::time::sleep(Duration::from_millis(60)).await });
        assert!(
            readonly_rx.try_recv().is_err(),
            "a mode change must cancel queued key releases"
        );

        // A disconnect must not let a release queued for the old connection reach a new one.
        let (closed, mut closed_rx, _, _) = viewer_session(Some([0u32].into_iter().collect()));
        closed.send_shortcut_sequence(vec![0xE0, 0x06]);
        while closed_rx.try_recv().is_ok() {}
        closed.disconnect();
        assert!(matches!(
            closed_rx.try_recv(),
            Ok(ReliableInputEvent::ReleaseAllKeys)
        ));
        closed
            .rt
            .block_on(async { tokio::time::sleep(Duration::from_millis(60)).await });
        assert!(
            closed_rx.try_recv().is_err(),
            "a disconnect must cancel queued key releases"
        );
    }

    #[test]
    fn revoking_one_peer_stops_its_input_without_touching_the_authorized_one() {
        let (rt, pool) = EndpointPool::for_identity(&SecretKey::generate()).unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                let cfg = TransportConfig::loopback();
                let first = AetherEndpoint::bind(cfg.clone(), None).await.unwrap();
                let second = AetherEndpoint::bind(cfg.clone(), None).await.unwrap();
                let first_id = first.endpoint_id().to_string();
                let second_id = second.endpoint_id().to_string();
                let mut transport = cfg.clone();
                transport.allowed_peer_ids = vec![first_id.clone(), second_id.clone()];
                let (stop, rx) = watch::channel(false);
                let (tx, mut events) = mpsc::unbounded_channel();
                let shared = Arc::new(Mutex::new(None));
                let desired = Arc::new(Mutex::new(vec![first_id.clone(), second_id.clone()]));
                let active_video_tx = Arc::new(Mutex::new(None));
                let active_peer_stop = Arc::new(Mutex::new(None));
                let input_enabled = Arc::new(AtomicBool::new(true));
                let host = tokio::spawn(run_mobile_host_loop(
                    Arc::clone(&pool),
                    HostConfig {
                        transport,
                        ..Default::default()
                    },
                    720,
                    1280,
                    rx,
                    Arc::clone(&shared),
                    Arc::clone(&desired),
                    Arc::clone(&active_video_tx),
                    Arc::clone(&active_peer_stop),
                    Arc::clone(&input_enabled),
                    Arc::new(CaptureEvents(tx)),
                ));
                let addr = loop {
                    if let Some(ep) = shared.lock().unwrap().as_ref() {
                        break ep.endpoint_addr();
                    }
                    tokio::task::yield_now().await;
                };
                let host_session = MobileHostSession {
                    _runtime: rt.clone(),
                    stop_tx: stop.clone(),
                    shared_endpoint: Arc::clone(&shared),
                    desired: Arc::clone(&desired),
                    active_video_tx: Arc::clone(&active_video_tx),
                    active_peer_stop: Arc::clone(&active_peer_stop),
                    input_enabled: Arc::clone(&input_enabled),
                    frame_seq: Arc::new(AtomicU32::new(1)),
                };
                let dial = |ep: AetherEndpoint| {
                    let target = addr.clone();
                    async move {
                        let conn = ep.connect(target).await.unwrap();
                        let session = viewer_perform_handshake(
                            &conn,
                            &ViewerConfig::default(),
                            mobile_viewer_caps(),
                            None,
                        )
                        .await
                        .unwrap();
                        (conn, session)
                    }
                };

                let (conn_a, _session_a) = dial(first.clone()).await;
                assert_eq!(events.recv().await.unwrap(), first_id);
                assert_eq!(events.recv().await.unwrap(), "start");
                let mut input_a = conn_a.open_reliable_input_stream().await.unwrap();
                input_a
                    .send(&ReliableInputEvent::Key {
                        hid_usage: 4,
                        state: KeyState::Pressed,
                    })
                    .await
                    .unwrap();
                assert_eq!(events.recv().await.unwrap(), "4:true");

                // Revoke only the first peer; the authorized sibling must stay usable.
                host_session.set_allowed_peers(vec![second_id.clone()]);
                conn_a.closed().await;
                assert_eq!(events.recv().await.unwrap(), "4:false");
                assert_eq!(events.recv().await.unwrap(), "stop");

                // Returning to the foreground re-authorizes the id, but the revoked
                // connection must never resume input.
                let _ = input_a
                    .send(&ReliableInputEvent::Key {
                        hid_usage: 4,
                        state: KeyState::Pressed,
                    })
                    .await;
                host_session.set_allowed_peers(vec![first_id.clone(), second_id.clone()]);
                tokio::time::sleep(Duration::from_millis(200)).await;
                assert!(
                    events.try_recv().is_err(),
                    "a revoked peer must deliver zero input after re-authorization"
                );

                let (conn_b, _session_b) = dial(second.clone()).await;
                assert_eq!(events.recv().await.unwrap(), second_id);
                assert_eq!(events.recv().await.unwrap(), "start");
                let mut input_b = conn_b.open_reliable_input_stream().await.unwrap();
                input_b
                    .send(&ReliableInputEvent::Key {
                        hid_usage: 5,
                        state: KeyState::Pressed,
                    })
                    .await
                    .unwrap();
                assert_eq!(events.recv().await.unwrap(), "5:true");

                // The Host owner can also stop the live controller without dropping the ACL.
                host_session.disconnect_peer();
                conn_b.closed().await;
                assert_eq!(events.recv().await.unwrap(), "5:false");
                assert_eq!(events.recv().await.unwrap(), "stop");

                // A fresh connection from the re-authorized id works and delivers each
                // event exactly once.
                let (conn_a2, _session_a2) = dial(first.clone()).await;
                assert_eq!(events.recv().await.unwrap(), first_id);
                assert_eq!(events.recv().await.unwrap(), "start");
                let mut input_a2 = conn_a2.open_reliable_input_stream().await.unwrap();
                input_a2
                    .send(&ReliableInputEvent::Key {
                        hid_usage: 6,
                        state: KeyState::Pressed,
                    })
                    .await
                    .unwrap();
                assert_eq!(events.recv().await.unwrap(), "6:true");
                tokio::time::sleep(Duration::from_millis(150)).await;
                assert!(
                    events.try_recv().is_err(),
                    "one press must not arrive twice"
                );

                // Local input permission is an independent gate.
                host_session.set_input_enabled(false);
                input_a2
                    .send(&ReliableInputEvent::Key {
                        hid_usage: 7,
                        state: KeyState::Pressed,
                    })
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(150)).await;
                assert!(
                    events.try_recv().is_err(),
                    "input must stay blocked while local permission is off"
                );

                host_session.stop();
                host.await.unwrap().unwrap();
                let mut tail = Vec::new();
                while let Ok(event) = events.try_recv() {
                    tail.push(event);
                }
                assert_eq!(tail, vec!["6:false".to_string(), "stop".to_string()]);
            })
            .await
            .expect("bounded loopback revocation lifecycle");
        });
    }

    struct CaptureTouch(mpsc::UnboundedSender<String>);

    impl MobileHostCallback for CaptureTouch {
        fn on_status_changed(&self, _: bool, _: bool, _: Option<String>, _: String) {}
        fn on_peer_connected(&self, id: String, _: String, _: String) {
            let _ = self.0.send(format!("peer:{id}"));
        }
        fn on_capture_start(&self, _: u32, _: u32, _: u16, _: u32) {
            let _ = self.0.send("start".into());
        }
        fn on_capture_stop(&self) {
            let _ = self.0.send("stop".into());
        }
        fn on_request_keyframe(&self) {}
        fn on_pointer_event(
            &self,
            kind: String,
            x: f32,
            y: f32,
            button: String,
            pressed: bool,
            delta_y: f32,
        ) {
            let _ = self.0.send(format!(
                "ptr:{kind}:{x:.3}:{y:.3}:{button}:{pressed}:{delta_y:.1}"
            ));
        }
        fn on_key_event(&self, hid: u16, pressed: bool) {
            let _ = self.0.send(format!("key:{hid}:{pressed}"));
        }
    }

    struct CaptureViewer(mpsc::UnboundedSender<String>);

    impl MobileViewerCallback for CaptureViewer {
        fn on_connected(&self, info: MobileViewerConnectInfo) {
            let _ = self.0.send(format!(
                "connected:{}x{}:{}",
                info.display_width,
                info.display_height,
                info.displays.len()
            ));
        }
        fn on_video_frame(&self, _: MobileEncodedFrame) {}
        fn on_displays_updated(&self, displays: Vec<MobileDisplayInfo>) {
            let _ = self.0.send(format!("displays:{}", displays.len()));
        }
        fn on_telemetry(&self, _: MobileTelemetry) {}
        fn on_clipboard_text(&self, _: String) {}
        fn on_privacy_state(&self, _: bool) {}
        fn on_host_notice(&self, _: u8, _: String) {}
        fn on_disconnected(&self, reason: String) {
            let _ = self.0.send(format!("disconnected:{reason}"));
        }
    }

    fn wait_event(rx: &mut mpsc::UnboundedReceiver<String>, what: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(event) = rx.try_recv() {
                return event;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn expect_no_event(rx: &mut mpsc::UnboundedReceiver<String>, window: Duration, what: &str) {
        std::thread::sleep(window);
        if let Ok(event) = rx.try_recv() {
            panic!("{what} must stay silent, got {event}");
        }
    }

    #[test]
    fn loopback_cores_deliver_touch_only_to_announced_displays() {
        let base =
            std::env::temp_dir().join(format!("aether-mobile-ffi-loopback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let host_core = AetherMobileCore::new_loopback(
            base.join("host").to_string_lossy().to_string(),
            "Phone Host".into(),
        )
        .expect("loopback host core");
        let viewer_core = AetherMobileCore::new_loopback(
            base.join("viewer").to_string_lossy().to_string(),
            "Tablet Viewer".into(),
        )
        .expect("loopback viewer core");
        assert_ne!(
            host_core.local_endpoint_id(),
            viewer_core.local_endpoint_id()
        );

        let (host_tx, mut host_events) = mpsc::unbounded_channel();
        let host = host_core
            .start_host(
                720,
                1280,
                String::new(),
                String::new(),
                vec![viewer_core.local_endpoint_id()],
                Box::new(CaptureTouch(host_tx)),
            )
            .expect("start loopback host");
        let direct = loop {
            if let Some(first) = host.direct_addrs().first() {
                break first.clone();
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let socket: SocketAddr = direct.parse().expect("loopback socket address");
        assert!(
            socket.ip().is_loopback(),
            "new_loopback must bind 127.0.0.1 only, got {socket}"
        );

        let (viewer_tx, mut viewer_events) = mpsc::unbounded_channel();
        let session = viewer_core
            .connect_viewer(
                host_core.local_endpoint_id(),
                direct,
                String::new(),
                String::new(),
                "smooth".into(),
                30,
                false,
                Box::new(CaptureViewer(viewer_tx)),
            )
            .expect("connect loopback viewer");
        assert_eq!(
            wait_event(&mut viewer_events, "on_connected"),
            "connected:720x1280:1"
        );
        assert!(wait_event(&mut host_events, "peer connected").starts_with("peer:"));
        assert_eq!(wait_event(&mut host_events, "capture start"), "start");

        // The announced display receives input.
        session.send_mouse_button(0, 0.25, 0.75, "left".into(), true);
        assert_eq!(
            wait_event(&mut host_events, "button press"),
            "ptr:button:0.250:0.750:left:true:0.0"
        );

        // A screen the Host never announced, and non-finite coordinates or deltas, must not
        // reach it.
        session.send_pointer_move(5, 0.5, 0.5, 0, 0);
        session.send_mouse_button(5, 0.5, 0.5, "left".into(), true);
        session.send_mouse_wheel(5, 0.5, 0.5, 0.0, 1.0);
        session.send_mouse_button(0, f32::NAN, 0.5, "left".into(), true);
        session.send_pointer_move(0, f32::INFINITY, 0.5, 0, 0);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, f32::NEG_INFINITY);
        session.send_mouse_wheel(0, 0.5, 0.5, f32::INFINITY, 1.0);
        expect_no_event(
            &mut host_events,
            Duration::from_millis(200),
            "wrong-screen and non-finite input",
        );

        session.send_key(4, true);
        assert_eq!(wait_event(&mut host_events, "key press"), "key:4:true");

        // An announcement that clears the display set must stop pointer input entirely.
        let known_displays = Arc::clone(&session.known_displays);
        publish_known_displays(&known_displays, &[]);
        session.send_pointer_move(0, 0.5, 0.5, 0, 0);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, 1.0);
        expect_no_event(
            &mut host_events,
            Duration::from_millis(200),
            "input after DisplaysUpdated(vec![])",
        );

        // Re-announcing the screen re-opens the gate.
        publish_known_displays(&known_displays, &[announced_display(0)]);
        session.send_mouse_button(0, 0.5, 0.5, "right".into(), true);
        assert_eq!(
            wait_event(&mut host_events, "re-announced button"),
            "ptr:button:0.500:0.500:right:true:0.0"
        );

        // Entering read-only releases held keys exactly once, then blocks every further input.
        session.set_view_only(true);
        let mut resets = Vec::new();
        let release_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < release_deadline {
            match host_events.try_recv() {
                Ok(event) => resets.push(event),
                Err(_) => {
                    if resets.iter().any(|event| event == "key:4:false") {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        // The reliable ReleaseAllKeys and the control SetInputMode each reset the Host gate.
        std::thread::sleep(Duration::from_millis(200));
        while let Ok(event) = host_events.try_recv() {
            resets.push(event);
        }
        assert_eq!(
            resets
                .iter()
                .filter(|event| *event == "key:4:false")
                .count(),
            1,
            "held key must be released exactly once: {resets:?}"
        );
        assert!(
            resets
                .iter()
                .all(|event| event == "key:4:false" || event.starts_with("ptr:cancel")),
            "entering read-only must deliver no input: {resets:?}"
        );
        session.send_key(5, true);
        session.send_mouse_button(0, 0.5, 0.5, "left".into(), true);
        session.send_mouse_wheel(0, 0.5, 0.5, 0.0, 1.0);
        expect_no_event(
            &mut host_events,
            Duration::from_millis(200),
            "read-only input",
        );

        session.disconnect();
        let mut tail = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            match host_events.try_recv() {
                Ok(event) => {
                    let done = event == "stop";
                    tail.push(event);
                    if done {
                        break;
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(
            tail.contains(&"stop".to_string()),
            "host must stop capture: {tail:?}"
        );
        assert!(
            tail.iter()
                .all(|event| event.starts_with("ptr:cancel") || event == "stop"),
            "teardown must deliver no input: {tail:?}"
        );
        assert!(wait_event(&mut viewer_events, "on_disconnected").starts_with("disconnected:"));
        host.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn wait_mobile_stop_exits_immediately_when_sender_dropped() {
        let (tx, mut rx) = watch::channel(false);
        drop(tx);
        let completed = tokio::time::timeout(Duration::from_millis(200), wait_mobile_stop(&mut rx))
            .await
            .is_ok();
        assert!(
            completed,
            "dropped stop_tx must terminate wait_mobile_stop without spinning"
        );
    }
}
