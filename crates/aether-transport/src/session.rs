use aether_protocol::control::PathMode;
use aether_protocol::media::VideoDeliveryMode;
use serde::{Deserialize, Serialize};

use crate::fec::FecPolicy;
use crate::TransportError;

/// Transport configuration shared by Host, Desktop Viewer, and Mobile FFI SDK.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransportConfig {
    /// Custom private `iroh-relay` HTTPS endpoints (preferred for low-latency domestic/self-hosted relays).
    pub relay_urls: Vec<String>,
    /// Optional shared bearer token for authenticating against a private `iroh-relay` (`access.shared_token`).
    pub relay_auth_token: Option<String>,
    /// Allow fallback to relay when direct UDP hole-punching is blocked by strict NAT.
    pub allow_relay_fallback: bool,
    /// When `relay_urls` is empty and `allow_relay_fallback` is true, allow connecting to default n0 relays.
    pub use_default_public_relays: bool,
    /// Ed25519 EndpointId allowlist (empty on viewer; strictly enforced on host).
    pub allowed_peer_ids: Vec<String>,
    /// Adaptive FEC policy for video frames carried on P2P QUIC datagrams.
    pub fec: FecPolicy,
    /// Sender-side stale frame budget (in ms) before dropping/cancelling obsolete video frames.
    pub max_frame_age_ms: u64,
    /// Bind only to `127.0.0.1:0` (useful for local loopback integration tests and dev smoke checks).
    pub bind_loopback_only: bool,
    /// Whether to honor `HTTP_PROXY` / `HTTPS_PROXY` environment variables for relay connections.
    /// Defaults to `false` so local proxy/TUN tools (Clash, corporate proxies) never silently hijack
    /// the direct `iroh-relay` WebSocket or NAT traversal path.
    #[serde(default)]
    pub respect_env_proxy: bool,
    /// When `true`, only advertise legacy `ALPN_AETHER_V1` (omitting `ALPN_AETHER_V2`), useful
    /// for cross-version interoperability tests simulating pre-v2 Hosts.
    #[serde(default)]
    pub legacy_v1_alpn_only: bool,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            relay_urls: Vec::new(),
            relay_auth_token: None,
            allow_relay_fallback: true,
            use_default_public_relays: true,
            allowed_peer_ids: Vec::new(),
            fec: FecPolicy::adaptive_low_overhead(),
            max_frame_age_ms: 25,
            bind_loopback_only: false,
            respect_env_proxy: false,
            legacy_v1_alpn_only: false,
        }
    }
}

impl TransportConfig {
    /// Offline loopback-only configuration (no public relay / DNS discovery) for tests and local dev.
    pub fn loopback() -> Self {
        Self {
            relay_urls: Vec::new(),
            relay_auth_token: None,
            allow_relay_fallback: false,
            use_default_public_relays: false,
            allowed_peer_ids: Vec::new(),
            fec: FecPolicy::adaptive_low_overhead(),
            max_frame_age_ms: 25,
            bind_loopback_only: true,
            respect_env_proxy: false,
            legacy_v1_alpn_only: false,
        }
    }
}

/// Live transport path diagnostics exposed to UI HUD and adaptive bitrate controller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinkMetrics {
    pub path_mode: PathMode,
    pub delivery_mode: VideoDeliveryMode,
    pub rtt_ms: f32,
    pub packet_loss_pct: f32,
    pub max_datagram_bytes: usize,
}

/// Select the Route A2 video transport mode for a given live network path.
pub const fn delivery_mode_for_path(path_mode: PathMode) -> VideoDeliveryMode {
    match path_mode {
        PathMode::DirectP2p => VideoDeliveryMode::P2pDatagramFec,
        PathMode::RelayFallback => VideoDeliveryMode::RelayCancellableStream,
    }
}

/// Validate peer authorization before accepting a host control session.
pub fn verify_peer_allowed(config: &TransportConfig, peer_id: &str) -> Result<(), TransportError> {
    if config.allowed_peer_ids.is_empty() {
        return Err(TransportError::UnauthorizedPeer(
            "host allowlist is empty; explicit peer Ed25519 EndpointId required".to_string(),
        ));
    }
    if config
        .allowed_peer_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(peer_id.trim()))
    {
        Ok(())
    } else {
        Err(TransportError::UnauthorizedPeer(peer_id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_allowlist_always_rejects() {
        let cfg = TransportConfig::default();
        assert!(matches!(
            verify_peer_allowed(&cfg, "abcdef"),
            Err(TransportError::UnauthorizedPeer(_))
        ));
    }

    #[test]
    fn allowlist_matches_case_insensitively_and_blocks_unknown() {
        let mut cfg = TransportConfig::default();
        cfg.allowed_peer_ids.push("AbCdEf1234".to_string());
        assert!(verify_peer_allowed(&cfg, "abcdef1234").is_ok());
        assert!(verify_peer_allowed(&cfg, "other-peer").is_err());
    }
}
