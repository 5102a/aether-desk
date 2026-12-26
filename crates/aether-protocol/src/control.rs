use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use crate::input::ModifierMapMode;
use crate::media::{
    BitDepth, ChromaSubsampling, CursorShapeUpdate, QualityPreset, VideoCodec, VideoDeliveryMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OsKind {
    Windows,
    MacOs,
    Linux,
    Android,
    Ios,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayDescriptor {
    pub display_id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub scale_factor_milli: u32,
    pub refresh_hz: u16,
    pub is_virtual: bool,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCapabilities {
    pub protocol_version: u16,
    pub os: OsKind,
    pub app_version: String,
    pub supported_codecs: Vec<VideoCodec>,
    pub supported_chroma: Vec<ChromaSubsampling>,
    pub supported_bit_depths: Vec<BitDepth>,
    /// Whether the viewer's renderer (`wgpu` / mobile compositor) can composite lossless RGB still tiles.
    pub supports_still_rgb_refinement: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPreference {
    pub quality_preset: QualityPreset,
    pub target_fps: u16,
    pub prefer_444: bool,
    pub match_viewer_resolution: bool,
    pub modifier_map: ModifierMapMode,
    pub invert_scroll: bool,
    pub enable_clipboard_sync: bool,
    pub enable_audio: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathMode {
    DirectP2p,
    RelayFallback,
}

/// Real-time telemetry pushed to the viewer HUD.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub path_mode: PathMode,
    pub delivery_mode: VideoDeliveryMode,
    pub rtt_ms: f32,
    pub queuing_delay_ms: f32,
    pub packet_loss_pct: f32,
    pub encode_ms: f32,
    pub decode_ms: f32,
    pub fps: f32,
    pub bitrate_kbps: u32,
}

/// Snapshot of the host's desktop policy for this viewer. This only controls
/// indicators and avoids sending unwanted input. The live host ACL remains
/// authoritative. No tunnel, agent or other non-desktop grants are disclosed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAccess {
    pub input_control: bool,
    pub audio: bool,
    pub clipboard: bool,
    pub privacy_screen: bool,
}

impl DesktopAccess {
    /// WelcomeV2 TLV 1, one octet. Readers skip unknown extension types.
    const TYPE: u16 = 1;

    pub fn extension(self) -> (u16, Vec<u8>) {
        let flags = u8::from(self.input_control)
            | (u8::from(self.audio) << 1)
            | (u8::from(self.clipboard) << 2)
            | (u8::from(self.privacy_screen) << 3);
        (Self::TYPE, vec![flags])
    }

    pub fn from_extensions(extensions: &[(u16, Vec<u8>)]) -> Option<Self> {
        let mut parts = extensions.iter().filter(|(kind, _)| *kind == Self::TYPE);
        let [flags] = parts.next()?.1.as_slice() else {
            return None;
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            input_control: flags & 1 != 0,
            audio: flags & 2 != 0,
            clipboard: flags & 4 != 0,
            privacy_screen: flags & 8 != 0,
        })
    }
}

/// Negotiated capability feature flags exchanged in `HelloV3` / `WelcomeV2` (`u64` bitmask).
///
/// Both Host and Viewer intersect their advertised masks (`host_features & viewer_features`) and
/// only emit optional control messages when the corresponding feature bit is active, preventing
/// newer builds from ever breaking older builds with unrecognized variants.
pub mod features {
    /// Host may send `ControlMessage::HostNotice` runtime status/diagnostic banners.
    pub const HOST_NOTICE: u64 = 1 << 0;
    /// Host & Viewer support `ControlMessage::DirectUpgradeOffer` physical-NIC P2P punching.
    pub const DIRECT_UPGRADE: u64 = 1 << 1;
    /// Lossless QOI RGBA8 clipboard image sync (`ControlMessage::ClipboardImage`).
    pub const CLIPBOARD_IMAGE: u64 = 1 << 2;
    /// Anti-peeping privacy curtain & custom screensaver (`SetPrivacyScreen` / `PrivacyScreenState`).
    pub const PRIVACY_SCREEN: u64 = 1 << 3;
    /// Remote power control (`PowerAction`).
    pub const POWER_ACTION: u64 = 1 << 4;
    /// Dynamic virtual display viewport resize (`ViewerViewportResize` / `DisplaysUpdated`).
    pub const VIEWPORT_RESIZE: u64 = 1 << 5;
    /// OS-level composite shortcuts (`SendSystemShortcut`, incl. SYSTEM kernel SAS Ctrl+Alt+Del).
    pub const SYSTEM_SHORTCUT: u64 = 1 << 6;
    /// Runtime input mode switching (`SetInputMode`: relative mouse / read-only spectator).
    pub const INPUT_MODE: u64 = 1 << 7;
    /// Skippable `[0xAE, 0x01]` control envelope framing for forward-compatible unknown messages.
    pub const SKIPPABLE_ENVELOPE: u64 = 1 << 8;
    /// Host honors signaling-only relay gate (`allow_relay_media = false` by default).
    pub const RELAY_MEDIA_GATE: u64 = 1 << 9;

    /// Conservative feature mask assumed when interoperating with legacy `ALPN_AETHER_V1` peers.
    /// Explicitly excludes `HOST_NOTICE` and `SKIPPABLE_ENVELOPE` so pre-`HostNotice` `v0.4.0`
    /// Viewers never choke on unknown enum discriminants.
    pub const LEGACY_V1_SAFE_MASK: u64 = DIRECT_UPGRADE
        | CLIPBOARD_IMAGE
        | PRIVACY_SCREEN
        | POWER_ACTION
        | VIEWPORT_RESIZE
        | SYSTEM_SHORTCUT
        | INPUT_MODE;

    /// Full feature bitmask supported by this build.
    pub const CURRENT_SUPPORTED: u64 = HOST_NOTICE
        | DIRECT_UPGRADE
        | CLIPBOARD_IMAGE
        | PRIVACY_SCREEN
        | POWER_ACTION
        | VIEWPORT_RESIZE
        | SYSTEM_SHORTCUT
        | INPUT_MODE
        | SKIPPABLE_ENVELOPE
        | RELAY_MEDIA_GATE;
}

/// Messages sent over the reliable bidirectional control QUIC stream.
///
/// **Wire compatibility rule**: NEVER reorder, delete, or change existing variant fields for
/// indices `0..=19`. Append new variants at the end only and assign them a unique stable
/// `wire_kind_id()` so `ALPN_AETHER_V2` skippable envelopes remain forward- and backward-safe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello {
        device_name: String,
        capabilities: ClientCapabilities,
        /// Optional one-time / static auth token in addition to Ed25519 EndpointId ACL.
        auth_proof: Option<Vec<u8>>,
    },
    Welcome {
        host_name: String,
        host_os: OsKind,
        displays: Vec<DisplayDescriptor>,
        negotiated_codec: VideoCodec,
        negotiated_chroma: ChromaSubsampling,
        negotiated_bit_depth: BitDepth,
        still_rgb_refinement_enabled: bool,
    },
    UpdatePreference(SessionPreference),
    SelectDisplay {
        display_id: u32,
    },
    RequestKeyframe {
        display_id: u32,
        reason: KeyframeReason,
    },
    CursorUpdate(CursorShapeUpdate),
    ClipboardText(String),
    Telemetry(TelemetrySnapshot),
    Heartbeat {
        unix_ms: u64,
    },
    Reject {
        reason: String,
    },
    /// 1-RTT handshake combining `Hello` + initial `SessionPreference` so Host immediately
    /// begins capture and emits `Welcome` + first IDR video frame in a single round-trip.
    HelloV2 {
        device_name: String,
        capabilities: ClientCapabilities,
        auth_proof: Option<Vec<u8>>,
        initial_preference: SessionPreference,
    },
    /// Exchanged over the already-authenticated control channel to trigger OS-kernel TUN-bypass
    /// direct UDP hole-punching and seamless direct QUIC upgrade.
    DirectUpgradeOffer(DirectPunchOffer),
    /// Lossless QOI-compressed RGBA8 clipboard image synchronized bidirectionally.
    ClipboardImage(ClipboardImagePayload),
    /// Enable/update/disable Host anti-peeping privacy curtain & custom screensaver.
    SetPrivacyScreen(PrivacyScreenConfig),
    /// Host confirms current privacy curtain state.
    PrivacyScreenState(PrivacyScreenStatus),
    /// Remote power action (lock/sleep/restart/shutdown), gated by Host policy.
    PowerAction(RemotePowerAction),
    /// Viewer notifies Host of its display viewport size for virtual display auto-resolution match.
    ViewerViewportResize {
        width: u32,
        height: u32,
        scale_factor_milli: u32,
    },
    /// Host pushes updated display list after virtual display creation/removal or hot-plug.
    DisplaysUpdated(Vec<DisplayDescriptor>),
    /// Send OS-level composite shortcut (UU Remote style: Ctrl+Alt+Del, Lock, TaskMgr, etc.).
    SendSystemShortcut(SystemShortcut),
    /// Toggle relative mouse (3D/game) or read-only spectator mode mid-session.
    SetInputMode {
        relative_mouse: bool,
        view_only: bool,
    },
    /// Host-to-Viewer runtime status notice (e.g. capture blocked by Lock/UAC without SYSTEM
    /// service, or cleared with empty `message` when capture resumes). `level`: 0=clear/info,
    /// 1=warn, 2=error.
    HostNotice {
        level: u8,
        message: String,
    },
    /// Extensible 1-RTT v2+ handshake carrying an inclusive protocol version range
    /// (`min_protocol_version..=max_protocol_version`), capability feature bitmask, and forward-
    /// compatible TLV `extensions`. Sent over `ALPN_AETHER_V2`.
    HelloV3 {
        device_name: String,
        min_protocol_version: u16,
        max_protocol_version: u16,
        feature_bits: u64,
        capabilities: ClientCapabilities,
        auth_proof: Option<Vec<u8>>,
        initial_preference: SessionPreference,
        extensions: Vec<(u16, Vec<u8>)>,
    },
    /// Extensible v2+ Welcome returning the agreed protocol version, Host's supported range,
    /// intersected `negotiated_features` bitmask, Host build version, and TLV `extensions`.
    WelcomeV2 {
        negotiated_protocol_version: u16,
        host_min_protocol_version: u16,
        host_max_protocol_version: u16,
        negotiated_features: u64,
        host_app_version: String,
        host_name: String,
        host_os: OsKind,
        displays: Vec<DisplayDescriptor>,
        negotiated_codec: VideoCodec,
        negotiated_chroma: ChromaSubsampling,
        negotiated_bit_depth: BitDepth,
        still_rgb_refinement_enabled: bool,
        extensions: Vec<(u16, Vec<u8>)>,
    },
    /// Structured rejection carrying the Host's supported protocol version range so clients can
    /// show an actionable upgrade/compatibility message.
    RejectV2 {
        reason: String,
        min_protocol_version: u16,
        max_protocol_version: u16,
        host_app_version: String,
    },
}

