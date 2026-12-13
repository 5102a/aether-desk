use aether_protocol::control::PathMode;
use aether_protocol::media::VideoDeliveryMode;
use serde::{Deserialize, Serialize};

use crate::fec::FecPolicy;
use crate::TransportError;

/// Individual private `iroh-relay` server entry with optional per-relay auth token.
///
/// Entries in [`TransportConfig::relay_servers`] are strictly ordered by priority:
/// index `0` is the highest-priority primary relay (e.g. GCP SG), index `1+` are backups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayServerConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
}

impl RelayServerConfig {
    pub fn new(url: impl Into<String>, auth_token: Option<String>) -> Self {
        let token = auth_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        Self {
            url: url.into().trim().to_string(),
            auth_token: token,
        }
    }
}

/// Tuning knobs for priority relay failover and automatic failback when >= 2 relays are configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayFailoverPolicy {
    /// Interval between background health checks (ms). Default: 5000 ms.
    #[serde(default = "default_relay_probe_interval_ms")]
    pub probe_interval_ms: u64,
    /// Per-probe TCP/HTTP reachability timeout (ms). Default: 2500 ms.
    #[serde(default = "default_relay_probe_timeout_ms")]
    pub probe_timeout_ms: u64,
    /// Consecutive failures on active relay before failing over to a backup. Default: 2.
    #[serde(default = "default_relay_failover_threshold")]
    pub failover_threshold: u8,
    /// Consecutive healthy probes on a higher-priority relay before failing back. Default: 2.
    #[serde(default = "default_relay_failback_threshold")]
    pub failback_threshold: u8,
    /// Minimum cooldown between relay switches to prevent flapping (ms). Default: 15000 ms.
    #[serde(default = "default_relay_switch_cooldown_ms")]
    pub min_switch_cooldown_ms: u64,
    /// Make-before-break overlap window keeping old & new relays open together (ms). Default: 8000 ms.
    #[serde(default = "default_relay_handover_grace_ms")]
    pub handover_grace_ms: u64,
}

const fn default_relay_probe_interval_ms() -> u64 {
    5_000
}
const fn default_relay_probe_timeout_ms() -> u64 {
    2_500
}
const fn default_relay_failover_threshold() -> u8 {
    2
}
const fn default_relay_failback_threshold() -> u8 {
    2
}
const fn default_relay_switch_cooldown_ms() -> u64 {
    15_000
}
const fn default_relay_handover_grace_ms() -> u64 {
    8_000
}

impl Default for RelayFailoverPolicy {
    fn default() -> Self {
        Self {
            probe_interval_ms: default_relay_probe_interval_ms(),
            probe_timeout_ms: default_relay_probe_timeout_ms(),
            failover_threshold: default_relay_failover_threshold(),
            failback_threshold: default_relay_failback_threshold(),
            min_switch_cooldown_ms: default_relay_switch_cooldown_ms(),
            handover_grace_ms: default_relay_handover_grace_ms(),
        }
    }
}

