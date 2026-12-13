//! Shared persistent application & daemon configuration (`app-config.json` + `device.key`)
//! used identically by `AetherDesk` (Desktop GUI), `aether-host` (Headless Core Daemon),
//! and `aether-viewer` (Full CLI).

use std::path::{Path, PathBuf};

use aether_protocol::control::{PrivacyScreenFit, SessionPreference};
use aether_protocol::input::ModifierMapMode;
use aether_protocol::media::QualityPreset;
use aether_protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use aether_transport::identity::load_or_generate_secret_key;
use aether_transport::session::{parse_relay_url_list, TransportConfig};
use aether_transport::SecretKey;
use serde::{Deserialize, Serialize};

use crate::config::{HostConfig, ViewerConfig};
use crate::CoreError;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerEntry {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub permissions: PeerPermissions,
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
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PerHostViewerOverrides {
    pub quality_preset: Option<QualityPreset>,
    pub target_fps: Option<u32>,
    pub display_scale_mode: Option<String>,
    pub enable_audio: Option<bool>,
    pub enable_clipboard_sync: Option<bool>,
    pub privacy_screen: Option<bool>,
    pub view_only: Option<bool>,
}

impl PerHostViewerOverrides {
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
        }
    }
}

/// Persistent Host-side privacy curtain & custom screensaver configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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

    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => {
                let mut cfg = serde_json::from_str::<Self>(&raw).unwrap_or_default();
                if cfg.schema_version < CURRENT_CONFIG_SCHEMA_VERSION {
                    cfg.schema_version = CURRENT_CONFIG_SCHEMA_VERSION;
                }
                cfg
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| CoreError::Tunnel(format!("serialize config failed: {e}")))?;
        std::fs::write(path, body)?;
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
            transport.allowed_peer_ids = self
                .allowed_peers
                .iter()
                .map(|p| p.id.trim().to_string())
                .filter(|id| !id.is_empty())
                .collect();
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

    pub fn add_allowed_peer(&mut self, id: &str, label: &str) -> bool {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return false;
        }
        let clean_label = if label.trim().is_empty() {
            short_id(clean_id)
        } else {
            label.trim().to_string()
        };
        if let Some(existing) = self
            .allowed_peers
            .iter_mut()
            .find(|p| p.id.eq_ignore_ascii_case(clean_id))
        {
            existing.label = clean_label;
            return true;
        }
        self.allowed_peers.push(PeerEntry {
            id: clean_id.to_string(),
            label: clean_label,
            permissions: PeerPermissions::default(),
        });
        true
    }

    pub fn permissions_for_peer(&self, peer_id: &str) -> PeerPermissions {
        self.allowed_peers
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(peer_id.trim()))
            .map(|p| p.permissions)
            .unwrap_or_default()
    }

    pub fn remove_allowed_peer(&mut self, id_or_label: &str) -> bool {
        let needle = id_or_label.trim();
        let before = self.allowed_peers.len();
        self.allowed_peers.retain(|p| {
            !p.id.eq_ignore_ascii_case(needle) && !p.label.eq_ignore_ascii_case(needle)
        });
        self.allowed_peers.len() != before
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
}
