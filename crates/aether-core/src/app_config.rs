//! Shared persistent application & daemon configuration (`app-config.json` + `device.key`)
//! used identically by `AetherDesk` (Desktop GUI), `aether-host` (Headless Core Daemon),
//! and `aether-viewer` (Full CLI).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_protocol::control::{PrivacyScreenFit, SessionPreference};
use aether_protocol::input::ModifierMapMode;
use aether_protocol::media::QualityPreset;
use aether_protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_transport::identity::load_or_generate_secret_key;
use aether_transport::p2p_boost::discover_physical_nic_macs_sync;
use aether_transport::session::{parse_relay_url_list, TransportConfig};
use aether_transport::SecretKey;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::config::{HostConfig, ViewerConfig};
use crate::CoreError;

/// Unknown JSON fields kept structurally equal across load/save cycles so legacy fields and
/// fields written by newer schema versions are never silently dropped.
///
/// Preservation is structural, not lexical: reserialization is idempotent, numbers follow
/// `serde_json::Value` semantics (no arbitrary-precision preservation), and extra keys are
/// written in `BTreeMap` lexicographic order after the known fields rather than preserving the
/// original formatting or key order.
pub type ExtraConfigFields = BTreeMap<String, serde_json::Value>;

const PEER_ENTRY_KNOWN_FIELDS: &[&str] = &[
    "id",
    "label",
    "permissions",
    "expires_at_unix",
    "bound_nic_mac",
    "granted_at_unix",
];

/// Explicit one-to-one table for every field on [`PeerPermissions`].
const PEER_PERMISSION_KEYS: &[&str] = &[
    "desktop_view",
    "input_control",
    "clipboard",
    "audio",
    "file_transfer",
    "port_forward",
    "remote_terminal",
    "privacy_screen",
    "power_control",
    "agent_hub",
    "audit_read",
];

/// One individually addressable capability on [`PeerPermissions`]. Keeping this
/// list explicit ensures a new permission field cannot silently default to granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    pub const ALL: [Self; 11] = [
        Self::DesktopView,
        Self::InputControl,
        Self::Clipboard,
        Self::Audio,
        Self::FileTransfer,
        Self::PortForward,
        Self::RemoteTerminal,
        Self::PrivacyScreen,
        Self::PowerControl,
        Self::AgentHub,
        Self::AuditRead,
    ];

    pub const fn field_name(self) -> &'static str {
        match self {
            Self::DesktopView => "desktop_view",
            Self::InputControl => "input_control",
            Self::Clipboard => "clipboard",
            Self::Audio => "audio",
            Self::FileTransfer => "file_transfer",
            Self::PortForward => "port_forward",
            Self::RemoteTerminal => "remote_terminal",
            Self::PrivacyScreen => "privacy_screen",
            Self::PowerControl => "power_control",
            Self::AgentHub => "agent_hub",
            Self::AuditRead => "audit_read",
        }
    }
}

/// Explicit deny-all scope: every one of the 11 capabilities is false.
pub const fn deny_all_permissions() -> PeerPermissions {
    PeerPermissions {
        desktop_view: false,
        input_control: false,
        clipboard: false,
        audio: false,
        file_transfer: false,
        port_forward: false,
        remote_terminal: false,
        privacy_screen: false,
        power_control: false,
        agent_hub: false,
        audit_read: false,
    }
}

/// Minimal Host default for a fresh pairing: screen viewing only. Input, audio,
/// clipboard, files, terminal, forwarding, privacy curtain, power, agent hub and
/// audit remain explicitly ungranted until the Host owner opts in per capability.
pub const fn pairing_default_permissions() -> PeerPermissions {
    PeerPermissions {
        desktop_view: true,
        ..deny_all_permissions()
    }
}

/// Per-capability read used by tunnel dispatch and runtime integration (`W1-03`).
pub const fn has_capability(permissions: &PeerPermissions, capability: PeerCapability) -> bool {
    match capability {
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

/// Intersect two scopes field-by-field. Used for Viewer-side per-host overrides:
/// an override can only narrow the Host grant, never widen it.
pub const fn narrow_with_viewer_override(
    host: PeerPermissions,
    viewer: PeerPermissions,
) -> PeerPermissions {
    PeerPermissions {
        desktop_view: host.desktop_view && viewer.desktop_view,
        input_control: host.input_control && viewer.input_control,
        clipboard: host.clipboard && viewer.clipboard,
        audio: host.audio && viewer.audio,
        file_transfer: host.file_transfer && viewer.file_transfer,
        port_forward: host.port_forward && viewer.port_forward,
        remote_terminal: host.remote_terminal && viewer.remote_terminal,
        privacy_screen: host.privacy_screen && viewer.privacy_screen,
        power_control: host.power_control && viewer.power_control,
        agent_hub: host.agent_hub && viewer.agent_hub,
        audit_read: host.audit_read && viewer.audit_read,
    }
}

/// Effective scope for a peer at a point in time. Missing or expired records fail
/// closed to [`deny_all_permissions`]; an optional Viewer override only narrows.
pub fn effective_permissions(
    stored: Option<&PeerEntry>,
    viewer_override: Option<&PerHostViewerOverrides>,
    now_unix: u64,
) -> PeerPermissions {
    let Some(entry) = stored.filter(|entry| entry.is_active_at(now_unix)) else {
        return deny_all_permissions();
    };
    let mut scope = entry.permissions;
    if let Some(overrides) = viewer_override {
        scope = overrides.narrow_permissions(scope);
    }
    scope
}

const TOP_LEVEL_KNOWN_FIELDS: &[&str] = &[
    "schema_version",
    "device_name",
    "relay_url",
    "backup_relay_urls",
    "relay_from_invite",
    "relay_token",
    "allow_relay_fallback",
    "allow_relay_media",
    "disable_os_input",
    "allowed_peers",
    "saved_hosts",
    "quality_preset",
    "modifier_map",
    "invert_scroll",
    "target_fps",
    "enable_virtual_display",
    "match_viewer_resolution",
    "virtual_width",
    "virtual_height",
    "auto_start_host",
    "enable_clipboard_sync",
    "enable_audio",
    "minimize_to_tray_on_close",
    "launch_at_startup",
    "tunnel_capabilities",
    "privacy_screensaver",
    "saved_forwards",
    "allow_power_control",
    "lock_on_disconnect",
    "idle_timeout_mins",
    "display_scale_mode",
    "theme_mode",
    "show_live_stats_overlay",
    "show_host_floating_orb",
    "remote_hud_style",
    "socks5_bind_port",
    "agent_hub",
];

const PER_HOST_OVERRIDE_KNOWN_FIELDS: &[&str] = &[
    "quality_preset",
    "target_fps",
    "display_scale_mode",
    "enable_audio",
    "enable_clipboard_sync",
    "privacy_screen",
    "view_only",
];

const SAVED_HOST_KNOWN_FIELDS: &[&str] = &[
    "id",
    "label",
    "direct_addr",
    "mac_address",
    "last_connected_at",
    "last_os",
    "viewer_overrides",
    "agent_discovery_enabled",
];

const AGENT_HUB_KNOWN_FIELDS: &[&str] = &[
    "enabled",
    "expose_to_peers",
    "auto_wake_agents",
    "local_http_port",
    "max_hops",
    "task_timeout_secs",
    "agents",
];

const SAVED_FORWARD_KNOWN_FIELDS: &[&str] = &[
    "id",
    "label",
    "target_host_id",
    "target_host_label",
    "is_reverse",
    "local_bind",
    "local_port",
    "remote_host",
    "remote_port",
    "auto_start",
];

const PRIVACY_SCREENSAVER_KNOWN_FIELDS: &[&str] = &[
    "auto_enable_on_connect",
    "block_local_input",
    "mode",
    "title",
    "subtitle",
    "bg_rgb",
    "fg_rgb",
    "image_path",
    "image_fit",
];

fn serialize_extra_fields_excluding<S>(
    fields: &ExtraConfigFields,
    known: &[&str],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(None)?;
    for (key, value) in fields {
        if !known.contains(&key.as_str()) {
            map.serialize_entry(key, value)?;
        }
    }
    map.end()
}

fn serialize_top_level_extra_fields<S>(
    fields: &ExtraConfigFields,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serialize_extra_fields_excluding(fields, TOP_LEVEL_KNOWN_FIELDS, serializer)
}

fn serialize_per_host_override_extra_fields<S>(
    fields: &ExtraConfigFields,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serialize_extra_fields_excluding(fields, PER_HOST_OVERRIDE_KNOWN_FIELDS, serializer)
}

fn serialize_saved_host_extra_fields<S>(
    fields: &ExtraConfigFields,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serialize_extra_fields_excluding(fields, SAVED_HOST_KNOWN_FIELDS, serializer)
}

fn serialize_agent_hub_extra_fields<S>(
    fields: &ExtraConfigFields,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serialize_extra_fields_excluding(fields, AGENT_HUB_KNOWN_FIELDS, serializer)
}

fn serialize_saved_forward_extra_fields<S>(
    fields: &ExtraConfigFields,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serialize_extra_fields_excluding(fields, SAVED_FORWARD_KNOWN_FIELDS, serializer)
}

fn serialize_privacy_screensaver_extra_fields<S>(
    fields: &ExtraConfigFields,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serialize_extra_fields_excluding(fields, PRIVACY_SCREENSAVER_KNOWN_FIELDS, serializer)
}

const SEALED_RELAY_CREDS_VERSION: u32 = 1;
const SEALED_RELAY_CREDS_AAD: &[u8] = b"aetherdesk-relay-creds-v1";
const SEALED_SLOT_AAD: &[u8] = b"aetherdesk-relay-creds-slot-v1";

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Normalize a hardware NIC MAC address to uppercase `AA:BB:CC:DD:EE:FF`.
pub fn normalize_nic_mac(raw: &str) -> Result<String, CoreError> {
    let bytes = crate::audit::parse_mac_address(raw)?;
    Ok(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeerEntry {
    pub id: String,
    pub label: String,
    /// Missing values (and missing individual fields) fail closed to
    /// `deny_all_permissions()`; a fresh pairing uses `pairing_default_permissions()`.
    pub permissions: PeerPermissions,
    /// Optional Unix timestamp (seconds) when this peer authorization expires.
    /// `None` means permanent (unlimited) authorization until explicitly revoked.
    pub expires_at_unix: Option<u64>,
    /// Optional bound physical NIC MAC address (`AA:BB:CC:DD:EE:FF`) recorded for this peer.
    pub bound_nic_mac: Option<String>,
    /// Unix timestamp (seconds) when this authorization was granted or renewed.
    pub granted_at_unix: Option<u64>,
    /// Unknown fields on the peer entry itself, kept structurally equal across load/save.
    pub extra_fields: ExtraConfigFields,
    /// Unknown fields inside `permissions`, kept structurally equal across load/save.
    pub permissions_extra_fields: ExtraConfigFields,
}

impl Serialize for PeerEntry {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut permissions = match serde_json::to_value(self.permissions) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => {
                return Err(serde::ser::Error::custom(
                    "serialize peer permissions failed",
                ))
            }
        };
        for (key, value) in &self.permissions_extra_fields {
            if !PEER_PERMISSION_KEYS.contains(&key.as_str()) {
                permissions
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
        }
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("label", &self.label)?;
        map.serialize_entry("permissions", &serde_json::Value::Object(permissions))?;
        if let Some(expires_at_unix) = self.expires_at_unix {
            map.serialize_entry("expires_at_unix", &expires_at_unix)?;
        }
        if let Some(bound_nic_mac) = &self.bound_nic_mac {
            map.serialize_entry("bound_nic_mac", bound_nic_mac)?;
        }
        if let Some(granted_at_unix) = self.granted_at_unix {
            map.serialize_entry("granted_at_unix", &granted_at_unix)?;
        }
        for (key, value) in &self.extra_fields {
            if !PEER_ENTRY_KNOWN_FIELDS.contains(&key.as_str()) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

struct PeerPermissionsWire {
    permissions: PeerPermissions,
    extra_fields: ExtraConfigFields,
}

impl<'de> Deserialize<'de> for PeerPermissionsWire {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{Error as _, MapAccess, Visitor};
        use std::fmt;

        struct PermissionsVisitor;

        impl<'de> Visitor<'de> for PermissionsVisitor {
            type Value = PeerPermissionsWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("struct PeerPermissions")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                // Missing individual fields fail closed: absence never grants a capability.
                let mut permissions = deny_all_permissions();
                let mut extra_fields = ExtraConfigFields::new();
                let mut seen = BTreeSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(A::Error::custom(format!("duplicate field `{key}`")));
                    }
                    match key.as_str() {
                        "desktop_view" => permissions.desktop_view = map.next_value()?,
                        "input_control" => permissions.input_control = map.next_value()?,
                        "clipboard" => permissions.clipboard = map.next_value()?,
                        "audio" => permissions.audio = map.next_value()?,
                        "file_transfer" => permissions.file_transfer = map.next_value()?,
                        "port_forward" => permissions.port_forward = map.next_value()?,
                        "remote_terminal" => permissions.remote_terminal = map.next_value()?,
                        "privacy_screen" => permissions.privacy_screen = map.next_value()?,
                        "power_control" => permissions.power_control = map.next_value()?,
                        "agent_hub" => permissions.agent_hub = map.next_value()?,
                        "audit_read" => permissions.audit_read = map.next_value()?,
                        _ if PEER_PERMISSION_KEYS.contains(&key.as_str()) => {
                            return Err(A::Error::custom(format!(
                                "known permission field `{key}` is not handled"
                            )));
                        }
                        _ => {
                            extra_fields.insert(key, map.next_value()?);
                        }
                    }
                }
                Ok(PeerPermissionsWire {
                    permissions,
                    extra_fields,
                })
            }
        }

        deserializer.deserialize_map(PermissionsVisitor)
    }
}

/// Distinguishes an absent `permissions` field (defaults for legacy configs) from an explicit
/// `permissions: null` or wrong type, which must fail closed just like the derived struct did.
#[derive(Default)]
enum PeerPermissionsField {
    #[default]
    Missing,
    Present(PeerPermissionsWire),
}

impl<'de> Deserialize<'de> for PeerPermissionsField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        PeerPermissionsWire::deserialize(deserializer).map(PeerPermissionsField::Present)
    }
}