/// Split a single or multi-relay string (comma, semicolon, or newline delimited) into ordered,
/// deduplicated relay URLs while preserving priority order.
pub fn parse_relay_url_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in raw.split([',', ';', '\n', '\r']) {
        let trimmed = piece.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Parse an optional token string that may either be a single shared token or a comma/newline
/// aligned list of tokens corresponding to [`parse_relay_url_list`].
pub fn parse_relay_token_list(raw: &str) -> Vec<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Count Windows CRLF once. Empty fields are significant for positional credentials.
    raw.replace("\r\n", "\n")
        .split([',', ';', '\n', '\r'])
        .map(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
        .collect()
}

/// Transport configuration shared by Host, Desktop Viewer, and Mobile FFI SDK.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransportConfig {
    /// Custom private `iroh-relay` HTTPS endpoints (preferred for low-latency domestic/self-hosted relays).
    pub relay_urls: Vec<String>,
    /// Optional shared bearer token for authenticating against a private `iroh-relay` (`access.shared_token`).
    pub relay_auth_token: Option<String>,
    /// Priority-ordered relay server list with optional per-relay auth tokens.
    /// Index `0` has highest priority; when `>= 2` entries exist, automatic failover & failback is active.
    #[serde(default)]
    pub relay_servers: Vec<RelayServerConfig>,
    /// Priority relay failover & auto-failback tuning policy.
    #[serde(default)]
    pub relay_failover: RelayFailoverPolicy,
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
            relay_servers: Vec::new(),
            relay_failover: RelayFailoverPolicy::default(),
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
    /// Resolve the effective priority-ordered list of configured private relay servers.
    ///
    /// Priority order:
    /// 1. Explicit [`Self::relay_servers`] entries (index 0 = highest priority), inheriting
    ///    [`Self::relay_auth_token`] when an entry omits its own `auth_token`.
    /// 2. Any additional URLs present in [`Self::relay_urls`] (supporting comma/newline-separated
    ///    multi-URL strings for CLI/FFI ergonomics), deduplicated case-insensitively.
    pub fn effective_relay_servers(&self) -> Vec<RelayServerConfig> {
        // Host and viewer CLI callers can supply the delimited token list directly.
        let tokens = parse_relay_token_list(self.relay_auth_token.as_deref().unwrap_or_default());

        let mut out: Vec<RelayServerConfig> = Vec::new();
        let mut push_unique = |url: &str, token: Option<String>| {
            let clean = url.trim();
            if clean.is_empty() {
                return;
            }
            if out
                .iter()
                .any(|existing| existing.url.eq_ignore_ascii_case(clean))
            {
                return;
            }
            let effective_token = token
                .or_else(|| tokens.get(out.len()).cloned().flatten())
                .or_else(|| tokens.first().cloned().flatten());
            out.push(RelayServerConfig {
                url: clean.to_string(),
                auth_token: effective_token,
            });
        };

        for entry in &self.relay_servers {
            let local = parse_relay_token_list(entry.auth_token.as_deref().unwrap_or_default());
            for (i, u) in parse_relay_url_list(&entry.url).into_iter().enumerate() {
                let token = local.get(i).or_else(|| local.first()).cloned().flatten();
                push_unique(&u, token);
            }
        }
        for raw in &self.relay_urls {
            for u in parse_relay_url_list(raw) {
                push_unique(&u, None);
            }
        }
        out
    }

    /// Offline loopback-only configuration (no public relay / DNS discovery) for tests and local dev.
    pub fn loopback() -> Self {
        Self {
            relay_urls: Vec::new(),
            relay_auth_token: None,
            relay_servers: Vec::new(),
            relay_failover: RelayFailoverPolicy::default(),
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
    fn relay_token_slots_preserve_empty_fields_and_windows_newlines() {
        assert_eq!(
            parse_relay_token_list("alpha\r\nbeta\r\n\r\ndelta"),
            [
                Some("alpha".into()),
                Some("beta".into()),
                None,
                Some("delta".into())
            ]
        );
        let cfg = TransportConfig {
            relay_urls: vec![
                "https://one.example,https://two.example,https://three.example".into(),
            ],
            relay_auth_token: Some(",beta,gamma".into()),
            ..Default::default()
        };
        let servers = cfg.effective_relay_servers();
        assert_eq!(servers[0].auth_token, None);
        assert_eq!(servers[1].auth_token.as_deref(), Some("beta"));
        assert_eq!(servers[2].auth_token.as_deref(), Some("gamma"));
    }

    #[test]
    fn single_relay_never_receives_a_list_of_credentials() {
        let mut cfg = TransportConfig {
            relay_urls: vec!["https://one.example".into()],
            relay_auth_token: Some("alpha,beta".into()),
            ..Default::default()
        };
        assert_eq!(
            cfg.effective_relay_servers()[0].auth_token.as_deref(),
            Some("alpha")
        );
        cfg.relay_servers.push(RelayServerConfig::new(
            "https://one.example",
            Some("first;second".into()),
        ));
        let servers = cfg.effective_relay_servers();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].auth_token.as_deref(), Some("first"));
    }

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
