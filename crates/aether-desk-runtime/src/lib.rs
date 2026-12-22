//! Framework-agnostic desktop runtime crate for AetherDesk.
//!
//! Shared by the Tauri desktop shell (`apps/desktop-tauri`) and headless tooling.

pub mod autostart;
pub mod backend;
pub mod diagnostics;
pub mod events;
pub mod reconnect;
pub mod tunnel_backend;

pub use aether_core::app_config::{short_id, DeskAppConfig as AppConfig, PeerEntry};
pub use events::{
    HostStatus, RuntimeEvent, RuntimeEventSender, RuntimeEventSink, ViewerLiveTelemetry,
    ViewerSessionInfo,
};

#[cfg(test)]
mod desktop_settings_tests {
    use super::AppConfig;

    #[test]
    fn saved_hosts_and_allowed_peers_survive_ui_migration() {
        let mut cfg = AppConfig::default();
        let peer = "01".repeat(32);
        let host = "02".repeat(32);
        assert!(cfg.add_allowed_peer(&peer, "Laptop"));
        cfg.upsert_saved_host(&host, "Workstation", "192.0.2.10:4433");
        let json = serde_json::to_string(&cfg).unwrap();
        let restored: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.allowed_peers.len(), 1);
        assert_eq!(restored.saved_hosts.len(), 1);
        assert_eq!(restored.saved_hosts[0].direct_addr, "192.0.2.10:4433");
        assert!(!restored.auto_start_host);
    }
}
