//! Shared orchestration core used by Desktop Host, Desktop Viewer, and Mobile FFI SDK.

pub mod agent_hub;
pub mod app_config;
#[cfg(all(
    feature = "desktop-io",
    not(any(target_os = "android", target_os = "ios"))
))]
pub mod audio_out;
pub mod audit;
pub mod bulk_tcp;
#[cfg(feature = "desktop-io")]
pub mod clipboard;
pub mod config;
pub mod daemon_ipc;
pub mod desktop_registry;
pub mod desktop_session;
pub mod mux;
pub mod negotiation;
pub mod operation_ledger;
pub mod peer_acl;
pub mod power;
pub mod route_recovery;
#[cfg(feature = "host-platform")]
pub mod service_install;
pub mod session;
pub mod socks5;
pub mod tunnel;
#[cfg(feature = "updater")]
pub mod updater;
pub mod version;
pub mod viewer_slots;

pub use aether_media as media;
pub use aether_platform as platform;
pub use aether_protocol as protocol;
pub use aether_transport as transport;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("transport error: {0}")]
    Transport(#[from] aether_transport::TransportError),
    #[error("protocol error: {0}")]
    Protocol(#[from] aether_protocol::wire::ProtocolError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported protocol version: expected {expected}, got {actual}")]
    UnsupportedProtocolVersion { expected: u16, actual: u16 },
    #[error(
        "incompatible protocol version range: host supports v{host_min}..=v{host_max}, peer supports v{peer_min}..=v{peer_max}"
    )]
    IncompatibleProtocolRange {
        host_min: u16,
        host_max: u16,
        peer_min: u16,
        peer_max: u16,
    },
    #[error("incompatible media capabilities: {0}")]
    IncompatibleCapabilities(String),
    #[error("session rejected by host: {0}")]
    Rejected(String),
    #[error("handshake failed: {0}")]
    Handshake(String),
    #[error("tunnel permission denied: {0}")]
    PermissionDenied(String),
    #[error("tunnel error: {0}")]
    Tunnel(String),
}