impl ControlMessage {
    /// Stable, never-renumbered wire message kind ID used inside `ALPN_AETHER_V2` skippable
    /// control envelopes (`[0xAE, 0x01][kind:u16_be][flags:u8][postcard]`).
    pub const fn wire_kind_id(&self) -> u16 {
        match self {
            Self::Hello { .. } => 1,
            Self::Welcome { .. } => 2,
            Self::UpdatePreference(_) => 3,
            Self::SelectDisplay { .. } => 4,
            Self::RequestKeyframe { .. } => 5,
            Self::CursorUpdate(_) => 6,
            Self::ClipboardText(_) => 7,
            Self::Telemetry(_) => 8,
            Self::Heartbeat { .. } => 9,
            Self::Reject { .. } => 10,
            Self::HelloV2 { .. } => 11,
            Self::DirectUpgradeOffer(_) => 12,
            Self::ClipboardImage(_) => 13,
            Self::SetPrivacyScreen(_) => 14,
            Self::PrivacyScreenState(_) => 15,
            Self::PowerAction(_) => 16,
            Self::ViewerViewportResize { .. } => 17,
            Self::DisplaysUpdated(_) => 18,
            Self::SendSystemShortcut(_) => 19,
            Self::SetInputMode { .. } => 20,
            Self::HostNotice { .. } => 21,
            Self::HelloV3 { .. } => 22,
            Self::WelcomeV2 { .. } => 23,
            Self::RejectV2 { .. } => 24,
        }
    }