impl<'de> Deserialize<'de> for PeerEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct PeerEntryWire {
            id: String,
            label: String,
            #[serde(default)]
            permissions: PeerPermissionsField,
            #[serde(default)]
            expires_at_unix: Option<u64>,
            #[serde(default)]
            bound_nic_mac: Option<String>,
            #[serde(default)]
            granted_at_unix: Option<u64>,
            #[serde(flatten)]
            extra_fields: ExtraConfigFields,
        }
        let wire = PeerEntryWire::deserialize(deserializer)?;
        let (permissions, permissions_extra_fields) = match wire.permissions {
            PeerPermissionsField::Missing => (deny_all_permissions(), ExtraConfigFields::new()),
            PeerPermissionsField::Present(wire) => (wire.permissions, wire.extra_fields),
        };
        Ok(Self {
            id: wire.id,
            label: wire.label,
            permissions,
            expires_at_unix: wire.expires_at_unix,
            bound_nic_mac: wire.bound_nic_mac,
            granted_at_unix: wire.granted_at_unix,
            extra_fields: wire.extra_fields,
            permissions_extra_fields,
        })
    }
}

/// Canonical identity key shared with `PeerAcl`: trimmed + ASCII lowercase.
fn normalized_peer_key(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

/// Keys that appear more than once in `allowed_peers`; duplicates fail closed.
fn duplicate_peer_keys(peers: &[PeerEntry]) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for peer in peers {
        let key = normalized_peer_key(&peer.id);
        if key.is_empty() {
            continue;
        }
        if !seen.insert(key.clone()) {
            duplicates.insert(key);
        }
    }
    duplicates
}

/// Look up a peer by normalized identity; unknown, empty or duplicate identities
/// return `None` so every reader fails closed identically to `PeerAcl`.
fn find_unique_peer<'a>(peers: &'a [PeerEntry], peer_id: &str) -> Option<&'a PeerEntry> {
    let key = normalized_peer_key(peer_id);
    if key.is_empty() {
        return None;
    }
    let mut matches = peers.iter().filter(|p| normalized_peer_key(&p.id) == key);
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}

fn find_unique_peer_mut<'a>(
    peers: &'a mut [PeerEntry],
    peer_id: &str,
) -> Option<&'a mut PeerEntry> {
    let key = normalized_peer_key(peer_id);
    if key.is_empty() {
        return None;
    }
    let mut matches = peers
        .iter()
        .enumerate()
        .filter(|(_, p)| normalized_peer_key(&p.id) == key);
    let (index, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(&mut peers[index])
}

impl PeerEntry {
    /// Per-capability check for this record at a point in time; expired records deny all.
    pub fn has_capability_at(&self, capability: PeerCapability, now_unix: u64) -> bool {
        self.is_active_at(now_unix) && has_capability(&self.permissions, capability)
    }

    pub fn is_expired_at(&self, now_unix: u64) -> bool {
        self.expires_at_unix.is_some_and(|exp| now_unix >= exp)
    }

    pub fn is_active_at(&self, now_unix: u64) -> bool {
        !self.is_expired_at(now_unix)
    }

    pub fn remaining_secs_at(&self, now_unix: u64) -> Option<u64> {
        self.expires_at_unix.map(|exp| exp.saturating_sub(now_unix))
    }

    pub fn validity_label_at(&self, now_unix: u64) -> String {
        match self.remaining_secs_at(now_unix) {
            None => "永久有效".to_string(),
            Some(0) => "已过期".to_string(),
            Some(secs) if secs >= 86_400 => format!("剩余 {}天", secs.div_ceil(86_400)),
            Some(secs) if secs >= 3_600 => format!("剩余 {}小时", secs.div_ceil(3_600)),
            Some(secs) => format!("剩余 {}分钟", secs.div_ceil(60)),
        }
    }

    pub fn cli_validity_tag_at(&self, now_unix: u64) -> String {
        match self.remaining_secs_at(now_unix) {
            None => "permanent".to_string(),
            Some(0) => "EXPIRED".to_string(),
            Some(secs) if secs >= 86_400 => format!("expires in {}d", secs.div_ceil(86_400)),
            Some(secs) if secs >= 3_600 => format!("expires in {}h", secs.div_ceil(3_600)),
            Some(secs) => format!("expires in {}m", secs.div_ceil(60)),
        }
    }
}

/// Per-host Viewer-side session overrides saved locally on the Controller (`SavedHost`).
///
/// Precedence rule:
/// - First connection to a Host (all fields `None`): honor the Host's own default policy
///   (e.g., if Host has `privacy_screensaver.auto_enable_on_connect = true`, privacy screen starts ON).
/// - When the Viewer adjusts an overridable control during a session (privacy toggle, quality, FPS,
///   scale mode, audio, clipboard, view-only), it is recorded ONLY here on the Viewer for this Host
///   (never mutating the Host's own defaults for other controllers).
/// - On subsequent connections by this Viewer to the same Host, any `Some(...)` override takes
///   precedence over the Host's default; `None` fields continue inheriting Host defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PerHostViewerOverrides {
    pub quality_preset: Option<QualityPreset>,
    pub target_fps: Option<u32>,
    pub display_scale_mode: Option<String>,
    pub enable_audio: Option<bool>,
    pub enable_clipboard_sync: Option<bool>,
    pub privacy_screen: Option<bool>,
    pub view_only: Option<bool>,
    /// Unknown fields kept structurally equal across load/save (see [`ExtraConfigFields`]).
    #[serde(flatten, serialize_with = "serialize_per_host_override_extra_fields")]
    pub extra_fields: ExtraConfigFields,
}

impl PerHostViewerOverrides {
    /// Narrow a Host-granted scope with this Viewer's local overrides. Only `false`
    /// overrides take effect; a Viewer override can never enable a Host-denied capability.
    pub fn narrow_permissions(&self, host: PeerPermissions) -> PeerPermissions {
        let mut scope = host;
        if self.view_only == Some(true) {
            scope.input_control = false;
        }
        if self.enable_audio == Some(false) {
            scope.audio = false;
        }
        if self.enable_clipboard_sync == Some(false) {
            scope.clipboard = false;
        }
        if self.privacy_screen == Some(false) {
            scope.privacy_screen = false;
        }
        scope
    }

    pub fn has_any(&self) -> bool {
        self.quality_preset.is_some()
            || self.target_fps.is_some()
            || self.display_scale_mode.is_some()
            || self.enable_audio.is_some()
            || self.enable_clipboard_sync.is_some()
            || self.privacy_screen.is_some()
            || self.view_only.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedHost {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub direct_addr: String,
    /// Optional MAC address (e.g. `AA:BB:CC:DD:EE:FF`) for LAN Wake-on-LAN.
    #[serde(default)]
    pub mac_address: String,
    /// Unix timestamp (seconds) when this host was last successfully connected (desktop or tunnel).
    #[serde(default)]
    pub last_connected_at: Option<u64>,
    /// Last reported remote OS label (e.g. `"macOS"`, `"Windows"`, `"Linux"`).
    #[serde(default)]
    pub last_os: String,
    /// Controller-side per-device overrides (never alters the remote Host's own defaults).
    #[serde(default)]
    pub viewer_overrides: PerHostViewerOverrides,
    /// Whether this saved peer participates in P2P A2A Agent Hub discovery & cross-device dispatch.
    #[serde(default = "default_true")]
    pub agent_discovery_enabled: bool,
    /// Unknown fields kept structurally equal across load/save (see [`ExtraConfigFields`]).
    #[serde(flatten, serialize_with = "serialize_saved_host_extra_fields")]
    pub extra_fields: ExtraConfigFields,
}

/// Supported local AI Agent adapter backends registered in the built-in AetherDesk Agent Hub.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum LocalAgentAdapter {
    /// OpenAI Codex CLI (`codex exec --json --skip-git-repo-check -`)
    CodexCli,
    /// Anthropic Claude Code CLI (`claude --print --output-format stream-json --verbose`)
    ClaudeCli,
    /// Google Antigravity CLI (`agy --print --output-format stream-json`)
    AgyCli,
    /// Upstream standard A2A JSON-RPC 2.0 + SSE HTTP server (`http://127.0.0.1:...`)
    A2aHttp,
    /// Custom local command/script adapter (prompt on stdin, streaming stdout)
    CustomCli,
}

impl LocalAgentAdapter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CodexCli => "codex-cli",
            Self::ClaudeCli => "claude-cli",
            Self::AgyCli => "agy-cli",
            Self::A2aHttp => "a2a-http",
            Self::CustomCli => "custom-cli",
        }
    }

    pub const fn display_label(self) -> &'static str {
        match self {
            Self::CodexCli => "Codex CLI",
            Self::ClaudeCli => "Claude Code",
            Self::AgyCli => "Antigravity CLI",
            Self::A2aHttp => "A2A HTTP",
            Self::CustomCli => "Custom CLI",
        }
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "codex" | "codex-cli" | "codex_cli" => Some(Self::CodexCli),
            "claude" | "claude-cli" | "claude_cli" | "claude-code" => Some(Self::ClaudeCli),
            "agy" | "agy-cli" | "agy_cli" | "antigravity" => Some(Self::AgyCli),
            "a2a" | "http" | "a2a-http" | "a2a_http" => Some(Self::A2aHttp),
            "custom" | "custom-cli" | "custom_cli" | "cli" => Some(Self::CustomCli),
            _ => None,
        }
    }
}

