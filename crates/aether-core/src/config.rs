use aether_protocol::control::SessionPreference;
use aether_protocol::input::ModifierMapMode;
use aether_protocol::media::QualityPreset;
use aether_protocol::tunnel::TunnelCapabilities;
use aether_transport::session::TransportConfig;
use serde::{Deserialize, Serialize};

/// Persistent Host daemon configuration (stored locally, never committed with secrets).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub device_name: String,
    pub transport: TransportConfig,
    /// Prevent macOS / Windows display or system sleep while Host daemon is active.
    pub prevent_sleep: bool,
    /// Create a virtual display matching the viewer's resolution when clamshell/headless.
    pub enable_virtual_display: bool,
    /// Zero-trust policy controlling non-GUI tunnel capabilities (port forward, exec, PTY, files).
    #[serde(default)]
    pub tunnel_capabilities: TunnelCapabilities,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            device_name: "aether-host".to_string(),
            transport: TransportConfig::default(),
            prevent_sleep: true,
            enable_virtual_display: true,
            tunnel_capabilities: TunnelCapabilities::default(),
        }
    }
}

/// Persistent Viewer application configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewerConfig {
    pub device_name: String,
    pub transport: TransportConfig,
    pub default_preference: SessionPreference,
}

impl Default for ViewerConfig {
    fn default() -> Self {
        Self {
            device_name: "aether-viewer".to_string(),
            transport: TransportConfig::default(),
            default_preference: SessionPreference {
                quality_preset: QualityPreset::CodingSharp,
                target_fps: 60,
                prefer_444: true,
                match_viewer_resolution: true,
                modifier_map: ModifierMapMode::OfficeProductivity,
                invert_scroll: true,
                enable_clipboard_sync: true,
                enable_audio: false,
            },
        }
    }
}