    /// Returns whether `wire_kind_id` is recognized by this build of `aether-protocol`.
    pub const fn is_known_wire_kind_id(kind_id: u16) -> bool {
        matches!(kind_id, 1..=24)
    }

    /// Returns whether an unknown peer MUST reject this message instead of skipping it.
    /// Handshake/rejection messages are critical; optional notifications/telemetry/enhancements
    /// are non-critical so older builds safely skip unknown future additions.
    pub const fn is_critical_on_wire(&self) -> bool {
        matches!(
            self,
            Self::Hello { .. }
                | Self::HelloV2 { .. }
                | Self::HelloV3 { .. }
                | Self::Welcome { .. }
                | Self::WelcomeV2 { .. }
                | Self::Reject { .. }
                | Self::RejectV2 { .. }
        )
    }
}

/// Scaling mode for custom screensaver image in Privacy Screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PrivacyScreenFit {
    #[default]
    Cover,
    Contain,
    Stretch,
    Center,
}

/// Visual content shown on the remote physical monitor(s) while Privacy Screen is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PrivacyScreenMode {
    /// Pure black anti-peeping curtain.
    #[default]
    SolidBlack,
    /// Custom solid RGB backdrop color.
    CustomColor { r: u8, g: u8, b: u8 },
    /// Custom text screensaver (e.g. "系统维护中 / 勿动").
    CustomText {
        title: String,
        subtitle: String,
        bg_rgb: [u8; 3],
        fg_rgb: [u8; 3],
    },
    /// Custom wallpaper / screensaver image encoded as lossless QOI RGBA8.
    CustomImage {
        width: u32,
        height: u32,
        qoi_rgba: Vec<u8>,
        fit: PrivacyScreenFit,
    },
}