/// Configuration for one local AI Agent registered into this device's AetherDesk A2A Agent Hub.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LocalAgentConfig {
    /// Stable URL-safe slug (e.g. `"codex"`, `"claude"`, `"agy"`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Short capability description advertised in the A2A `AgentCard`.
    pub description: String,
    /// Backend adapter type.
    pub adapter: LocalAgentAdapter,
    /// Whether this agent is locally active in the Hub.
    pub enabled: bool,
    /// Whether authorized remote peers may discover and invoke this agent over A2A.
    pub expose_to_peers: bool,
    /// Optional explicit executable path (empty = auto-discover on PATH / standard install dirs).
    pub executable: String,
    /// Upstream A2A JSON-RPC URL when `adapter == LocalAgentAdapter::A2aHttp`.
    pub endpoint_url: String,
    /// Optional bearer token for upstream `A2aHttp` (never printed in logs).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_token: String,
    /// Optional working directory for CLI execution (supports `~/`).
    pub default_cwd: String,
    /// Optional model override forwarded to the CLI adapter.
    pub model: String,
    /// Optional extra CLI flags appended to the adapter command.
    pub extra_args: Vec<String>,
    /// Semantic skill tags advertised in the A2A `AgentCard`.
    pub skills: Vec<String>,
    /// Allow non-interactive auto-execution mode on adapters that support it.
    pub auto_approve: bool,
}

impl Default for LocalAgentConfig {
    fn default() -> Self {
        Self {
            id: "custom-agent".to_string(),
            name: "Custom Agent".to_string(),
            description: "Local AI Agent bridged by AetherDesk A2A Hub".to_string(),
            adapter: LocalAgentAdapter::CustomCli,
            enabled: true,
            expose_to_peers: true,
            executable: String::new(),
            endpoint_url: String::new(),
            auth_token: String::new(),
            default_cwd: String::new(),
            model: String::new(),
            extra_args: Vec::new(),
            skills: vec!["general".to_string()],
            auto_approve: false,
        }
    }
}

impl LocalAgentConfig {
    pub fn preset_codex() -> Self {
        Self {
            id: "codex".to_string(),
            name: "Codex CLI".to_string(),
            description: "OpenAI Codex CLI coding & automation agent".to_string(),
            adapter: LocalAgentAdapter::CodexCli,
            enabled: true,
            expose_to_peers: true,
            executable: String::new(),
            endpoint_url: String::new(),
            auth_token: String::new(),
            default_cwd: String::new(),
            model: String::new(),
            extra_args: Vec::new(),
            skills: vec![
                "coding".to_string(),
                "refactor".to_string(),
                "review".to_string(),
                "shell".to_string(),
            ],
            auto_approve: false,
        }
    }

    pub fn preset_claude() -> Self {
        Self {
            id: "claude".to_string(),
            name: "Claude Code".to_string(),
            description: "Anthropic Claude Code CLI engineering agent".to_string(),
            adapter: LocalAgentAdapter::ClaudeCli,
            enabled: true,
            expose_to_peers: true,
            executable: String::new(),
            endpoint_url: String::new(),
            auth_token: String::new(),
            default_cwd: String::new(),
            model: String::new(),
            extra_args: Vec::new(),
            skills: vec![
                "coding".to_string(),
                "architecture".to_string(),
                "debugging".to_string(),
                "review".to_string(),
            ],
            auto_approve: false,
        }
    }

    pub fn preset_agy() -> Self {
        Self {
            id: "agy".to_string(),
            name: "Antigravity CLI".to_string(),
            description: "Google Antigravity autonomous multi-tool agent".to_string(),
            adapter: LocalAgentAdapter::AgyCli,
            enabled: true,
            expose_to_peers: true,
            executable: String::new(),
            endpoint_url: String::new(),
            auth_token: String::new(),
            default_cwd: String::new(),
            model: String::new(),
            extra_args: Vec::new(),
            skills: vec![
                "coding".to_string(),
                "research".to_string(),
                "automation".to_string(),
                "orchestration".to_string(),
            ],
            auto_approve: false,
        }
    }
}

/// Persistent A2A Agent Hub settings stored inside `DeskAppConfig` (preserved across upgrades).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentHubConfig {
    /// Master switch for running the built-in local A2A HTTP/SSE Hub service.
    pub enabled: bool,
    /// Allow authorized remote peers to discover and invoke exposed local agents.
    pub expose_to_peers: bool,
    /// Automatically wake/spawn registered CLI agents on incoming A2A requests.
    pub auto_wake_agents: bool,
    /// Loopback HTTP port for the local A2A Gateway (`0` = OS ephemeral port).
    pub local_http_port: u16,
    /// Maximum cross-device A2A forwarding hops (loop protection).
    pub max_hops: u8,
    /// Per-task execution timeout in seconds.
    pub task_timeout_secs: u64,
    /// Registered local AI Agents (defaults to Codex, Claude Code, and Antigravity presets).
    pub agents: Vec<LocalAgentConfig>,
    /// Unknown fields kept structurally equal across load/save (see [`ExtraConfigFields`]).
    #[serde(flatten, serialize_with = "serialize_agent_hub_extra_fields")]
    pub extra_fields: ExtraConfigFields,
}

impl Default for AgentHubConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            expose_to_peers: true,
            auto_wake_agents: true,
            local_http_port: 17860,
            max_hops: 6,
            task_timeout_secs: 600,
            agents: vec![
                LocalAgentConfig::preset_codex(),
                LocalAgentConfig::preset_claude(),
                LocalAgentConfig::preset_agy(),
            ],
            extra_fields: ExtraConfigFields::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SavedForwardTemplate {
    pub id: String,
    pub label: String,
    pub target_host_id: String,
    pub target_host_label: String,
    pub is_reverse: bool,
    pub local_bind: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    pub auto_start: bool,
    /// Unknown fields kept structurally equal across load/save (see [`ExtraConfigFields`]).
    #[serde(flatten, serialize_with = "serialize_saved_forward_extra_fields")]
    pub extra_fields: ExtraConfigFields,
}

impl Default for SavedForwardTemplate {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: "Web Dev".to_string(),
            target_host_id: String::new(),
            target_host_label: String::new(),
            is_reverse: false,
            local_bind: "127.0.0.1".to_string(),
            local_port: 8080,
            remote_host: "127.0.0.1".to_string(),
            remote_port: 8080,
            auto_start: false,
            extra_fields: ExtraConfigFields::new(),
        }
    }
}

/// Persistent Host-side privacy curtain & custom screensaver configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PrivacyScreensaverSettings {
    /// Automatically activate privacy curtain when an authorized Viewer connects.
    pub auto_enable_on_connect: bool,
    /// Block local physical keyboard/mouse on Host while privacy curtain is active.
    pub block_local_input: bool,
    /// `"black"` | `"color"` | `"text"` | `"image"`
    pub mode: String,
    pub title: String,
    pub subtitle: String,
    pub bg_rgb: [u8; 3],
    pub fg_rgb: [u8; 3],
    /// Local path to custom PNG/JPEG wallpaper image when `mode == "image"`.
    pub image_path: String,
    pub image_fit: PrivacyScreenFit,
    /// Unknown fields kept structurally equal across load/save (see [`ExtraConfigFields`]).
    #[serde(flatten, serialize_with = "serialize_privacy_screensaver_extra_fields")]
    pub extra_fields: ExtraConfigFields,
}

impl Default for PrivacyScreensaverSettings {
    fn default() -> Self {
        Self {
            auto_enable_on_connect: false,
            block_local_input: false,
            mode: "text".to_string(),
            title: "AetherDesk 远程办公保护中".to_string(),
            subtitle: "已启用防窥屏 · 按 Ctrl+Alt+Shift+Esc 可本地紧急解除".to_string(),
            bg_rgb: [10, 14, 24],
            fg_rgb: [226, 232, 240],
            image_path: String::new(),
            image_fit: PrivacyScreenFit::Cover,
            extra_fields: ExtraConfigFields::new(),
        }
    }
}

impl PrivacyScreensaverSettings {
    /// Convert persisted screensaver settings into a wire-ready `PrivacyScreenConfig`
    /// (encoding any configured local PNG/JPEG wallpaper into QOI RGBA8).
    pub fn to_privacy_config(
        &self,
        enabled: bool,
    ) -> aether_protocol::control::PrivacyScreenConfig {
        use aether_protocol::control::{PrivacyScreenConfig, PrivacyScreenMode};
        if !enabled {
            return PrivacyScreenConfig {
                enabled: false,
                mode: PrivacyScreenMode::SolidBlack,
                block_local_input: false,
            };
        }
        let mode = match self.mode.trim().to_ascii_lowercase().as_str() {
            "color" => PrivacyScreenMode::CustomColor {
                r: self.bg_rgb[0],
                g: self.bg_rgb[1],
                b: self.bg_rgb[2],
            },
            "text" => PrivacyScreenMode::CustomText {
                title: self.title.clone(),
                subtitle: self.subtitle.clone(),
                bg_rgb: self.bg_rgb,
                fg_rgb: self.fg_rgb,
            },
            "image" if !self.image_path.trim().is_empty() => {
                match aether_platform::privacy::encode_image_file_to_privacy_qoi(Path::new(
                    self.image_path.trim(),
                )) {
                    Ok((width, height, qoi_rgba)) => PrivacyScreenMode::CustomImage {
                        width,
                        height,
                        qoi_rgba,
                        fit: self.image_fit,
                    },
                    Err(_) => PrivacyScreenMode::CustomText {
                        title: self.title.clone(),
                        subtitle: format!("无法加载壁纸: {}", self.image_path),
                        bg_rgb: self.bg_rgb,
                        fg_rgb: self.fg_rgb,
                    },
                }
            }
            _ => PrivacyScreenMode::SolidBlack,
        };
        PrivacyScreenConfig {
            enabled: true,
            mode,
            block_local_input: self.block_local_input,
        }
    }
}

pub const CURRENT_CONFIG_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeskAppConfig {
    /// Explicit configuration schema version for forward/backward migration safety.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub device_name: String,
    pub relay_url: String,
    /// Optional backup private `iroh-relay` URLs in strict priority order (used automatically when
    /// primary `relay_url` is unreachable, with Make-Before-Break auto-failback once primary recovers).
    #[serde(default)]
    pub backup_relay_urls: Vec<String>,
    /// Imported groups must not inherit ambient credentials after a save and reload.
    #[serde(default)]
    pub relay_from_invite: bool,
    /// Relay authentication token loaded from legacy configs or runtime environment
    /// (`AETHER_RELAY_TOKEN`), never re-serialized in plaintext to `app-config.json`.
    /// Supports either a single shared token across primary + backup relays, or comma/newline
    /// aligned per-relay tokens matching `[relay_url, backup_relay_urls...]`.
    #[serde(default, skip_serializing)]
    pub relay_token: String,
    /// Enable Relay for lightweight signaling, P2P NAT traversal, control, and remote terminal.
    pub allow_relay_fallback: bool,
    /// Allow heavy desktop video/still/audio media to traverse the Relay server when not on
    /// `DirectP2p`. Defaults to `false` so low-spec relay VPSes only carry lightweight signaling
    /// and never get saturated by 4K media traffic.
    #[serde(default)]
    pub allow_relay_media: bool,
    /// Disable OS-level synthetic input injection while still accepting protocol input.
    /// Defaults to `false` for backwards compatibility with existing configs.
    #[serde(default)]
    pub disable_os_input: bool,
    pub allowed_peers: Vec<PeerEntry>,
    pub saved_hosts: Vec<SavedHost>,
    pub quality_preset: QualityPreset,
    pub modifier_map: ModifierMapMode,
    pub invert_scroll: bool,
    pub target_fps: u32,
    pub enable_virtual_display: bool,
    pub match_viewer_resolution: bool,
    pub virtual_width: u32,
    pub virtual_height: u32,
    pub auto_start_host: bool,
    pub enable_clipboard_sync: bool,
    pub enable_audio: bool,
    pub minimize_to_tray_on_close: bool,
    pub launch_at_startup: bool,
    #[serde(default)]
    pub tunnel_capabilities: TunnelCapabilities,
    #[serde(default)]
    pub privacy_screensaver: PrivacyScreensaverSettings,
    #[serde(default)]
    pub saved_forwards: Vec<SavedForwardTemplate>,
    #[serde(default)]
    pub allow_power_control: bool,
    #[serde(default)]
    pub lock_on_disconnect: bool,
    #[serde(default)]
    pub idle_timeout_mins: u32,
    /// `"fit"` | `"actual"` | `"stretch"`
    #[serde(default = "default_scale_mode")]
    pub display_scale_mode: String,
    /// `"system"` | `"dark"` | `"light"`
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String,
    /// Show translucent bottom-right live transfer telemetry panel during remote sessions.
    #[serde(default = "default_true")]
    pub show_live_stats_overlay: bool,
    /// Show the local-only Host Safety Floating Orb when another device is controlling this machine.
    #[serde(default = "default_true")]
    pub show_host_floating_orb: bool,
    /// Remote control bar layout: `"topbar"` (UU Remote docked top chrome bar) | `"floating"` (auto-collapsing capsule).
    #[serde(default = "default_remote_hud_style")]
    pub remote_hud_style: String,
    #[serde(default)]
    pub socks5_bind_port: u16,
    /// Built-in P2P A2A Agent Hub configuration (registered local CLI/HTTP agents & gateway).
    #[serde(default)]
    pub agent_hub: AgentHubConfig,
    /// Unknown top-level fields from legacy or newer schema versions, kept structurally equal on
    /// save (see [`ExtraConfigFields`]).
    #[serde(flatten, serialize_with = "serialize_top_level_extra_fields")]
    pub extra_fields: ExtraConfigFields,
}

