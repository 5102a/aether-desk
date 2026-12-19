//! Framework-agnostic desktop runtime crate for AetherDesk.
//!
//! Shared identically by the legacy `egui` desktop shell (`apps/aether-desk`),
//! the new Tauri v2 + HeroUI v3 desktop shell (`apps/desktop-tauri`), and headless tooling.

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