/// Configuration for Host Privacy Screen (anti-peeping curtain + custom screensaver).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyScreenConfig {
    pub enabled: bool,
    pub mode: PrivacyScreenMode,
    /// Optionally block local physical mouse/keyboard on Host while curtain is active
    /// (always provides a local emergency hotkey + auto-unlock on disconnect).
    pub block_local_input: bool,
}

impl Default for PrivacyScreenConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: PrivacyScreenMode::SolidBlack,
            block_local_input: false,
        }
    }
}

/// Status acknowledgement emitted by Host when Privacy Screen changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyScreenStatus {
    pub active: bool,
    pub blocking_local_input: bool,
    pub mode_summary: String,
    pub error: Option<String>,
}

/// Remote system power action (gated by Host policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemotePowerAction {
    LockScreen,
    Sleep,
    Restart,
    Shutdown,
}

/// One-click OS shortcut actions (UU Remote style toolbar helpers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemShortcut {
    CtrlAltDel,
    LockScreen,
    TaskManager,
    ShowDesktop,
    SwitchWindow,
    SpotlightOrSearch,
}

/// QOI-compressed RGBA8 clipboard image payload (capped well under `MAX_CONTROL_FRAME_BYTES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardImagePayload {
    pub width: u32,
    pub height: u32,
    pub qoi_rgba: Vec<u8>,
}

/// Inferred NAT port-allocation behavior on a physical-NIC-pinned UDP socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NatKind {
    Unknown,
    /// Open internet, Full/Restricted Cone, or multi-homed port-preserving NAT.
    OpenOrCone,
    /// Symmetric NAT allocating external ports sequentially with small `stride`.
    SymmetricSequential {
        stride: i16,
    },
    /// Symmetric NAT allocating unpredictable random external ports.
    SymmetricRandom,
    /// Outbound STUN UDP probes timed out (firewall may block external UDP; LAN/IPv6 still tried).
    UdpBlocked,
}

/// Signed-session direct P2P upgrade candidate offer exchanged over the authenticated `iroh` link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectPunchOffer {
    /// Random 16-byte session nonce used to derive the BLAKE3 MAC key authenticating UDP punch packets.
    pub session_token: [u8; 16],
    /// Inferred NAT behavior observed on the sender's physical-NIC-pinned UDP socket.
    pub nat_kind: NatKind,
    /// Ordered direct UDP candidates: Global IPv6, LAN IPv4, UPnP IPv4, and ALL multi-ISP STUN public IPv4s.
    pub candidates: Vec<SocketAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyframeReason {
    Initial,
    PacketLoss,
    DisplayChanged,
    StillRefinement,
}