fn default_schema_version() -> u32 {
    CURRENT_CONFIG_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

fn default_scale_mode() -> String {
    "fit".to_string()
}

fn default_theme_mode() -> String {
    "system".to_string()
}

fn default_remote_hud_style() -> String {
    "topbar".to_string()
}

impl Default for DeskAppConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_CONFIG_SCHEMA_VERSION,
            device_name: default_device_name(),
            relay_url: String::new(),
            backup_relay_urls: Vec::new(),
            relay_from_invite: false,
            relay_token: String::new(),
            allow_relay_fallback: true,
            allow_relay_media: false,
            disable_os_input: false,
            allowed_peers: Vec::new(),
            saved_hosts: Vec::new(),
            quality_preset: QualityPreset::CodingSharp,
            modifier_map: ModifierMapMode::OfficeProductivity,
            invert_scroll: true,
            target_fps: 60,
            enable_virtual_display: false,
            match_viewer_resolution: false,
            virtual_width: 2560,
            virtual_height: 1440,
            auto_start_host: false,
            enable_clipboard_sync: true,
            enable_audio: true,
            minimize_to_tray_on_close: true,
            launch_at_startup: false,
            tunnel_capabilities: TunnelCapabilities::default(),
            privacy_screensaver: PrivacyScreensaverSettings::default(),
            saved_forwards: Vec::new(),
            allow_power_control: false,
            lock_on_disconnect: false,
            idle_timeout_mins: 0,
            display_scale_mode: default_scale_mode(),
            theme_mode: default_theme_mode(),
            show_live_stats_overlay: true,
            show_host_floating_orb: true,
            remote_hud_style: default_remote_hud_style(),
            socks5_bind_port: 1080,
            agent_hub: AgentHubConfig::default(),
            extra_fields: ExtraConfigFields::new(),
        }
    }
}

