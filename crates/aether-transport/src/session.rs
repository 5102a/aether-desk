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

/// Keep the original spelling for display, but compare the same addresses that iroh inserts.
fn same_relay(left: &str, right: &str) -> bool {
    match (
        left.parse::<crate::RelayUrl>(),
        right.parse::<crate::RelayUrl>(),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

fn relay_fields(raw: &str) -> Vec<String> {
    raw.replace("\r\n", "\n")
        .split([',', ';', '\n', '\r'])
        .map(|s| s.trim().to_string())
        .collect()
}

/// Split a relay list and retain only the first spelling of each endpoint.
pub fn parse_relay_url_list(raw: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for url in relay_fields(raw) {
        if !url.is_empty() && !urls.iter().any(|other| same_relay(other, &url)) {
            urls.push(url);
        }
    }
    urls
}

/// A single value is shared. In a list, empty and missing positions stay unauthenticated.
pub fn parse_relay_token_list(raw: &str) -> Vec<Option<String>> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    relay_fields(raw)
        .into_iter()
        .map(|s| (!s.is_empty()).then_some(s))
        .collect()
}

fn token_at(tokens: &[Option<String>], index: usize) -> Option<String> {
    tokens
        .get(if tokens.len() == 1 { 0 } else { index })
        .cloned()
        .flatten()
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
    /// `0` disables stale-frame dropping.
    #[serde(default = "default_max_frame_age_ms")]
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

const fn default_max_frame_age_ms() -> u64 {
    25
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
            max_frame_age_ms: default_max_frame_age_ms(),
            bind_loopback_only: false,
            respect_env_proxy: false,
            legacy_v1_alpn_only: false,
        }
    }
}

impl TransportConfig {
    /// Environment proxy selection belongs to iroh. Never perform out-of-band probes in that mode.
    pub(crate) fn can_probe_relays(&self, count: usize) -> bool {
        self.allow_relay_fallback
            && !self.bind_loopback_only
            && !self.respect_env_proxy
            && count >= 2
    }

    /// Parse and bind positional fields before dropping duplicate or empty addresses.
    pub fn configure_relays(&mut self, urls: Vec<String>, raw_token: &str) {
        self.relay_servers.clear();
        self.relay_urls = urls;
        self.relay_auth_token = Some(raw_token.to_string());
        self.relay_servers = self.effective_relay_servers();
        self.relay_urls = self.relay_servers.iter().map(|s| s.url.clone()).collect();
        let tokens = parse_relay_token_list(raw_token);
        self.relay_auth_token = match tokens.as_slice() {
            [shared] => shared.clone(),
            _ => None,
        };
        if !self.relay_servers.is_empty() {
            self.use_default_public_relays = false;
        }
    }

    /// Explicit relay entries take precedence over the legacy CLI list.
    pub fn effective_relay_servers(&self) -> Vec<RelayServerConfig> {
        let defaults = parse_relay_token_list(self.relay_auth_token.as_deref().unwrap_or_default());
        let mut out: Vec<RelayServerConfig> = Vec::new();
        let mut index = 0;
        let mut add = |raw: &str, explicit: Option<&str>| {
            let local = parse_relay_token_list(explicit.unwrap_or_default());
            for (i, url) in relay_fields(raw).into_iter().enumerate() {
                let slot = index;
                index += 1;
                if url.is_empty() || out.iter().any(|existing| same_relay(&existing.url, &url)) {
                    continue;
                }
                let auth_token = if explicit.is_some() {
                    token_at(&local, i)
                } else {
                    token_at(&defaults, slot)
                };
                out.push(RelayServerConfig { url, auth_token });
            }
        };
        for entry in &self.relay_servers {
            add(&entry.url, entry.auth_token.as_deref());
        }
        for raw in &self.relay_urls {
            add(raw, None);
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
            max_frame_age_ms: default_max_frame_age_ms(),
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
    fn positional_credentials_are_not_shared_and_aliases_keep_first_entry() {
        let mut cfg = TransportConfig {
            relay_urls: vec![
                "https://a.example,https://b.example,https://c.example,https://d.example".into(),
            ],
            relay_auth_token: Some("alpha,,gamma".into()),
            ..Default::default()
        };
        let servers = cfg.effective_relay_servers();
        assert_eq!(servers[0].auth_token.as_deref(), Some("alpha"));
        assert_eq!(servers[1].auth_token, None);
        assert_eq!(servers[2].auth_token.as_deref(), Some("gamma"));
        assert_eq!(servers[3].auth_token, None);
        cfg.relay_urls = vec!["https://A.example,https://a.example/,https://c.example".into()];
        let servers = cfg.effective_relay_servers();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].auth_token.as_deref(), Some("alpha"));
        assert_eq!(servers[1].auth_token.as_deref(), Some("gamma"));
        cfg.relay_auth_token = Some("shared".into());
        assert!(cfg
            .effective_relay_servers()
            .iter()
            .all(|s| s.auth_token.as_deref() == Some("shared")));
    }

    #[test]
    fn environment_proxy_and_loopback_disable_active_probes() {
        let mut config = TransportConfig::default();
        assert!(config.can_probe_relays(2));
        assert!(!config.can_probe_relays(1));
        config.respect_env_proxy = true;
        assert!(!config.can_probe_relays(2));
        assert!(!TransportConfig::loopback().can_probe_relays(3));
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

    #[test]
    fn max_frame_age_defaults_to_25_ms_and_explicit_zero_disables_stale_drop() {
        assert_eq!(TransportConfig::default().max_frame_age_ms, 25);
        assert_eq!(TransportConfig::loopback().max_frame_age_ms, 25);
        assert_eq!(default_max_frame_age_ms(), 25);

        #[derive(serde::Deserialize)]
        struct PartialFrameAgeConfig {
            #[serde(default = "default_max_frame_age_ms")]
            max_frame_age_ms: u64,
        }

        use serde::de::value::{Error as DeError, MapDeserializer};
        use serde::Deserialize;

        let missing = PartialFrameAgeConfig::deserialize(MapDeserializer::<_, DeError>::new(
            std::iter::empty::<(&str, u64)>(),
        ))
        .expect("decode config");
        assert_eq!(missing.max_frame_age_ms, 25);

        let disabled = PartialFrameAgeConfig::deserialize(MapDeserializer::<_, DeError>::new(
            [("max_frame_age_ms", 0u64)].into_iter(),
        ))
        .expect("decode zero budget");
        assert_eq!(disabled.max_frame_age_ms, 0);

        let custom = PartialFrameAgeConfig::deserialize(MapDeserializer::<_, DeError>::new(
            [("max_frame_age_ms", 80u64)].into_iter(),
        ))
        .expect("decode custom budget");
        assert_eq!(custom.max_frame_age_ms, 80);
    }
}