impl DeskAppConfig {
    pub fn config_dir() -> PathBuf {
        if let Ok(override_dir) = std::env::var("AETHER_CONFIG_DIR") {
            let trimmed = override_dir.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("AetherDesk");
        }

        #[cfg(target_os = "macos")]
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("AetherDesk");
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
                return PathBuf::from(xdg).join("aether-desk");
            }
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home).join(".config").join("aether-desk");
            }
        }

        PathBuf::from("aether-desk-data")
    }

    /// Serialize local peer edits with the active desktop listener. CLI changes
    /// must not bypass its local consent guard or miss its live revocation path.
    pub fn pairing_guard(path: &Path) -> Result<std::fs::File, CoreError> {
        Self::edit_guard(path, "pairing.lock")
    }

    fn edit_guard(path: &Path, extension: &str) -> Result<std::fs::File, CoreError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension(extension))?;
        file.try_lock()
            .map_err(|_| CoreError::Tunnel("请在正在运行的被控端管理配对，或稍后重试".into()))?;
        Ok(file)
    }

    pub fn config_file_path() -> PathBuf {
        Self::config_dir().join("app-config.json")
    }

    pub fn key_file_path() -> PathBuf {
        Self::config_dir().join("device.key")
    }

    pub fn cli_key_file_path() -> PathBuf {
        Self::config_dir().join("cli.key")
    }

    pub fn log_file_path() -> PathBuf {
        Self::config_dir().join("aether-desk.log")
    }

    pub fn daemon_ipc_file_path() -> PathBuf {
        Self::config_dir().join("daemon.ipc")
    }

    pub fn daemon_lock_file_path() -> PathBuf {
        Self::config_dir().join("daemon.lock")
    }

    pub fn audit_log_file_path() -> PathBuf {
        Self::config_dir().join("audit.jsonl")
    }

    pub fn relay_creds_file_path() -> PathBuf {
        Self::config_dir().join("relay-creds.sealed")
    }

    pub fn agent_hub_descriptor_file_path() -> PathBuf {
        Self::config_dir().join("agent-hub.json")
    }

    pub fn agent_artifacts_dir() -> PathBuf {
        Self::config_dir().join("agent-artifacts")
    }

    pub fn load_or_default(path: &Path) -> Self {
        let mut cfg = read_config_with_backup(path).unwrap_or_default();
        if cfg.schema_version < CURRENT_CONFIG_SCHEMA_VERSION {
            cfg.schema_version = CURRENT_CONFIG_SCHEMA_VERSION;
        }
        let creds_path = sealed_creds_path_for(path);
        let key_path = device_key_path_for(path);
        if cfg.relay_token.trim().is_empty() {
            if let Some(unsealed) = unseal_relay_token_if_available(&creds_path, &key_path) {
                cfg.relay_token = unsealed;
            }
        } else if key_path.is_file() && !creds_path.is_file() {
            // Auto-migrate legacy plaintext relay_token into the hardware-bound sealed store
            // on first load so subsequent saves/upgrades never lose relay connectivity.
            let _ = seal_relay_token_for_device(&creds_path, &key_path, &cfg.relay_token);
        }
        cfg
    }

    /// Persist application state without rewriting the device-bound relay vault.
    pub fn save_settings_only(&self, path: &Path) -> Result<(), CoreError> {
        let _writer = Self::edit_guard(path, "write.lock")?;
        self.write_settings(path)
    }

    fn write_settings(&self, path: &Path) -> Result<(), CoreError> {
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| CoreError::Tunnel(format!("serialize config failed: {e}")))?;
        atomic_write_config_with_backup(path, body.as_bytes(), &self.allowed_peers)
    }

    /// CLI address book, Agent and preference edits may outlive a pairing
    /// decision in another process. Never publish their stale inbound ACL.
    pub fn save_without_pairing_changes(&self, path: &Path) -> Result<(), CoreError> {
        let _writer = Self::edit_guard(path, "write.lock")?;
        let current = read_config_with_backup(path).unwrap_or_default();
        if current.allowed_peers != self.allowed_peers {
            return Err(CoreError::Tunnel("配对已变更，请重新执行设置操作".into()));
        }
        self.write_settings(path)?;
        self.save_relay_credentials(path)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), CoreError> {
        self.save_settings_only(path)?;
        self.save_relay_credentials(path)
    }

    fn save_relay_credentials(&self, path: &Path) -> Result<(), CoreError> {
        // Persist relay credentials ONLY in the separate hardware/device-key-bound sealed vault
        // when this installation already has a `device.key`. `app-config.json` never contains
        // plaintext `relay_token`.
        let key_path = device_key_path_for(path);
        let creds_path = sealed_creds_path_for(path);
        if key_path.is_file() {
            if self.relay_token.trim().is_empty() {
                if creds_path.exists() {
                    let _ = std::fs::remove_file(&creds_path);
                }
            } else {
                seal_relay_token_for_device(&creds_path, &key_path, &self.relay_token)?;
            }
        }
        Ok(())
    }

    pub fn load_or_create_device_key(path: &Path) -> Result<SecretKey, CoreError> {
        Ok(load_or_generate_secret_key(path)?)
    }

    fn relay_fields(&self) -> Vec<String> {
        std::iter::once(&self.relay_url)
            .chain(&self.backup_relay_urls)
            .cloned()
            .collect()
    }

    /// Preserve the editor's positions until URLs have been matched to their credentials.
    pub fn set_backup_relay_draft(&mut self, raw: &str) {
        self.backup_relay_urls.clear();
        if !raw.trim().is_empty() {
            self.backup_relay_urls.push(raw.to_owned());
        }
    }

    pub fn all_relay_urls(&self) -> Vec<String> {
        parse_relay_url_list(&self.relay_fields().join(","))
    }

    /// A link can initialize an empty relay group, never extend an existing one.
    pub fn adopt_invite_relays(&mut self, invite: &crate::audit::PairInvite) -> bool {
        let preset = std::env::var_os("AETHER_RELAY_TOKEN").is_some_and(|v| !v.is_empty());
        self.adopt_invite_group(invite, preset)
    }

    fn adopt_invite_group(&mut self, invite: &crate::audit::PairInvite, preset: bool) -> bool {
        if preset
            || !self.relay_url.trim().is_empty()
            || self.backup_relay_urls.iter().any(|s| !s.trim().is_empty())
            || !self.relay_token.trim().is_empty()
            || invite.relay_url.trim().is_empty()
        {
            return false;
        }
        let mut urls = std::iter::once(&invite.relay_url).chain(&invite.backup_relays);
        if urls.any(|s| s.trim().parse::<aether_transport::RelayUrl>().is_err()) {
            return false;
        }
        self.relay_url.clone_from(&invite.relay_url);
        self.backup_relay_urls.clone_from(&invite.backup_relays);
        self.relay_token.clone_from(&invite.relay_token);
        self.relay_from_invite = true;
        true
    }

    fn relay_credentials(&self, environment: Option<String>) -> String {
        if !self.relay_token.trim().is_empty() || self.relay_from_invite {
            self.relay_token.clone()
        } else {
            environment.unwrap_or_default()
        }
    }

    pub fn build_transport_config(&self, include_allowlist: bool) -> TransportConfig {
        let mut transport = TransportConfig {
            allow_relay_fallback: self.allow_relay_fallback,
            use_default_public_relays: self.allow_relay_fallback,
            ..Default::default()
        };
        let raw_token = self.relay_credentials(std::env::var("AETHER_RELAY_TOKEN").ok());
        transport.configure_relays(self.relay_fields(), &raw_token);

        if include_allowlist {
            transport.allowed_peer_ids = self.active_allowed_peer_ids();
        }
        transport
    }

    pub fn build_host_config(&self) -> HostConfig {
        HostConfig {
            device_name: self.effective_device_name(),
            transport: self.build_transport_config(true),
            prevent_sleep: true,
            enable_virtual_display: self.enable_virtual_display,
            tunnel_capabilities: self.tunnel_capabilities,
        }
    }

    pub fn build_viewer_config(&self) -> ViewerConfig {
        ViewerConfig {
            device_name: self.effective_device_name(),
            transport: self.build_transport_config(false),
            default_preference: SessionPreference {
                quality_preset: self.quality_preset,
                target_fps: self.target_fps.clamp(30, 120) as u16,
                prefer_444: true,
                match_viewer_resolution: self.match_viewer_resolution,
                modifier_map: self.modifier_map,
                invert_scroll: self.invert_scroll,
                enable_clipboard_sync: self.enable_clipboard_sync,
                enable_audio: self.enable_audio,
            },
        }
    }

    pub fn effective_device_name(&self) -> String {
        let trimmed = self.device_name.trim();
        if trimmed.is_empty() {
            default_device_name()
        } else {
            trimmed.to_string()
        }
    }

    pub fn active_allowed_peer_ids(&self) -> Vec<String> {
        self.active_allowed_peer_ids_at(now_unix_secs())
    }

    pub fn active_allowed_peer_ids_at(&self, now_unix: u64) -> Vec<String> {
        // A peer is only "paired/connectable" while it holds at least one active capability.
        // Duplicate identities are ambiguous and fail closed, matching `PeerAcl`.
        let duplicates = duplicate_peer_keys(&self.allowed_peers);
        self.allowed_peers
            .iter()
            .filter(|p| {
                let key = normalized_peer_key(&p.id);
                !key.is_empty()
                    && !duplicates.contains(&key)
                    && p.is_active_at(now_unix)
                    && PeerCapability::ALL
                        .iter()
                        .any(|cap| has_capability(&p.permissions, *cap))
            })
            .map(|p| normalized_peer_key(&p.id))
            .collect()
    }

    pub fn is_peer_active_at(&self, peer_id: &str, now_unix: u64) -> bool {
        find_unique_peer(&self.allowed_peers, peer_id).is_some_and(|p| {
            p.is_active_at(now_unix)
                && PeerCapability::ALL
                    .iter()
                    .any(|cap| has_capability(&p.permissions, *cap))
        })
    }

    /// Insert only. Replaying a legacy AddPeer must never renew or widen a grant.
    pub fn add_allowed_peer(&mut self, id: &str, label: &str) -> bool {
        self.add_allowed_peer_with_permissions(id, label, pairing_default_permissions())
    }

    /// Insert a peer with an explicit capability scope. Existing records are never
    /// modified, so replaying an add cannot renew, widen, or resurrect a grant.
    pub fn add_allowed_peer_with_permissions(
        &mut self,
        id: &str,
        label: &str,
        permissions: PeerPermissions,
    ) -> bool {
        let id = id.trim();
        if id.is_empty()
            || self
                .allowed_peers
                .iter()
                .any(|p| p.id.trim().eq_ignore_ascii_case(id))
        {
            return false;
        }
        self.allowed_peers.push(PeerEntry {
            id: id.to_string(),
            label: if label.trim().is_empty() {
                short_id(id)
            } else {
                label.trim().into()
            },
            permissions,
            expires_at_unix: None,
            bound_nic_mac: None,
            granted_at_unix: Some(now_unix_secs()),
            extra_fields: ExtraConfigFields::new(),
            permissions_extra_fields: ExtraConfigFields::new(),
        });
        true
    }

    /// Only call after explicit local consent for this exact authenticated identity.
    /// Confirm with the minimal Host default scope (screen view only); existing
    /// restricted records are replaced by that minimal scope, never widened.
    pub fn confirm_pairing(&mut self, id: &str, label: &str) -> Result<&PeerEntry, &'static str> {
        self.confirm_pairing_with_permissions(id, label, pairing_default_permissions())
    }

    /// Confirm a pairing with an explicit locally selected capability scope.
    pub fn confirm_pairing_with_permissions(
        &mut self,
        id: &str,
        label: &str,
        permissions: PeerPermissions,
    ) -> Result<&PeerEntry, &'static str> {
        let id = aether_transport::identity::parse_endpoint_id(id.trim())
            .map_err(|_| "设备身份无效")?
            .to_string();
        let mut matches = self
            .allowed_peers
            .iter_mut()
            .filter(|p| p.id.trim().eq_ignore_ascii_case(&id));
        if let Some(peer) = matches.next() {
            if matches.next().is_some() {
                return Err("设备记录重复，请先解除配对");
            }
            peer.permissions = permissions;
            peer.id = id.clone();
            peer.expires_at_unix = None;
            peer.granted_at_unix = Some(now_unix_secs());
            if !label.trim().is_empty() {
                peer.label = label.trim().into();
            }
        } else if !self.add_allowed_peer_with_permissions(&id, label, permissions) {
            return Err("无法添加设备");
        }
        find_unique_peer(&self.allowed_peers, &id).ok_or("无法保存配对")
    }

    pub fn set_peer_bound_nic(&mut self, id: &str, bound_nic_mac: Option<String>) -> bool {
        let Some(existing) = find_unique_peer_mut(&mut self.allowed_peers, id) else {
            return false;
        };
        existing.bound_nic_mac = bound_nic_mac
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| normalize_nic_mac(s).ok());
        true
    }

    pub fn permissions_for_peer(&self, peer_id: &str) -> PeerPermissions {
        find_unique_peer(&self.allowed_peers, peer_id)
            .map(|p| p.permissions)
            .unwrap_or_else(deny_all_permissions)
    }

    /// Effective scope for a peer at `now_unix`: unknown/expired/duplicate peers deny
    /// all capabilities, and the Host's saved Viewer overrides may only narrow the grant.
    pub fn effective_permissions_for_peer_at(
        &self,
        peer_id: &str,
        now_unix: u64,
    ) -> PeerPermissions {
        let entry = find_unique_peer(&self.allowed_peers, peer_id);
        let mut scope = effective_permissions(entry, None, now_unix);
        let key = normalized_peer_key(peer_id);
        if key.is_empty() {
            return deny_all_permissions();
        }
        // Duplicate saved-host records narrow by intersection; a tightened override on
        // any matching record is never dropped.
        for host in self
            .saved_hosts
            .iter()
            .filter(|h| normalized_peer_key(&h.id) == key)
        {
            scope = host.viewer_overrides.narrow_permissions(scope);
        }
        scope
    }

    pub fn effective_permissions_for_peer(&self, peer_id: &str) -> PeerPermissions {
        self.effective_permissions_for_peer_at(peer_id, now_unix_secs())
    }

    /// Per-capability check for a peer at `now_unix` (unknown, expired or
    /// ungranted capabilities all return `false`).
    pub fn has_peer_capability_at(
        &self,
        peer_id: &str,
        capability: PeerCapability,
        now_unix: u64,
    ) -> bool {
        has_capability(
            &self.effective_permissions_for_peer_at(peer_id, now_unix),
            capability,
        )
    }

    pub fn remove_allowed_peer(&mut self, id_or_label: &str) -> bool {
        let needle = id_or_label.trim();
        if needle.is_empty() {
            return false;
        }
        // A label can duplicate another label or even another device ID.
        let id = if self
            .allowed_peers
            .iter()
            .any(|p| p.id.trim().eq_ignore_ascii_case(needle))
        {
            needle.to_owned()
        } else {
            let mut matches = self
                .allowed_peers
                .iter()
                .filter(|p| p.label.eq_ignore_ascii_case(needle));
            let Some(peer) = matches.next() else {
                return false;
            };
            if matches.next().is_some() {
                return false;
            }
            peer.id.trim().to_owned()
        };
        self.allowed_peers
            .retain(|p| !p.id.trim().eq_ignore_ascii_case(&id));
        true
    }

    pub fn upsert_saved_host(&mut self, id: &str, label: &str, direct_addr: &str) {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return;
        }
        let clean_label = if label.trim().is_empty() {
            short_id(clean_id)
        } else {
            label.trim().to_string()
        };
        let clean_addr = direct_addr.trim().to_string();
        if let Some(existing) = self
            .saved_hosts
            .iter_mut()
            .find(|h| h.id.eq_ignore_ascii_case(clean_id))
        {
            existing.label = clean_label;
            existing.direct_addr = clean_addr;
            return;
        }
        self.saved_hosts.push(SavedHost {
            id: clean_id.to_string(),
            label: clean_label,
            direct_addr: clean_addr,
            mac_address: String::new(),
            last_connected_at: None,
            last_os: String::new(),
            viewer_overrides: PerHostViewerOverrides::default(),
            agent_discovery_enabled: true,
            extra_fields: ExtraConfigFields::new(),
        });
    }

    pub fn host_overrides(&self, host_id: &str) -> PerHostViewerOverrides {
        self.saved_hosts
            .iter()
            .find(|h| h.id.eq_ignore_ascii_case(host_id.trim()))
            .map(|h| h.viewer_overrides.clone())
            .unwrap_or_default()
    }

    pub fn update_host_overrides(
        &mut self,
        host_id: &str,
        f: impl FnOnce(&mut PerHostViewerOverrides),
    ) {
        if let Some(h) = self
            .saved_hosts
            .iter_mut()
            .find(|h| h.id.eq_ignore_ascii_case(host_id.trim()))
        {
            f(&mut h.viewer_overrides);
        }
    }

    pub fn clear_host_overrides(&mut self, host_id: &str) {
        self.update_host_overrides(host_id, |ov| *ov = PerHostViewerOverrides::default());
    }

    pub fn record_host_connected(&mut self, id: &str, label: &str, os: Option<&str>) {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return;
        }
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Some(existing) = self
            .saved_hosts
            .iter_mut()
            .find(|h| h.id.eq_ignore_ascii_case(clean_id))
        {
            existing.last_connected_at = Some(now_secs);
            if let Some(os_s) = os {
                if !os_s.trim().is_empty() {
                    existing.last_os = os_s.trim().to_string();
                }
            }
            if existing.label == short_id(clean_id) && !label.trim().is_empty() {
                existing.label = label.trim().to_string();
            }
            return;
        }
        self.saved_hosts.push(SavedHost {
            id: clean_id.to_string(),
            label: if label.trim().is_empty() {
                short_id(clean_id)
            } else {
                label.trim().to_string()
            },
            direct_addr: String::new(),
            mac_address: String::new(),
            last_connected_at: Some(now_secs),
            last_os: os.unwrap_or_default().trim().to_string(),
            viewer_overrides: PerHostViewerOverrides::default(),
            agent_discovery_enabled: true,
            extra_fields: ExtraConfigFields::new(),
        });
    }

    pub fn remove_saved_host(&mut self, id_or_label: &str) -> bool {
        let needle = id_or_label.trim();
        let before = self.saved_hosts.len();
        self.saved_hosts.retain(|h| {
            !h.id.eq_ignore_ascii_case(needle) && !h.label.eq_ignore_ascii_case(needle)
        });
        self.saved_hosts.len() != before
    }

    pub fn set_saved_host_agent_discovery(&mut self, id_or_label: &str, enabled: bool) -> bool {
        let needle = id_or_label.trim();
        if let Some(host) = self
            .saved_hosts
            .iter_mut()
            .find(|h| h.id.eq_ignore_ascii_case(needle) || h.label.eq_ignore_ascii_case(needle))
        {
            host.agent_discovery_enabled = enabled;
            return true;
        }
        false
    }

    pub fn upsert_local_agent(&mut self, mut agent: LocalAgentConfig) -> bool {
        let slug: String = agent
            .id
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = slug.trim_matches('-').to_string();
        if slug.is_empty() {
            return false;
        }
        agent.id = slug;
        if agent.name.trim().is_empty() {
            agent.name = agent.id.clone();
        }
        if let Some(existing) = self
            .agent_hub
            .agents
            .iter_mut()
            .find(|a| a.id.eq_ignore_ascii_case(&agent.id))
        {
            *existing = agent;
        } else {
            self.agent_hub.agents.push(agent);
        }
        true
    }

    pub fn remove_local_agent(&mut self, id: &str) -> bool {
        let needle = id.trim();
        let before = self.agent_hub.agents.len();
        self.agent_hub
            .agents
            .retain(|a| !a.id.eq_ignore_ascii_case(needle));
        self.agent_hub.agents.len() != before
    }
}

pub fn short_id(id: &str) -> String {
    if id.len() <= 16 {
        id.to_string()
    } else {
        format!("{}…{}", &id[..8], &id[id.len() - 6..])
    }
}

fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| {
            #[cfg(target_os = "macos")]
            {
                "Mac-Host".to_string()
            }
            #[cfg(target_os = "windows")]
            {
                "Windows-Desktop".to_string()
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                "Linux-Host".to_string()
            }
        })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedKeySlot {
    nonce_hex: String,
    wrapped_dek_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedRelayCredsFile {
    version: u32,
    #[serde(default)]
    nic_slots: Vec<SealedKeySlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_only_slot: Option<SealedKeySlot>,
    nonce_hex: String,
    ciphertext_hex: String,
}

fn sealed_creds_path_for(cfg_path: &Path) -> PathBuf {
    cfg_path.with_file_name("relay-creds.sealed")
}

fn device_key_path_for(cfg_path: &Path) -> PathBuf {
    cfg_path.with_file_name("device.key")
}

fn backup_config_path_for(cfg_path: &Path) -> PathBuf {
    let mut os = cfg_path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

fn read_config_with_backup(path: &Path) -> Option<DeskAppConfig> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(cfg) = serde_json::from_str::<DeskAppConfig>(&raw) {
            return Some(cfg);
        }
    }
    let bak = backup_config_path_for(path);
    if let Ok(raw) = std::fs::read_to_string(&bak) {
        if let Ok(cfg) = serde_json::from_str::<DeskAppConfig>(&raw) {
            return Some(cfg);
        }
    }
    None
}

fn atomic_write_bytes(
    path: &Path,
    bytes: &[u8],
    restrict_owner_only: bool,
) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".tmp.{}.{nanos}", std::process::id()));
    let tmp_path = path.with_file_name(tmp_name);

    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        #[cfg(unix)]
        if restrict_owner_only {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = restrict_owner_only;

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn atomic_write_config_with_backup(
    path: &Path,
    bytes: &[u8],
    peers: &[PeerEntry],
) -> Result<(), CoreError> {
    // A recovery copy must never resurrect a removed or more privileged peer.
    // Write this before publishing the new primary, including when recovering
    // from a truncated primary. Never add a grant to the backup on a failed save.
    if let Some(mut previous) = read_config_with_backup(path) {
        let before = previous.allowed_peers.len();
        previous.allowed_peers.retain(|p| peers.contains(p));
        let backup = serde_json::to_vec_pretty(&previous)
            .map_err(|e| CoreError::Tunnel(format!("serialize backup: {e}")))?;
        let result = atomic_write_bytes(&backup_config_path_for(path), &backup, false);
        if previous.allowed_peers.len() != before {
            result?;
        }
    }
    atomic_write_bytes(path, bytes, false)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let clean = s.trim();
    if !clean.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for i in (0..clean.len()).step_by(2) {
        let byte = u8::from_str_radix(&clean[i..i + 2], 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

fn derive_slot_kek(device_key_bytes: &[u8], nic_mac: Option<&str>) -> [u8; 32] {
    let mut material = Vec::with_capacity(device_key_bytes.len() + 32);
    material.extend_from_slice(device_key_bytes);
    if let Some(mac) = nic_mac {
        material.push(b'|');
        material.extend_from_slice(mac.as_bytes());
        blake3::derive_key("aetherdesk-relay-creds-nic-slot-v1", &material)
    } else {
        blake3::derive_key("aetherdesk-relay-creds-device-slot-v1", &material)
    }
}

fn aead_seal(
    key_bytes: &[u8; 32],
    aad: &[u8],
    plaintext: &[u8],
    rng: &SystemRandom,
) -> Result<(String, String), CoreError> {
    let mut nonce_raw = [0u8; 12];
    rng.fill(&mut nonce_raw)
        .map_err(|_| CoreError::Tunnel("CSPRNG failed while sealing relay credentials".into()))?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
        .map_err(|_| CoreError::Tunnel("failed creating AEAD key".into()))?;
    let key = LessSafeKey::new(unbound);
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_raw),
        Aad::from(aad),
        &mut in_out,
    )
    .map_err(|_| CoreError::Tunnel("AEAD encryption failed".into()))?;
    Ok((encode_hex(&nonce_raw), encode_hex(&in_out)))
}

fn aead_open(key_bytes: &[u8; 32], aad: &[u8], nonce_hex: &str, ct_hex: &str) -> Option<Vec<u8>> {
    let nonce_vec = decode_hex(nonce_hex)?;
    let nonce_arr: [u8; 12] = nonce_vec.try_into().ok()?;
    let mut in_out = decode_hex(ct_hex)?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes).ok()?;
    let key = LessSafeKey::new(unbound);
    let pt = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_arr),
            Aad::from(aad),
            &mut in_out,
        )
        .ok()?;
    Some(pt.to_vec())
}

fn read_device_key_bytes(key_path: &Path) -> Option<[u8; 32]> {
    let secret = load_or_generate_secret_key(key_path).ok()?;
    Some(secret.to_bytes())
}

fn seal_relay_token_with_nics(
    creds_path: &Path,
    device_key_bytes: &[u8; 32],
    nics: &[String],
    relay_token: &str,
) -> Result<(), CoreError> {
    let rng = SystemRandom::new();
    let mut dek = [0u8; 32];
    rng.fill(&mut dek)
        .map_err(|_| CoreError::Tunnel("CSPRNG failed generating relay DEK".into()))?;
    let (nonce_hex, ciphertext_hex) =
        aead_seal(&dek, SEALED_RELAY_CREDS_AAD, relay_token.as_bytes(), &rng)?;

    let mut nic_slots = Vec::new();
    for mac in nics {
        let kek = derive_slot_kek(device_key_bytes, Some(mac));
        let (slot_nonce, wrapped) = aead_seal(&kek, SEALED_SLOT_AAD, &dek, &rng)?;
        nic_slots.push(SealedKeySlot {
            nonce_hex: slot_nonce,
            wrapped_dek_hex: wrapped,
        });
    }
    let device_only_slot = if nic_slots.is_empty() {
        let kek = derive_slot_kek(device_key_bytes, None);
        let (slot_nonce, wrapped) = aead_seal(&kek, SEALED_SLOT_AAD, &dek, &rng)?;
        Some(SealedKeySlot {
            nonce_hex: slot_nonce,
            wrapped_dek_hex: wrapped,
        })
    } else {
        None
    };

    let envelope = SealedRelayCredsFile {
        version: SEALED_RELAY_CREDS_VERSION,
        nic_slots,
        device_only_slot,
        nonce_hex,
        ciphertext_hex,
    };
    let json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| CoreError::Tunnel(format!("serialize sealed relay creds failed: {e}")))?;
    atomic_write_bytes(creds_path, json.as_bytes(), true)
}

fn unseal_relay_token_with_nics(
    creds_path: &Path,
    device_key_bytes: &[u8; 32],
    nics: &[String],
) -> Option<String> {
    let raw = std::fs::read_to_string(creds_path).ok()?;
    let env: SealedRelayCredsFile = serde_json::from_str(&raw).ok()?;
    if env.version != SEALED_RELAY_CREDS_VERSION {
        return None;
    }

    let mut unwrapped_dek: Option<[u8; 32]> = None;
    if !env.nic_slots.is_empty() {
        'outer: for mac in nics {
            let kek = derive_slot_kek(device_key_bytes, Some(mac));
            for slot in &env.nic_slots {
                if let Some(dek_vec) = aead_open(
                    &kek,
                    SEALED_SLOT_AAD,
                    &slot.nonce_hex,
                    &slot.wrapped_dek_hex,
                ) {
                    if let Ok(arr) = <[u8; 32]>::try_from(dek_vec.as_slice()) {
                        unwrapped_dek = Some(arr);
                        break 'outer;
                    }
                }
            }
        }
    } else if let Some(slot) = &env.device_only_slot {
        let kek = derive_slot_kek(device_key_bytes, None);
        if let Some(dek_vec) = aead_open(
            &kek,
            SEALED_SLOT_AAD,
            &slot.nonce_hex,
            &slot.wrapped_dek_hex,
        ) {
            if let Ok(arr) = <[u8; 32]>::try_from(dek_vec.as_slice()) {
                unwrapped_dek = Some(arr);
            }
        }
    }

    let dek = unwrapped_dek?;
    let pt = aead_open(
        &dek,
        SEALED_RELAY_CREDS_AAD,
        &env.nonce_hex,
        &env.ciphertext_hex,
    )?;
    String::from_utf8(pt).ok()
}

fn seal_relay_token_for_device(
    creds_path: &Path,
    key_path: &Path,
    relay_token: &str,
) -> Result<(), CoreError> {
    let Some(device_key_bytes) = read_device_key_bytes(key_path) else {
        return Ok(());
    };
    let nics = discover_physical_nic_macs_sync();
    seal_relay_token_with_nics(creds_path, &device_key_bytes, &nics, relay_token)
}

fn unseal_relay_token_if_available(creds_path: &Path, key_path: &Path) -> Option<String> {
    if !creds_path.is_file() || !key_path.is_file() {
        return None;
    }
    let device_key_bytes = read_device_key_bytes(key_path)?;
    let nics = discover_physical_nic_macs_sync();
    unseal_relay_token_with_nics(creds_path, &device_key_bytes, &nics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "aether-app-config-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn disable_os_input_defaults_false_and_roundtrips_true() {
        let legacy: DeskAppConfig =
            serde_json::from_str(r#"{"device_name":"Legacy-Input-Config"}"#)
                .expect("deserialize legacy config without disable_os_input");
        assert!(!legacy.disable_os_input);

        let cfg = DeskAppConfig {
            disable_os_input: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).expect("serialize disable_os_input config");
        let reloaded: DeskAppConfig =
            serde_json::from_str(&json).expect("deserialize disable_os_input config");
        assert!(reloaded.disable_os_input);
    }

    #[test]
    fn relay_token_is_loaded_but_never_reserialized() {
        let legacy_json = r#"{
            "device_name": "Workstation-Test",
            "relay_url": "https://relay.example.com/",
            "relay_token": "dummy-relay-token-for-unit-test"
        }"#;

        let cfg: DeskAppConfig =
            serde_json::from_str(legacy_json).expect("deserialize legacy config with relay_token");
        assert_eq!(cfg.relay_token, "dummy-relay-token-for-unit-test");
        assert_eq!(cfg.schema_version, CURRENT_CONFIG_SCHEMA_VERSION);

        let transport = cfg.build_transport_config(false);
        assert_eq!(
            transport.relay_auth_token.as_deref(),
            Some("dummy-relay-token-for-unit-test")
        );

        let dir = unique_temp_dir("skip-relay-token");
        let cfg_path = dir.join("app-config.json");
        cfg.save_to(&cfg_path).expect("save config to temp file");
        let persisted = std::fs::read_to_string(&cfg_path).expect("read persisted config");

        assert!(
            !persisted.contains("dummy-relay-token-for-unit-test"),
            "relay_token value must never be written to app-config.json"
        );
        assert!(
            !persisted.contains("\"relay_token\""),
            "relay_token key must be omitted from serialized app-config.json"
        );
        assert!(persisted.contains("\"schema_version\": 2"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v1_config_snapshot_loads_and_restores_cleanly() {
        let dir = unique_temp_dir("legacy-v1-restore");
        let cfg_path = dir.join("app-config.json");
        let backup_path = dir.join("app-config.v1.bak.json");

        // Legacy v1 snapshot: omits `schema_version` and `allow_relay_media`, includes plaintext `relay_token`.
        let legacy_v1_snapshot = r#"{
  "device_name": "Legacy-Workstation",
  "relay_url": "https://relay.example.com/",
  "relay_token": "dummy-legacy-v1-token",
  "allow_relay_fallback": true,
  "allowed_peers": [
    {
      "id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "label": "Controller-A"
    }
  ],
  "saved_hosts": [
    {
      "id": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
      "label": "Studio-Host",
      "direct_addr": "192.0.2.25:4433"
    }
  ],
  "target_fps": 120
}"#;

        std::fs::write(&cfg_path, legacy_v1_snapshot).expect("write v1 snapshot");
        std::fs::copy(&cfg_path, &backup_path).expect("create backup snapshot");

        // Step 1: Load legacy v1 config and verify automatic schema upgrade + backward compatibility.
        let loaded = DeskAppConfig::load_or_default(&cfg_path);
        assert_eq!(loaded.schema_version, CURRENT_CONFIG_SCHEMA_VERSION);
        assert_eq!(loaded.device_name, "Legacy-Workstation");
        assert_eq!(loaded.relay_url, "https://relay.example.com/");
        assert_eq!(loaded.relay_token, "dummy-legacy-v1-token");
        assert!(!loaded.allow_relay_media);
        assert_eq!(loaded.target_fps, 120);
        assert_eq!(loaded.allowed_peers.len(), 1);
        assert_eq!(loaded.saved_hosts.len(), 1);
        assert_eq!(loaded.saved_hosts[0].direct_addr, "192.0.2.25:4433");

        // Step 2: Persist upgraded v2 config and verify plaintext token is stripped while state is preserved.
        loaded.save_to(&cfg_path).expect("save migrated v2 config");
        let v2_raw = std::fs::read_to_string(&cfg_path).expect("read v2 config");
        assert!(v2_raw.contains("\"schema_version\": 2"));
        assert!(!v2_raw.contains("dummy-legacy-v1-token"));
        let reloaded_v2 = DeskAppConfig::load_or_default(&cfg_path);
        assert_eq!(reloaded_v2.schema_version, CURRENT_CONFIG_SCHEMA_VERSION);
        assert!(reloaded_v2.relay_token.is_empty());
        assert_eq!(reloaded_v2.allowed_peers, loaded.allowed_peers);
        assert_eq!(reloaded_v2.saved_hosts, loaded.saved_hosts);

        // Step 3: Restore from backup snapshot and verify full reversible recovery.
        std::fs::copy(&backup_path, &cfg_path).expect("restore v1 backup snapshot");
        let restored = DeskAppConfig::load_or_default(&cfg_path);
        assert_eq!(restored.device_name, "Legacy-Workstation");
        assert_eq!(restored.relay_token, "dummy-legacy-v1-token");
        assert_eq!(restored.allowed_peers, loaded.allowed_peers);
        assert_eq!(restored.saved_hosts, loaded.saved_hosts);
        assert_eq!(restored.target_fps, 120);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_relays_preserve_priority_order_and_token_inheritance() {
        let mut cfg = DeskAppConfig {
            relay_url: "https://primary.example.com/".to_string(),
            backup_relay_urls: vec![
                "https://backup1.example.com/".to_string(),
                "https://primary.example.com/".to_string(), // duplicate ignored
                "https://backup2.example.com/".to_string(),
            ],
            relay_token: "shared-tok".to_string(),
            ..Default::default()
        };

        let transport = cfg.build_transport_config(false);
        let servers = transport.effective_relay_servers();
        assert_eq!(servers.len(), 3);
        assert_eq!(servers[0].url, "https://primary.example.com/");
        assert_eq!(servers[1].url, "https://backup1.example.com/");
        assert_eq!(servers[2].url, "https://backup2.example.com/");
        assert_eq!(servers[0].auth_token.as_deref(), Some("shared-tok"));
        assert_eq!(servers[1].auth_token.as_deref(), Some("shared-tok"));

        // Per-relay comma-separated tokens align by priority index.
        cfg.relay_token = "tok-primary,tok-backup1".to_string();
        let transport2 = cfg.build_transport_config(false);
        let servers2 = transport2.effective_relay_servers();
        assert_eq!(servers2[0].auth_token.as_deref(), Some("tok-primary"));
        assert_eq!(servers2[1].auth_token.as_deref(), Some("tok-backup1"));
        assert_eq!(servers2[2].auth_token, None);
    }

    #[test]
    fn backup_draft_roundtrip_preserves_slots_until_pairing() {
        let mut cfg = DeskAppConfig {
            relay_url: "https://a.example".into(),
            ..Default::default()
        };
        let draft = "https://b.example,https://b.example/,,https://c.example";
        cfg.set_backup_relay_draft(draft);
        let mut saved: DeskAppConfig =
            serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(saved.backup_relay_urls.join(", "), draft);
        saved.relay_token = "a,b,alias,empty,c".into();
        let servers = saved
            .build_transport_config(false)
            .effective_relay_servers();
        assert_eq!(servers.len(), 3);
        assert_eq!(servers[1].auth_token.as_deref(), Some("b"));
        assert_eq!(servers[2].url, "https://c.example");
        assert_eq!(servers[2].auth_token.as_deref(), Some("c"));
        saved.set_backup_relay_draft("  ");
        assert!(saved.backup_relay_urls.is_empty());
    }

    #[test]
    fn relay_invitation_preserves_existing_group_and_environment_boundary() {
        let invite = crate::audit::PairInvite {
            relay_url: "https://one.example".into(),
            backup_relays: vec!["https://two.example/".into()],
            relay_token: "\r\nsecond".into(),
            ..Default::default()
        };
        for mut cfg in [
            DeskAppConfig {
                relay_url: "https://local.example".into(),
                ..Default::default()
            },
            DeskAppConfig {
                backup_relay_urls: vec!["https://local.example".into()],
                ..Default::default()
            },
            DeskAppConfig {
                relay_token: "preset".into(),
                ..Default::default()
            },
        ] {
            let before = (cfg.all_relay_urls(), cfg.relay_token.clone());
            assert!(!cfg.adopt_invite_group(&invite, false));
            assert_eq!((cfg.all_relay_urls(), cfg.relay_token), before);
        }
        let mut cfg = DeskAppConfig::default();
        assert!(!cfg.adopt_invite_group(&invite, true));
        assert!(cfg.all_relay_urls().is_empty());
        assert!(cfg.adopt_invite_group(&invite, false));
        let servers = cfg.build_transport_config(false).effective_relay_servers();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].auth_token, None);
        assert_eq!(servers[1].auth_token.as_deref(), Some("second"));
        let saved = serde_json::to_string(&cfg).unwrap();
        let reloaded: DeskAppConfig = serde_json::from_str(&saved).unwrap();
        assert!(reloaded.relay_credentials(Some("later".into())).is_empty());
        assert_eq!(reloaded.all_relay_urls(), cfg.all_relay_urls());
    }

    #[test]
    fn sealed_relay_creds_survive_upgrades_and_bind_to_device_key_and_nics() {
        let dir = unique_temp_dir("sealed-relay-creds");
        let cfg_path = dir.join("app-config.json");
        let key_path = dir.join("device.key");
        let creds_path = dir.join("relay-creds.sealed");

        let _key = DeskAppConfig::load_or_create_device_key(&key_path).expect("create device.key");
        let cfg = DeskAppConfig {
            device_name: "Seamless-Mac".to_string(),
            relay_url: "https://relay.example.com/".to_string(),
            relay_token: "super-secret-relay-token-061".to_string(),
            auto_start_host: true,
            ..Default::default()
        };
        cfg.save_to(&cfg_path).expect("save config + sealed creds");

        // Plaintext token must never appear in app-config.json OR relay-creds.sealed.
        let raw_cfg = std::fs::read_to_string(&cfg_path).expect("read app-config.json");
        assert!(!raw_cfg.contains("super-secret-relay-token-061"));
        let raw_sealed = std::fs::read_to_string(&creds_path).expect("read relay-creds.sealed");
        assert!(!raw_sealed.contains("super-secret-relay-token-061"));

        // Reloading simulates an upgrade/restart: token + auto_start_host + tunnel caps all survive.
        let reloaded = DeskAppConfig::load_or_default(&cfg_path);
        assert_eq!(reloaded.relay_token, "super-secret-relay-token-061");
        assert!(reloaded.auto_start_host);
        assert!(reloaded.tunnel_capabilities.allow_remote_terminal);

        // Explicitly clearing relay_token removes the sealed file.
        let mut cleared = reloaded;
        cleared.relay_token.clear();
        cleared.save_to(&cfg_path).expect("save cleared token");
        assert!(!creds_path.exists());

        // Deterministic NIC binding unit check: matching NIC unlocks; foreign NIC or key fails closed.
        let key_a = [0x11u8; 32];
        let key_b = [0x22u8; 32];
        let nics_a = vec![
            "AA:BB:CC:DD:EE:01".to_string(),
            "AA:BB:CC:DD:EE:02".to_string(),
        ];
        seal_relay_token_with_nics(&creds_path, &key_a, &nics_a, "nic-bound-token")
            .expect("seal with two NICs");
        // Switching from Wi-Fi (01) to Ethernet (02) still unlocks seamlessly.
        assert_eq!(
            unseal_relay_token_with_nics(&creds_path, &key_a, &["AA:BB:CC:DD:EE:02".to_string()])
                .as_deref(),
            Some("nic-bound-token")
        );
        // Foreign NIC on another machine fails closed even with key_a.
        assert!(unseal_relay_token_with_nics(
            &creds_path,
            &key_a,
            &["FF:EE:DD:CC:BB:99".to_string()]
        )
        .is_none());
        // Different device.key fails closed even with matching NIC.
        assert!(unseal_relay_token_with_nics(&creds_path, &key_b, &nics_a).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_config_recovers_from_atomic_backup() {
        let dir = unique_temp_dir("atomic-bak-recovery");
        let cfg_path = dir.join("app-config.json");
        let mut cfg = DeskAppConfig {
            device_name: "Durable-Host".to_string(),
            auto_start_host: true,
            ..Default::default()
        };
        assert!(cfg.add_allowed_peer(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "Windows-CLI"
        ));
        cfg.save_to(&cfg_path).expect("initial save");
        cfg.save_to(&cfg_path).expect("second save creates .bak");

        // Simulate abrupt truncation mid-upgrade.
        std::fs::write(&cfg_path, "{ truncated").expect("corrupt primary");
        let recovered = DeskAppConfig::load_or_default(&cfg_path);
        assert_eq!(recovered.device_name, "Durable-Host");
        assert!(recovered.auto_start_host);
        assert_eq!(recovered.allowed_peers.len(), 1);
        assert_eq!(recovered.allowed_peers[0].label, "Windows-CLI");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_address_book_write_cannot_restore_a_revoked_peer() {
        let dir = unique_temp_dir("stale-address-book");
        let path = dir.join("app-config.json");
        let mut cfg = DeskAppConfig::default();
        cfg.add_allowed_peer("old", "old");
        cfg.save_settings_only(&path).unwrap();
        let mut stale = cfg.clone();
        stale.upsert_saved_host("other", "other", "");
        cfg.remove_allowed_peer("old");
        cfg.save_settings_only(&path).unwrap();
        assert!(stale.save_without_pairing_changes(&path).is_err());
        assert!(DeskAppConfig::load_or_default(&path)
            .allowed_peers
            .is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unpair_by_id_wins_over_another_devices_label() {
        let mut cfg = DeskAppConfig::default();
        cfg.add_allowed_peer("one", "duplicate");
        cfg.add_allowed_peer("two", "duplicate");
        cfg.add_allowed_peer("three", "one");
        assert!(!cfg.remove_allowed_peer("duplicate"));
        assert!(cfg.remove_allowed_peer("one"));
        assert_eq!(cfg.active_allowed_peer_ids(), vec!["two", "three"]);
    }

    #[test]
    fn legacy_expiry_and_nic_binding() {
        assert_eq!(
            normalize_nic_mac("aa-bb-cc-dd-ee-ff").unwrap(),
            "AA:BB:CC:DD:EE:FF"
        );

        let mut cfg = DeskAppConfig::default();
        assert!(cfg.add_allowed_peer("peer-perm", "Perm"));
        assert!(cfg.set_peer_bound_nic("peer-perm", Some("aa:bb:cc:dd:ee:01".into())));
        assert!(cfg.add_allowed_peer("peer-temp", "Temp"));
        cfg.allowed_peers[1].expires_at_unix = Some(2_000);
        assert_eq!(
            cfg.allowed_peers[0].bound_nic_mac.as_deref(),
            Some("AA:BB:CC:DD:EE:01")
        );
        assert_eq!(
            cfg.active_allowed_peer_ids_at(1_500),
            vec!["peer-perm".to_string(), "peer-temp".to_string()]
        );
        assert!(cfg.is_peer_active_at("peer-temp", 1_999));
        assert!(!cfg.is_peer_active_at("peer-temp", 2_000));
        assert_eq!(
            cfg.active_allowed_peer_ids_at(2_000),
            vec!["peer-perm".to_string()]
        );
    }

    #[test]
    fn duplicate_and_padded_peer_ids_match_peer_acl_fail_closed_lookup() {
        let id = "a".repeat(64);
        let mut cfg = DeskAppConfig::default();
        // Leading/trailing whitespace and uppercase still resolve to the same identity.
        cfg.allowed_peers.push(PeerEntry {
            id: format!("  {}  ", id.to_uppercase()),
            label: "padded".into(),
            permissions: PeerPermissions::paired(),
            expires_at_unix: None,
            bound_nic_mac: None,
            granted_at_unix: None,
            extra_fields: Default::default(),
            permissions_extra_fields: Default::default(),
        });
        let acl = crate::peer_acl::PeerAcl::from_entries(&cfg.allowed_peers);
        assert_eq!(cfg.permissions_for_peer(&id), PeerPermissions::paired());
        assert_eq!(cfg.permissions_for_peer(&id), acl.resolve(&id, 1).unwrap());
        assert!(cfg.is_peer_active_at(&id, 1));
        assert_eq!(cfg.active_allowed_peer_ids_at(1), vec![id.clone()]);

        // Duplicate identity: both sides fail closed (no capability, not active, no allowlist).
        let make = |raw_id: String, permissions| PeerEntry {
            id: raw_id,
            label: "dup".into(),
            permissions,
            expires_at_unix: None,
            bound_nic_mac: None,
            granted_at_unix: None,
            extra_fields: Default::default(),
            permissions_extra_fields: Default::default(),
        };
        let wide = make(id.clone(), PeerPermissions::paired());
        let narrow = make(
            format!(" {} ", id.to_uppercase()),
            pairing_default_permissions(),
        );
        cfg.allowed_peers = vec![narrow, wide];
        let acl = crate::peer_acl::PeerAcl::from_entries(&cfg.allowed_peers);
        assert_eq!(cfg.permissions_for_peer(&id), deny_all_permissions());
        assert_eq!(
            cfg.effective_permissions_for_peer_at(&id, 1),
            deny_all_permissions()
        );
        assert!(!cfg.has_peer_capability_at(&id, PeerCapability::DesktopView, 1));
        assert!(!cfg.is_peer_active_at(&id, 1));
        assert!(cfg.active_allowed_peer_ids_at(1).is_empty());
        assert!(acl.resolve(&id, 1).is_err());
        assert_eq!(acl.effective_permissions(&id, 1), deny_all_permissions());
    }

    #[test]
    fn fresh_pairing_defaults_to_minimal_scope_without_agent_hub_or_io() {
        let mut cfg = DeskAppConfig::default();
        let id = aether_transport::SecretKey::generate().public().to_string();
        assert!(cfg.add_allowed_peer(&id, "viewer"));
        assert_eq!(
            cfg.allowed_peers[0].permissions,
            pairing_default_permissions()
        );
        let confirmed = cfg.confirm_pairing(&id, "").unwrap().permissions;
        assert_eq!(confirmed, pairing_default_permissions());
        assert!(confirmed.desktop_view);
        for capability in PeerCapability::ALL {
            if capability != PeerCapability::DesktopView {
                assert!(
                    !has_capability(&confirmed, capability),
                    "fresh pairing must not grant {}",
                    capability.field_name()
                );
            }
        }
        // Per-capability read fails closed for unknown peers.
        let unknown = aether_transport::SecretKey::generate().public().to_string();
        assert!(!cfg.has_peer_capability_at(&unknown, PeerCapability::DesktopView, 0));
        assert_eq!(
            cfg.effective_permissions_for_peer_at(&unknown, 0),
            deny_all_permissions()
        );
    }

    #[test]
    fn missing_permission_fields_and_missing_block_fail_closed() {
        let missing_block: PeerEntry =
            serde_json::from_str(r#"{"id":"peer-a","label":"Legacy"}"#).unwrap();
        assert_eq!(missing_block.permissions, deny_all_permissions());
        let missing_fields: PeerEntry = serde_json::from_str(
            r#"{"id":"peer-b","label":"Partial","permissions":{"desktop_view":true}}"#,
        )
        .unwrap();
        assert!(missing_fields.permissions.desktop_view);
        for capability in PeerCapability::ALL {
            if capability != PeerCapability::DesktopView {
                assert!(
                    !has_capability(&missing_fields.permissions, capability),
                    "missing field {} must default false",
                    capability.field_name()
                );
            }
        }
        // Explicit null permissions fail closed (entry rejected).
        assert!(serde_json::from_str::<PeerEntry>(
            r#"{"id":"peer-c","label":"Null","permissions":null}"#
        )
        .is_err());
    }

    #[test]
    fn legacy_restricted_record_is_not_upgraded_by_reload_or_confirmation() {
        let legacy: DeskAppConfig = serde_json::from_str(
            r#"{
                "allowed_peers": [{
                    "id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "label": "Old",
                    "permissions": {
                        "desktop_view": true,
                        "input_control": false,
                        "clipboard": false,
                        "audio": false,
                        "file_transfer": false,
                        "port_forward": false,
                        "remote_terminal": false,
                        "privacy_screen": false,
                        "power_control": true
                    }
                }]
            }"#,
        )
        .unwrap();
        let peer = &legacy.allowed_peers[0];
        assert!(peer.permissions.desktop_view);
        assert!(peer.permissions.power_control);
        assert!(!peer.permissions.agent_hub);
        assert!(!peer.permissions.audit_read);
        let mut cfg = legacy;
        let id = cfg.allowed_peers[0].id.clone();
        // Re-confirming replaces with the minimal default, never upgrading to full.
        cfg.confirm_pairing(&id, "").unwrap();
        assert_eq!(cfg.permissions_for_peer(&id), pairing_default_permissions());
        assert!(!cfg.permissions_for_peer(&id).power_control);
    }

    #[test]
    fn expired_record_denies_every_capability_at_boundary() {
        let mut cfg = DeskAppConfig::default();
        let id = aether_transport::SecretKey::generate().public().to_string();
        assert!(cfg.add_allowed_peer_with_permissions(&id, "temp", PeerPermissions::paired()));
        cfg.allowed_peers[0].expires_at_unix = Some(1_000);
        assert_eq!(
            cfg.effective_permissions_for_peer_at(&id, 999),
            PeerPermissions::paired()
        );
        assert_eq!(
            cfg.effective_permissions_for_peer_at(&id, 1_000),
            deny_all_permissions()
        );
        for capability in PeerCapability::ALL {
            assert!(!cfg.has_peer_capability_at(&id, capability, 1_000));
        }
        assert!(cfg.active_allowed_peer_ids_at(1_000).is_empty());
        assert!(!cfg.is_peer_active_at(&id, 1_000));
    }

    #[test]
    fn zero_capability_record_is_not_connectable() {
        let mut cfg = DeskAppConfig::default();
        let id = aether_transport::SecretKey::generate().public().to_string();
        assert!(cfg.add_allowed_peer_with_permissions(&id, "none", deny_all_permissions()));
        assert!(cfg.active_allowed_peer_ids_at(0).is_empty());
        assert!(!cfg.is_peer_active_at(&id, 0));
        assert_eq!(
            cfg.effective_permissions_for_peer_at(&id, 0),
            deny_all_permissions()
        );
    }

    #[test]
    fn viewer_overrides_only_narrow_stored_host_grant() {
        let mut cfg = DeskAppConfig::default();
        let id = aether_transport::SecretKey::generate().public().to_string();
        let mut scope = PeerPermissions::paired();
        scope.agent_hub = false;
        assert!(cfg.add_allowed_peer_with_permissions(&id, "peer", scope));
        cfg.upsert_saved_host(&id, "peer", "");
        cfg.update_host_overrides(&id, |ov| {
            ov.view_only = Some(true);
            ov.enable_audio = Some(false);
            ov.enable_clipboard_sync = Some(false);
            ov.privacy_screen = Some(false);
        });
        let effective = cfg.effective_permissions_for_peer_at(&id, 0);
        assert!(!effective.input_control);
        assert!(!effective.audio);
        assert!(!effective.clipboard);
        assert!(!effective.privacy_screen);
        assert!(!effective.agent_hub);
        assert!(effective.desktop_view);
        // Stored grant itself is untouched (override lives on Viewer side).
        assert_eq!(cfg.permissions_for_peer(&id), scope);

        // A viewer override trying to enable audio cannot widen a Host-denied audio.
        let mut host_no_audio = PeerPermissions::paired();
        host_no_audio.audio = false;
        cfg.allowed_peers[0].permissions = host_no_audio;
        cfg.update_host_overrides(&id, |ov| {
            ov.enable_audio = Some(true);
            ov.view_only = Some(false);
        });
        assert!(!cfg.effective_permissions_for_peer_at(&id, 0).audio);
    }

    #[test]
    fn duplicate_saved_hosts_intersect_viewer_overrides() {
        let mut cfg = DeskAppConfig::default();
        let id = aether_transport::SecretKey::generate().public().to_string();
        assert!(cfg.add_allowed_peer_with_permissions(&id, "peer", PeerPermissions::paired()));
        let host = |id: &str, overrides: PerHostViewerOverrides| SavedHost {
            id: id.to_string(),
            label: "peer".to_string(),
            direct_addr: String::new(),
            mac_address: String::new(),
            last_connected_at: None,
            last_os: String::new(),
            viewer_overrides: overrides,
            agent_discovery_enabled: true,
            extra_fields: ExtraConfigFields::new(),
        };
        cfg.saved_hosts.push(host(
            &id,
            PerHostViewerOverrides {
                view_only: Some(true),
                ..Default::default()
            },
        ));
        cfg.saved_hosts.push(host(
            &id.to_uppercase(),
            PerHostViewerOverrides {
                enable_audio: Some(false),
                ..Default::default()
            },
        ));
        let effective = cfg.effective_permissions_for_peer_at(&id, 0);
        assert!(!effective.input_control);
        assert!(!effective.audio);
        assert!(effective.desktop_view);
        assert!(effective.clipboard);
        // Ordering does not matter: every matching record's narrowing applies.
        cfg.saved_hosts.reverse();
        let reversed = cfg.effective_permissions_for_peer_at(&id, 0);
        assert_eq!(reversed, effective);
    }

    #[test]
    fn known_permission_and_field_tables_match_serialized_schemas() {
        let serialized_permissions: BTreeSet<String> =
            serde_json::to_value(PeerPermissions::default())
                .expect("serialize default permissions")
                .as_object()
                .expect("permissions object")
                .keys()
                .cloned()
                .collect();
        let expected_permissions: BTreeSet<String> = PEER_PERMISSION_KEYS
            .iter()
            .map(|key| (*key).to_string())
            .collect();
        assert_eq!(serialized_permissions, expected_permissions);

        fn assert_known_table<T: Serialize>(value: &T, known: &[&str]) {
            let serialized = serde_json::to_value(value).expect("serialize known-field probe");
            let object = serialized.as_object().expect("JSON object");
            let missing: Vec<&String> = object
                .keys()
                .filter(|key| !known.contains(&key.as_str()))
                .collect();
            assert!(
                missing.is_empty(),
                "known-field table is missing serialized keys: {missing:?}"
            );
        }

        assert_known_table(&DeskAppConfig::default(), TOP_LEVEL_KNOWN_FIELDS);
        assert_known_table(
            &PerHostViewerOverrides::default(),
            PER_HOST_OVERRIDE_KNOWN_FIELDS,
        );
        assert_known_table(
            &PrivacyScreensaverSettings::default(),
            PRIVACY_SCREENSAVER_KNOWN_FIELDS,
        );
        assert_known_table(&AgentHubConfig::default(), AGENT_HUB_KNOWN_FIELDS);
        assert_known_table(&SavedForwardTemplate::default(), SAVED_FORWARD_KNOWN_FIELDS);
        assert_known_table(
            &SavedHost {
                id: "host".to_string(),
                label: "Host".to_string(),
                direct_addr: String::new(),
                mac_address: String::new(),
                last_connected_at: Some(1),
                last_os: String::new(),
                viewer_overrides: PerHostViewerOverrides::default(),
                agent_discovery_enabled: true,
                extra_fields: ExtraConfigFields::new(),
            },
            SAVED_HOST_KNOWN_FIELDS,
        );
        assert_known_table(
            &PeerEntry {
                id: "peer".to_string(),
                label: "Peer".to_string(),
                permissions: PeerPermissions::default(),
                expires_at_unix: Some(1),
                bound_nic_mac: Some("AA:BB:CC:DD:EE:FF".to_string()),
                granted_at_unix: Some(1),
                extra_fields: ExtraConfigFields::new(),
                permissions_extra_fields: ExtraConfigFields::new(),
            },
            PEER_ENTRY_KNOWN_FIELDS,
        );
    }
}
