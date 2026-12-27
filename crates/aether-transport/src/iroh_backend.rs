pub mod nearby;
pub mod pairing;

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_protocol::control::{ControlMessage, PathMode};
use aether_protocol::input::{PointerMoveDatagram, ReliableInputEvent};
use aether_protocol::media::{StillRefinementFrame, VideoDeliveryMode, VideoFrameHeader};
use aether_protocol::wire::{
    decode_control_frame, decode_payload, encode_control_envelope_framed, encode_datagram_payload,
    encode_framed, encode_payload, DatagramHeader, DatagramKind, DecodedControlFrame,
    PingProbePayload, ProtocolError, StreamKind, MAX_CONTROL_FRAME_BYTES,
    MAX_MEDIA_STREAM_FRAME_BYTES,
};
use aether_protocol::{ALPN_AETHER_TUNNEL_V1, ALPN_AETHER_V1, ALPN_AETHER_V2};
use bytes::{BufMut, Bytes, BytesMut};
use iroh::address_lookup::MemoryLookup;
use iroh::dns::{
    BoxIter, DnsError, DnsResolver, NameserverConfig, Resolver, TxtRecordData, DNS_TIMEOUT,
};
pub use iroh::endpoint::VarInt;
use iroh::endpoint::{
    presets, Connection, IdleTimeout, QuicTransportConfig, ReadError, ReadExactError,
    RecvStream as IrohRecvStream, SendStream as IrohSendStream,
};
use iroh::endpoint_info::{AddrFilter, EndpointInfo};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
    Watcher,
};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{broadcast, oneshot, Notify};
use tracing::{debug, info, warn};

use crate::direct_p2p::DirectQuicLink;
use crate::relay_failover::{
    build_relay_config, select_initial_relay_index, spawn_relay_failover_supervisor,
    ActiveRelayStatus, RelaySwitchEvent, RelaySwitchReason,
};

/// RFC 2544 benchmark range (`198.18.0.0/15`) used by Clash / Mihomo / Surge TUN Fake-IP.
pub(crate) fn is_fake_ip_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// Unique Local IPv6 (`fc00::/7`), frequently synthesized by VPN/corporate DNS proxies (e.g. `fdbd:...`).
pub(crate) fn is_ula_v6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// Returns `true` for virtual/TUN/Fake-IP addresses that should not be advertised for P2P hole-punching.
pub(crate) fn is_unsuitable_p2p_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_fake_ip_v4(v4) || v4.is_link_local(),
        IpAddr::V6(v6) => is_ula_v6(v6) || v6.is_unicast_link_local(),
    }
}

/// Extracts an embedded IPv4 address from `*.sslip.io` or `*.nip.io` hostnames (e.g.
/// `relay.203-0-113-10.sslip.io` or `203.0.113.10.sslip.io`) so local proxy Fake-IP DNS or
/// corporate DNS hijacking cannot redirect private relays to unreachable addresses.
pub(crate) fn parse_embedded_ipv4_hostname(host: &str) -> Option<Ipv4Addr> {
    let trimmed = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let prefix = trimmed
        .strip_suffix(".sslip.io")
        .or_else(|| trimmed.strip_suffix(".nip.io"))?;
    if prefix.is_empty() {
        return None;
    }

    // Form 1: dot-separated IPv4 at end, e.g. `relay.203.0.113.10` or `203.0.113.10`
    let labels: Vec<&str> = prefix.split('.').collect();
    if labels.len() >= 4 {
        let tail = &labels[labels.len() - 4..];
        if let (Ok(a), Ok(b), Ok(c), Ok(d)) = (
            tail[0].parse::<u8>(),
            tail[1].parse::<u8>(),
            tail[2].parse::<u8>(),
            tail[3].parse::<u8>(),
        ) {
            return Some(Ipv4Addr::new(a, b, c, d));
        }
    }

    // Form 2: hyphen-separated IPv4 in the final label, e.g. `relay.203-0-113-10` or `app-203-0-113-10`
    let last_label = *labels.last()?;
    let parts: Vec<&str> = last_label.split('-').collect();
    if parts.len() >= 4 {
        let tail = &parts[parts.len() - 4..];
        if let (Ok(a), Ok(b), Ok(c), Ok(d)) = (
            tail[0].parse::<u8>(),
            tail[1].parse::<u8>(),
            tail[2].parse::<u8>(),
            tail[3].parse::<u8>(),
        ) {
            return Some(Ipv4Addr::new(a, b, c, d));
        }
    }
    None
}

fn finish_partial_datagram_send(
    packets: &[Bytes],
    already_sent: usize,
    send_remaining: impl FnOnce(&[Bytes]) -> Result<usize, String>,
) -> Result<usize, String> {
    if already_sent >= packets.len() {
        return Ok(packets.len());
    }
    let remaining = &packets[already_sent..];
    send_remaining(remaining).map(|queued| already_sent + queued)
}

/// DNS resolver wrapper that resists Clash/Mihomo TUN Fake-IP (`198.18.0.0/15`) and synthetic
/// corporate ULA IPv6 (`fc00::/7`) responses while preserving system DNS for clean LAN hostnames.
#[derive(Debug, Clone)]
struct AntiHijackDnsResolver {
    system: DnsResolver,
    public: DnsResolver,
}

impl AntiHijackDnsResolver {
    fn new() -> Self {
        let system = DnsResolver::builder().with_system_defaults().build();
        let public = DnsResolver::builder()
            .add_nameserver_config(NameserverConfig::udp(IpAddr::V4(Ipv4Addr::new(
                223, 5, 5, 5,
            ))))
            .add_nameserver_config(NameserverConfig::udp(IpAddr::V4(Ipv4Addr::new(
                119, 29, 29, 29,
            ))))
            .build();
        Self { system, public }
    }
}

impl Resolver for AntiHijackDnsResolver {
    fn lookup_ipv4(
        &self,
        host: String,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<BoxIter<Ipv4Addr>, DnsError>> + Send>>
    {
        let system = self.system.clone();
        let public = self.public.clone();
        Box::pin(async move {
            if let Some(ip) = parse_embedded_ipv4_hostname(&host) {
                debug!(%host, %ip, "resolved IPv4 directly from sslip/nip hostname");
                return Ok(Box::new(std::iter::once(ip)) as BoxIter<Ipv4Addr>);
            }

            if let Ok(iter) = system.lookup_ipv4(host.clone(), DNS_TIMEOUT).await {
                let real: Vec<Ipv4Addr> = iter
                    .filter_map(|ip| match ip {
                        IpAddr::V4(v4) if !is_fake_ip_v4(v4) => Some(v4),
                        _ => None,
                    })
                    .collect();
                if !real.is_empty() {
                    return Ok(Box::new(real.into_iter()) as BoxIter<Ipv4Addr>);
                }
                debug!(%host, "system DNS returned only Fake-IP (198.18/15); falling back to public DNS");
            }

            let iter = public.lookup_ipv4(host, DNS_TIMEOUT).await?;
            let real: Vec<Ipv4Addr> = iter
                .filter_map(|ip| match ip {
                    IpAddr::V4(v4) if !is_fake_ip_v4(v4) => Some(v4),
                    _ => None,
                })
                .collect();
            Ok(Box::new(real.into_iter()) as BoxIter<Ipv4Addr>)
        })
    }

    fn lookup_ipv6(
        &self,
        host: String,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<BoxIter<Ipv6Addr>, DnsError>> + Send>>
    {
        let system = self.system.clone();
        let public = self.public.clone();
        Box::pin(async move {
            if parse_embedded_ipv4_hostname(&host).is_some() {
                // IPv4-embedded sslip/nip hostnames have no real AAAA record; skip synthetic proxy AAAA.
                return Ok(Box::new(std::iter::empty()) as BoxIter<Ipv6Addr>);
            }

            if let Ok(iter) = system.lookup_ipv6(host.clone(), DNS_TIMEOUT).await {
                let real: Vec<Ipv6Addr> = iter
                    .filter_map(|ip| match ip {
                        IpAddr::V6(v6) if !is_ula_v6(v6) => Some(v6),
                        _ => None,
                    })
                    .collect();
                if !real.is_empty() {
                    return Ok(Box::new(real.into_iter()) as BoxIter<Ipv6Addr>);
                }
            }

            match public.lookup_ipv6(host, DNS_TIMEOUT).await {
                Ok(iter) => {
                    let real: Vec<Ipv6Addr> = iter
                        .filter_map(|ip| match ip {
                            IpAddr::V6(v6) if !is_ula_v6(v6) => Some(v6),
                            _ => None,
                        })
                        .collect();
                    Ok(Box::new(real.into_iter()) as BoxIter<Ipv6Addr>)
                }
                Err(_) => Ok(Box::new(std::iter::empty()) as BoxIter<Ipv6Addr>),
            }
        })
    }

    fn lookup_txt(
        &self,
        host: String,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<BoxIter<TxtRecordData>, DnsError>> + Send>>
    {
        let system = self.system.clone();
        let public = self.public.clone();
        Box::pin(async move {
            match system.lookup_txt(host.clone(), DNS_TIMEOUT).await {
                Ok(iter) => {
                    Ok(Box::new(iter.collect::<Vec<_>>().into_iter()) as BoxIter<TxtRecordData>)
                }
                Err(_) => {
                    let iter = public.lookup_txt(host, DNS_TIMEOUT).await?;
                    Ok(Box::new(iter.collect::<Vec<_>>().into_iter()) as BoxIter<TxtRecordData>)
                }
            }
        })
    }

    fn clear_cache(&self) {
        self.system.clear_cache();
        self.public.clear_cache();
    }

    fn reset(&self) -> Box<dyn Resolver> {
        self.system.reset();
        self.public.reset();
        Box::new(self.clone())
    }
}

use crate::fec::{FecEncoder, FecFrameDescriptor};
use crate::session::{delivery_mode_for_path, verify_peer_allowed, LinkMetrics, TransportConfig};
use crate::TransportError;

/// QUIC application error code sent when Host rejects a peer not in `allowed_peer_ids`.
pub const CLOSE_CODE_UNAUTHORIZED: u32 = 403;

/// A replacement only authorizes an already prepared handover, never a fresh reconnect.
pub const CLOSE_CODE_REPLACED: u32 = 0xAE02;
/// Existing headless hosts send 409 when replacing a registry slot.
pub const CLOSE_CODE_SESSION_CONFLICT: u32 = 409;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DesktopSessionState {
    #[default]
    Running,
    Replaced,
    Stopped,
}

impl DesktopSessionState {
    pub fn replace_if_running(&mut self) -> bool {
        if *self != Self::Running {
            return false;
        }
        *self = Self::Replaced;
        true
    }

    pub fn close_code(self) -> u32 {
        if self == Self::Replaced {
            CLOSE_CODE_REPLACED
        } else {
            0
        }
    }
}

pub fn is_terminal_peer_close(code: u32, replacement_ready: bool) -> bool {
    code == 0
        || code == CLOSE_CODE_UNAUTHORIZED
        || (matches!(code, CLOSE_CODE_REPLACED | CLOSE_CODE_SESSION_CONFLICT) && !replacement_ready)
}

/// QUIC stream reset code used on `RelayFallback` when a newer frame cancels an obsolete frame.
pub const STREAM_RESET_SUPERSEDED_FRAME: u32 = 0xAE01;

/// Unified QUIC send stream spanning both baseline `iroh` streams and upgraded direct
/// physical-NIC `noq` QUIC streams with zero API changes for upper layers.
pub enum SendStream {
    Iroh(IrohSendStream),
    Direct(noq::SendStream),
}

impl SendStream {
    pub async fn write_all(&mut self, buf: &[u8]) -> Result<(), String> {
        match self {
            Self::Iroh(s) => s.write_all(buf).await.map_err(|e| e.to_string()),
            Self::Direct(s) => s.write_all(buf).await.map_err(|e| e.to_string()),
        }
    }

    pub async fn write_chunk(&mut self, buf: Bytes) -> Result<(), String> {
        match self {
            Self::Iroh(s) => s.write_chunk(buf).await.map_err(|e| e.to_string()),
            Self::Direct(s) => s.write_chunk(buf).await.map_err(|e| e.to_string()),
        }
    }

    pub async fn write_all_chunks(&mut self, bufs: &mut [Bytes]) -> Result<(), String> {
        match self {
            Self::Iroh(s) => s.write_all_chunks(bufs).await.map_err(|e| e.to_string()),
            Self::Direct(s) => s.write_all_chunks(bufs).await.map_err(|e| e.to_string()),
        }
    }

    pub fn finish(&mut self) -> Result<(), String> {
        match self {
            Self::Iroh(s) => s.finish().map_err(|e| e.to_string()),
            Self::Direct(s) => s.finish().map_err(|e| e.to_string()),
        }
    }

    pub fn reset(&mut self, code: VarInt) -> Result<(), String> {
        match self {
            Self::Iroh(s) => s.reset(code).map_err(|e| e.to_string()),
            Self::Direct(s) => s
                .reset(noq::VarInt::from_u64(code.into_inner()).unwrap_or_default())
                .map_err(|e| e.to_string()),
        }
    }

    pub fn set_priority(&self, priority: i32) -> Result<(), String> {
        match self {
            Self::Iroh(s) => s.set_priority(priority).map_err(|e| e.to_string()),
            Self::Direct(s) => s.set_priority(priority).map_err(|e| e.to_string()),
        }
    }
}

impl AsyncWrite for SendStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Iroh(s) => <IrohSendStream as AsyncWrite>::poll_write(Pin::new(s), cx, buf),
            Self::Direct(s) => <noq::SendStream as AsyncWrite>::poll_write(Pin::new(s), cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Iroh(s) => <IrohSendStream as AsyncWrite>::poll_flush(Pin::new(s), cx),
            Self::Direct(s) => <noq::SendStream as AsyncWrite>::poll_flush(Pin::new(s), cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Iroh(s) => <IrohSendStream as AsyncWrite>::poll_shutdown(Pin::new(s), cx),
            Self::Direct(s) => <noq::SendStream as AsyncWrite>::poll_shutdown(Pin::new(s), cx),
        }
    }
}

/// Unified QUIC receive stream spanning both baseline `iroh` streams and upgraded direct
/// physical-NIC `noq` QUIC streams.
pub enum RecvStream {
    Iroh(IrohRecvStream),
    Direct(noq::RecvStream),
}

enum RecvExactErr {
    EofZero,
    Reset(u64),
    Other(String),
}

impl RecvStream {
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>, String> {
        match self {
            Self::Iroh(r) => r.read(buf).await.map_err(|e| e.to_string()),
            Self::Direct(r) => r.read(buf).await.map_err(|e| e.to_string()),
        }
    }

    pub async fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), String> {
        match self.read_exact_classified(buf).await {
            Ok(()) => Ok(()),
            Err(RecvExactErr::EofZero) => Err("unexpected EOF".to_string()),
            Err(RecvExactErr::Reset(c)) => Err(format!("stream reset: {c}")),
            Err(RecvExactErr::Other(e)) => Err(e),
        }
    }

    async fn read_exact_classified(&mut self, buf: &mut [u8]) -> Result<(), RecvExactErr> {
        match self {
            Self::Iroh(r) => match r.read_exact(buf).await {
                Ok(()) => Ok(()),
                Err(ReadExactError::FinishedEarly(0)) => Err(RecvExactErr::EofZero),
                Err(ReadExactError::ReadError(ReadError::Reset(code))) => {
                    Err(RecvExactErr::Reset(code.into_inner()))
                }
                Err(e) => Err(RecvExactErr::Other(e.to_string())),
            },
            Self::Direct(r) => match r.read_exact(buf).await {
                Ok(()) => Ok(()),
                Err(noq::ReadExactError::FinishedEarly(0)) => Err(RecvExactErr::EofZero),
                Err(noq::ReadExactError::ReadError(noq::ReadError::Reset(code))) => {
                    Err(RecvExactErr::Reset(code.into_inner()))
                }
                Err(e) => Err(RecvExactErr::Other(e.to_string())),
            },
        }
    }

    pub async fn read_chunk(&mut self, max_length: usize) -> Result<Option<Bytes>, String> {
        match self {
            Self::Iroh(r) => r.read_chunk(max_length).await.map_err(|e| e.to_string()),
            Self::Direct(r) => r.read_chunk(max_length).await.map_err(|e| e.to_string()),
        }
    }

    pub fn stop(&mut self, code: VarInt) -> Result<(), String> {
        match self {
            Self::Iroh(r) => r.stop(code).map_err(|e| e.to_string()),
            Self::Direct(r) => r
                .stop(noq::VarInt::from_u64(code.into_inner()).unwrap_or_default())
                .map_err(|e| e.to_string()),
        }
    }
}

impl AsyncRead for RecvStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Iroh(r) => Pin::new(r).poll_read(cx, buf),
            Self::Direct(r) => Pin::new(r).poll_read(cx, buf),
        }
    }
}

// The host selects between accepts, authorization expiry, network changes and stop.
// Keep in-flight handshakes across cancelled accept futures, with bounded parallelism
// so one slow peer cannot stall pairing or a reconnect. Tasks never own the host.
type Handshakes = tokio::task::JoinSet<Result<Connection, TransportError>>;
const MAX_PENDING_HANDSHAKES: usize = 16;

/// Only accepted connections belong here. Outbound sessions can use the same
/// endpoint and identity without granting the other device inbound access.
struct InboundPeers {
    ids: Vec<String>,
    connections: Vec<iroh::endpoint::WeakConnectionHandle>,
}

/// Live Iroh QUIC endpoint configured for AetherDesk Route A2 dual-track transport.
#[derive(Clone)]
pub struct AetherEndpoint {
    pairing: Arc<std::sync::OnceLock<pairing::Inbox>>,
    nearby: nearby::Visibility,
    handshakes: Arc<tokio::sync::Mutex<Handshakes>>,
    endpoint: Endpoint,
    secret_key: SecretKey,
    config: TransportConfig,
    inbound: Arc<RwLock<InboundPeers>>,
    active_relay_status: Arc<RwLock<Option<ActiveRelayStatus>>>,
    relay_switch_tx: broadcast::Sender<RelaySwitchEvent>,
    memory_lookup: MemoryLookup,
    active_peers: Arc<RwLock<HashMap<EndpointId, usize>>>,
    _relay_supervisor: Option<Arc<crate::relay_failover::RelaySupervisor>>,
    _relay_proxy: Option<Arc<crate::relay_dialer::RelayProxyGuard>>,
}

/// In environment proxy mode iroh owns route selection and needs every candidate.
fn initial_relay_map(
    servers: &[crate::session::RelayServerConfig],
    selected: usize,
    respect_env_proxy: bool,
) -> Result<(RelayMap, Option<ActiveRelayStatus>), TransportError> {
    let relay_map = RelayMap::empty();
    let native_selection = respect_env_proxy && servers.len() > 1;
    let mut status = None;
    for (idx, server) in servers.iter().enumerate() {
        let (url, relay) = build_relay_config(server)?;
        if native_selection {
            relay_map.insert(url, relay);
        } else if idx == selected {
            status = Some(ActiveRelayStatus {
                active_index: idx,
                total_relays: servers.len(),
                active_url: url.to_string(),
                is_primary: idx == 0,
                switch_count: 0,
                last_switch_reason: RelaySwitchReason::InitialSelection,
            });
            relay_map.insert(url, relay);
        }
    }
    Ok((relay_map, status))
}

impl AetherEndpoint {
    /// Bind a new AetherDesk QUIC endpoint with the supplied config and optional persisted key.
    pub async fn bind(
        config: TransportConfig,
        secret_key: Option<SecretKey>,
    ) -> Result<Self, TransportError> {
        let secret_key = secret_key.unwrap_or_else(SecretKey::generate);
        let effective_relays = config.effective_relay_servers();
        let mut builder = if effective_relays.is_empty()
            && config.allow_relay_fallback
            && config.use_default_public_relays
        {
            Endpoint::builder(presets::N0)
        } else {
            Endpoint::builder(presets::Minimal)
        };

        let mut alpns = Vec::with_capacity(3);
        if !config.legacy_v1_alpn_only {
            alpns.push(ALPN_AETHER_V2.to_vec());
        }
        alpns.push(ALPN_AETHER_V1.to_vec());
        alpns.push(ALPN_AETHER_TUNNEL_V1.to_vec());
        builder = builder.alpns(alpns);

        // When multiple relays are configured in priority order, probe concurrently to start on
        // the highest-priority reachable relay (e.g. primary GCP SG, falling back immediately to
        // SG VPS if primary is down).
        let supervise = config.can_probe_relays(effective_relays.len());
        let initial_relay_idx = if supervise {
            let probe_timeout =
                Duration::from_millis(config.relay_failover.probe_timeout_ms.clamp(500, 2_000));
            let idx = select_initial_relay_index(&effective_relays, probe_timeout).await;
            if idx > 0 {
                warn!(
                    primary = %effective_relays[0].url,
                    selected = %effective_relays[idx].url,
                    selected_index = idx,
                    "primary relay unreachable at startup; starting on healthy backup relay"
                );
            }
            idx
        } else {
            0
        };

        let mut relay_proxy_guard: Option<Arc<crate::relay_dialer::RelayProxyGuard>> = None;
        let mut selected_proxy_url: Option<url::Url> = None;
        if config.respect_env_proxy {
            builder = builder.proxy_from_env();
        } else if config.allow_relay_fallback
            && !config.bind_loopback_only
            && !effective_relays.is_empty()
        {
            // Order relay URLs with the chosen active relay first so proxy/VPN probing tests the
            // active relay while still allowlisting all backup relay hosts in any scoped proxy.
            let mut ordered_urls = Vec::with_capacity(effective_relays.len());
            ordered_urls.push(effective_relays[initial_relay_idx].url.clone());
            for (idx, srv) in effective_relays.iter().enumerate() {
                if idx != initial_relay_idx {
                    ordered_urls.push(srv.url.clone());
                }
            }
            match crate::relay_dialer::prepare_relay_proxy_if_needed(&ordered_urls).await {
                crate::relay_dialer::RelayProxyOutcome::DirectOk
                | crate::relay_dialer::RelayProxyOutcome::Unreachable => {}
                crate::relay_dialer::RelayProxyOutcome::ViaProxy(binding) => {
                    debug!(
                        path = %binding.path_label,
                        proxy = %binding.proxy_url,
                        "attaching optimal relay signaling proxy to iroh endpoint"
                    );
                    selected_proxy_url = Some(binding.proxy_url.clone());
                    builder = builder.proxy_url(binding.proxy_url);
                    relay_proxy_guard = binding.guard;
                }
            }
        }

        if !config.bind_loopback_only {
            builder = builder
                .dns_resolver(DnsResolver::custom(AntiHijackDnsResolver::new()))
                .addr_filter(AddrFilter::new(|addrs| {
                    let filtered: Vec<TransportAddr> = addrs
                        .iter()
                        .filter(|addr| match addr {
                            TransportAddr::Ip(sock) => !is_unsuitable_p2p_ip(sock.ip()),
                            _ => true,
                        })
                        .cloned()
                        .collect();
                    if filtered.len() == addrs.len() {
                        Cow::Borrowed(addrs)
                    } else {
                        Cow::Owned(filtered)
                    }
                }));
        }

        let memory_lookup = MemoryLookup::with_provenance("aether-relay-failover");
        builder = builder
            .secret_key(secret_key.clone())
            .address_lookup(memory_lookup.clone());

        let mut initial_active_status: Option<ActiveRelayStatus> = None;
        if !config.allow_relay_fallback {
            builder = builder.relay_mode(RelayMode::Disabled);
        } else if !effective_relays.is_empty() {
            let (relay_map, status) = initial_relay_map(
                &effective_relays,
                initial_relay_idx,
                config.respect_env_proxy,
            )?;
            builder = builder.relay_mode(RelayMode::Custom(relay_map));
            initial_active_status = status;
        }

        if config.bind_loopback_only {
            builder = builder
                .clear_ip_transports()
                .bind_addr((Ipv4Addr::LOCALHOST, 0))
                .map_err(|e| TransportError::InvalidConfig(format!("bind_addr failed: {e}")))?;
        }

        let idle_timeout = IdleTimeout::try_from(Duration::from_secs(30))
            .map_err(|e| TransportError::InvalidConfig(format!("idle timeout invalid: {e}")))?;
        let transport_cfg = QuicTransportConfig::builder()
            .keep_alive_interval(Duration::from_secs(5))
            .max_idle_timeout(Some(idle_timeout))
            .max_concurrent_bidi_streams(VarInt::from_u32(256))
            .max_concurrent_uni_streams(VarInt::from_u32(256))
            // High-BDP WAN windows (16 MiB per stream, 32 MiB per connection) so cross-region
            // links and file transfers are never window-starved.
            .stream_receive_window(VarInt::from_u32(16 * 1024 * 1024))
            .receive_window(VarInt::from_u32(32 * 1024 * 1024))
            .send_window(32 * 1024 * 1024)
            // Large enough to absorb 4K/Retina IDR bursts without dropping shards.
            .datagram_send_buffer_size(4 * 1024 * 1024)
            .datagram_receive_buffer_size(Some(8 * 1024 * 1024))
            .build();
        builder = builder.transport_config(transport_cfg);

        let endpoint = builder.bind().await.map_err(|e| {
            TransportError::Connection(format!("failed to bind iroh endpoint: {e}"))
        })?;

        let inbound = Arc::new(RwLock::new(InboundPeers {
            ids: config.allowed_peer_ids.clone(),
            connections: Vec::new(),
        }));
        let active_relay_status = Arc::new(RwLock::new(initial_active_status));
        let (relay_switch_tx, _) = broadcast::channel(16);
        let active_peers = Arc::new(RwLock::new(HashMap::new()));

        let relay_supervisor = if supervise {
            spawn_relay_failover_supervisor(
                endpoint.clone(),
                effective_relays,
                initial_relay_idx,
                config.relay_failover.clone(),
                Arc::clone(&active_relay_status),
                relay_switch_tx.clone(),
                memory_lookup.clone(),
                Arc::clone(&active_peers),
                selected_proxy_url,
            )
        } else {
            None
        };

        Ok(Self {
            pairing: Arc::default(),
            nearby: nearby::Visibility::default(),
            handshakes: Arc::default(),
            endpoint,
            secret_key,
            config,
            inbound,
            active_relay_status,
            relay_switch_tx,
            memory_lookup,
            active_peers,
            _relay_supervisor: relay_supervisor,
            _relay_proxy: relay_proxy_guard,
        })
    }

    /// Snapshot of the currently active priority relay (index, URL, primary/backup state).
    pub fn active_relay_status(&self) -> Option<ActiveRelayStatus> {
        self.active_relay_status.read().ok().and_then(|g| g.clone())
    }

    /// Currently active home [`RelayUrl`] selected by the priority relay supervisor (if any).
    pub fn active_relay_url(&self) -> Option<RelayUrl> {
        self.active_relay_status()
            .and_then(|s| s.active_url.parse::<RelayUrl>().ok())
    }

    /// Subscribe to live Make-Before-Break priority relay switch events (failover & auto-failback).
    pub fn subscribe_relay_switches(&self) -> broadcast::Receiver<RelaySwitchEvent> {
        self.relay_switch_tx.subscribe()
    }

    /// All configured private relay URLs in strict priority order.
    pub fn configured_relay_urls(&self) -> Vec<RelayUrl> {
        self.config
            .effective_relay_servers()
            .into_iter()
            .filter_map(|s| s.url.parse::<RelayUrl>().ok())
            .collect()
    }

    /// Build a peer [`EndpointAddr`] preserving direct IP hints while pinning `relay_url`
    /// (typically [`Self::active_relay_url`]) so Make-Before-Break handover dials the active relay.
    pub fn peer_addr_with_relay(&self, base: &EndpointAddr, relay_url: &RelayUrl) -> EndpointAddr {
        let mut next = EndpointAddr::new(base.id).with_relay_url(relay_url.clone());
        for ip in base.ip_addrs() {
            next = next.with_ip_addr(*ip);
        }
        next
    }

    fn track_active_peer(&self, conn: &Connection) {
        let peer_id = conn.remote_id();
        if let Ok(mut guard) = self.active_peers.write() {
            *guard.entry(peer_id).or_insert(0) += 1;
        }
        if let Some(active_url) = self.active_relay_url() {
            self.memory_lookup
                .add_endpoint_info(EndpointInfo::new(peer_id).with_relay_url(active_url));
        }
        let peers_ref = Arc::clone(&self.active_peers);
        // Tracking must not keep an abandoned session alive after its last owner drops it.
        let closed = conn.weak_handle().closed();
        let lookup = self.memory_lookup.clone();
        tokio::spawn(async move {
            let _ = closed.await;
            if let Ok(mut guard) = peers_ref.write() {
                if let Some(count) = guard.get_mut(&peer_id) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        guard.remove(&peer_id);
                        lookup.remove_endpoint_info(peer_id);
                    }
                }
            }
        });
    }

    pub fn secret_key(&self) -> &SecretKey {
        &self.secret_key
    }

    /// Dynamically replace the Ed25519 peer allowlist without restarting the QUIC endpoint.
    pub fn set_allowed_peer_ids(&self, peers: Vec<String>) {
        let mut guard = self.inbound.write().unwrap_or_else(|p| p.into_inner());
        guard.connections.retain(|weak| {
            let Some(conn) = weak.upgrade() else {
                return false;
            };
            let peer = conn.remote_id().to_string();
            if !peers.iter().any(|id| id.eq_ignore_ascii_case(&peer)) {
                conn.close(VarInt::from_u32(CLOSE_CODE_UNAUTHORIZED), b"peer removed");
                return false;
            }
            conn.close_reason().is_none()
        });
        guard.ids = peers;
    }

    pub fn allowed_peer_count(&self) -> usize {
        self.inbound.read().map(|g| g.ids.len()).unwrap_or(0)
    }

    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Prefer physical private IPv4 hints over VPN adapters and public addresses in pairing links.
    pub fn direct_hints(&self) -> Vec<String> {
        let mut addrs: Vec<_> = self
            .endpoint_addr()
            .ip_addrs()
            .copied()
            .filter(|a| {
                self.config.bind_loopback_only || crate::p2p_boost::is_usable_physical_ip(a.ip())
            })
            .collect();
        addrs.sort_by_key(|a| match a.ip() {
            IpAddr::V4(ip) if ip.is_private() => 0,
            IpAddr::V4(_) => 1,
            IpAddr::V6(_) => 2,
        });
        addrs.into_iter().map(|a| a.to_string()).collect()
    }

    pub fn config(&self) -> &TransportConfig {
        &self.config
    }

    /// Wait until connected to at least one configured relay server (skip in loopback/no-relay mode).
    pub async fn wait_online(&self, timeout: Duration) -> bool {
        if !self.config.allow_relay_fallback {
            return true;
        }
        tokio::time::timeout(timeout, self.endpoint.online())
            .await
            .is_ok()
    }

    /// Returns whether at least one home relay connection is currently established.
    pub fn is_relay_online(&self) -> bool {
        if !self.config.allow_relay_fallback {
            return false;
        }
        let mut watcher = self.endpoint.home_relay_status();
        watcher
            .get()
            .into_iter()
            .any(|status| status.is_connected())
    }

    /// Waits until the home relay online state differs from `current_online`, returning `Some(new_state)`,
    /// or `None` once the endpoint closes.
    pub async fn wait_relay_status_change(&self, current_online: bool) -> Option<bool> {
        if !self.config.allow_relay_fallback {
            self.endpoint.closed().await;
            return None;
        }
        let mut watcher = self.endpoint.home_relay_status();
        loop {
            let now_online = watcher
                .get()
                .into_iter()
                .any(|status| status.is_connected());
            if now_online != current_online {
                return Some(now_online);
            }
            if watcher.updated().await.is_err() {
                return None;
            }
        }
    }

    async fn next_handshake(&self) -> Result<Connection, TransportError> {
        let mut pending = self.handshakes.lock().await;
        loop {
            tokio::select! {
                biased;
                _ = self.endpoint.closed() => return Err(TransportError::EndpointClosed),
                Some(joined) = pending.join_next(), if !pending.is_empty() => {
                    return joined.map_err(|e| TransportError::Connection(format!("handshake task stopped: {e}")))?;
                }
                incoming = self.endpoint.accept(), if pending.len() < MAX_PENDING_HANDSHAKES => {
                    let incoming = incoming.ok_or(TransportError::EndpointClosed)?;
                    pending.spawn(async move {
                        tokio::time::timeout(Duration::from_secs(10), async { incoming.await })
                            .await
                            .map_err(|_| TransportError::Connection("incoming handshake timed out".into()))?
                            .map_err(|e| TransportError::Connection(format!("incoming handshake failed: {e}")))
                    });
                }
            }
        }
    }

    /// Accept the next incoming connection and enforce the Host Ed25519 allowlist.
    /// Returns `Err(TransportError::UnauthorizedPeer)` immediately if the connecting peer is rejected.
    pub async fn accept_once(&self) -> Result<AetherConnection, TransportError> {
        let conn = loop {
            let conn = self.next_handshake().await?;
            if conn.alpn() != pairing::ALPN {
                break conn;
            }
            if let Some(inbox) = self.pairing_inbox() {
                let peer = conn.remote_id().to_string();
                let known = self
                    .inbound
                    .read()
                    .is_ok_and(|g| g.ids.iter().any(|id| id.eq_ignore_ascii_case(&peer)));
                inbox.receive(conn, known);
            } else {
                conn.close(0u32.into(), b"disabled");
            }
        };
        let peer_id = conn.remote_id();

        // Serialize admission with removal, including incomplete app handshakes.
        let mut guard = self
            .inbound
            .write()
            .map_err(|_| TransportError::UnauthorizedPeer(peer_id.to_string()))?;
        let mut live_cfg = self.config.clone();
        live_cfg.allowed_peer_ids.clone_from(&guard.ids);
        if let Err(err) = verify_peer_allowed(&live_cfg, &peer_id.to_string()) {
            warn!(peer = %peer_id, "rejecting unauthorized peer connection");
            conn.close(
                VarInt::from_u32(CLOSE_CODE_UNAUTHORIZED),
                b"unauthorized peer",
            );
            return Err(err);
        }

        guard
            .connections
            .retain(|weak| weak.upgrade().is_some_and(|c| c.close_reason().is_none()));
        guard.connections.push(conn.weak_handle());
        drop(guard);
        debug!(peer = %peer_id, "accepted authorized peer connection");
        self.track_active_peer(&conn);
        Ok(AetherConnection::new(
            conn,
            self.secret_key.clone(),
            self.config.clone(),
        ))
    }

    /// A failed handshake or a rejected peer affects only that connection. The listener
    /// must survive both cases, including while another desktop session is active.
    pub async fn accept_authorized(&self) -> Result<AetherConnection, TransportError> {
        loop {
            match self.accept_once().await {
                Ok(conn) => return Ok(conn),
                Err(TransportError::UnauthorizedPeer(_)) => continue,
                Err(TransportError::Connection(reason)) => {
                    debug!(%reason, "discarded failed incoming handshake");
                    tokio::task::yield_now().await;
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Dial a remote Host endpoint for a desktop session, advertising `ALPN_AETHER_V2` with
    /// zero-RTT TLS 1.3 ALPN fallback to legacy `ALPN_AETHER_V1` for older Hosts.
    pub async fn connect(
        &self,
        addr: impl Into<EndpointAddr>,
    ) -> Result<AetherConnection, TransportError> {
        if self.config.legacy_v1_alpn_only {
            return self.connect_with_alpn(addr, ALPN_AETHER_V1).await;
        }
        let mut target: EndpointAddr = addr.into();
        if let Some(active_url) = self.active_relay_url() {
            target = self.peer_addr_with_relay(&target, &active_url);
        }
        let opts = iroh::endpoint::ConnectOptions::new()
            .with_additional_alpns(vec![ALPN_AETHER_V1.to_vec()]);
        let conn = self
            .endpoint
            .connect_with_opts(target, ALPN_AETHER_V2, opts)
            .await
            .map_err(|e| TransportError::Connection(format!("connect failed: {e}")))?
            .await
            .map_err(|e| TransportError::Connection(format!("connect handshake failed: {e}")))?;
        self.track_active_peer(&conn);
        Ok(AetherConnection::new(
            conn,
            self.secret_key.clone(),
            self.config.clone(),
        ))
    }

    /// Dial a remote Host endpoint using `ALPN_AETHER_TUNNEL_V1` (headless port forward / exec / PTY / files).
    pub async fn connect_tunnel(
        &self,
        addr: impl Into<EndpointAddr>,
    ) -> Result<AetherConnection, TransportError> {
        self.connect_with_alpn(addr, ALPN_AETHER_TUNNEL_V1).await
    }

    /// Dial a remote Host endpoint with an explicit QUIC ALPN protocol identifier.
    pub async fn connect_with_alpn(
        &self,
        addr: impl Into<EndpointAddr>,
        alpn: &[u8],
    ) -> Result<AetherConnection, TransportError> {
        let mut target: EndpointAddr = addr.into();
        if let Some(active_url) = self.active_relay_url() {
            target = self.peer_addr_with_relay(&target, &active_url);
        }
        let conn = self
            .endpoint
            .connect(target, alpn)
            .await
            .map_err(|e| TransportError::Connection(format!("connect failed: {e}")))?;
        self.track_active_peer(&conn);
        Ok(AetherConnection::new(
            conn,
            self.secret_key.clone(),
            self.config.clone(),
        ))
    }

    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

/// Authorized bidirectional QUIC connection exposing AetherDesk's isolated channels.
///
/// Always carries an `iroh` baseline connection (Relay or LAN) for 0 ms startup & hot failover,
/// and seamlessly promotes traffic onto a self-built physical-NIC-pinned `noq` direct QUIC link
/// (`DirectQuicLink`) whenever OS-level TUN-bypass hole-punching succeeds.
#[derive(Clone)]
pub struct AetherConnection {
    conn: Connection,
    local_secret: SecretKey,
    config: TransportConfig,
    direct: Arc<RwLock<Option<Arc<DirectQuicLink>>>>,
    direct_notify: Arc<Notify>,
    video_frames_sent: Arc<AtomicU64>,
    video_bytes_sent: Arc<AtomicU64>,
}

impl AetherConnection {
    fn new(conn: Connection, local_secret: SecretKey, config: TransportConfig) -> Self {
        Self {
            conn,
            local_secret,
            config,
            direct: Arc::new(RwLock::new(None)),
            direct_notify: Arc::new(Notify::new()),
            video_frames_sent: Arc::new(AtomicU64::new(0)),
            video_bytes_sent: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Number of encoded video frames whose transport write completed on this connection
    /// (stays 0 for headless tunnel-only sessions that never send video). This is a relaxed
    /// telemetry counter for observability, not a synchronization primitive.
    pub fn video_frames_sent(&self) -> u64 {
        self.video_frames_sent.load(Ordering::Relaxed)
    }

    /// Total encoded video payload bytes (frame payload only, excluding FEC/QUIC/network overhead)
    /// whose transport write completed on this connection. Relaxed telemetry counter; it does not
    /// prove peer-side decode or display.
    pub fn video_bytes_sent(&self) -> u64 {
        self.video_bytes_sent.load(Ordering::Relaxed)
    }

    pub fn remote_id(&self) -> EndpointId {
        self.conn.remote_id()
    }

    pub fn local_secret_key(&self) -> &SecretKey {
        &self.local_secret
    }

    pub fn is_loopback_only(&self) -> bool {
        self.config.bind_loopback_only
    }

    /// Attach a verified OS-kernel TUN-bypass direct `noq` QUIC link, immediately promoting all
    /// subsequent streams/datagrams and spawning a close-watchdog for zero-drop failover back to
    /// the baseline `iroh` link if the direct UDP path ever drops.
    pub fn attach_direct_link(&self, link: DirectQuicLink) {
        let remote_addr = link.remote_addr;
        let local_addr = link.local_addr;
        let rtt_ms = link
            .conn
            .rtt(noq::PathId::ZERO)
            .unwrap_or_default()
            .as_secs_f32()
            * 1000.0;
        let arc_link = Arc::new(link);
        let prev = {
            if let Ok(mut g) = self.direct.write() {
                if self.is_closed() {
                    arc_link
                        .conn
                        .close(noq::VarInt::from_u32(0), b"session ended");
                    arc_link
                        .endpoint
                        .close(noq::VarInt::from_u32(0), b"session ended");
                    return;
                }
                g.replace(Arc::clone(&arc_link))
            } else {
                None
            }
        };
        if let Some(old) = prev {
            old.conn.close(noq::VarInt::from_u32(0), b"replaced");
            old.endpoint.close(noq::VarInt::from_u32(0), b"replaced");
        }
        self.direct_notify.notify_waiters();
        info!(
            peer = %self.conn.remote_id(),
            %local_addr,
            %remote_addr,
            rtt_ms,
            "promoted AetherConnection to direct physical-NIC QUIC link"
        );

        let slot = Arc::clone(&self.direct);
        let notify = Arc::clone(&self.direct_notify);
        let watched = Arc::clone(&arc_link);
        let peer_id = self.conn.remote_id();
        // The promoted socket is only valid for this baseline connection.
        // Transport-level removal may close iroh before the ACL sweep runs.
        let baseline_closed = self.conn.weak_handle().closed();
        tokio::spawn(async move {
            let reason = tokio::select! {
                reason = watched.conn.closed() => Some(reason),
                _ = baseline_closed => {
                    watched.conn.close(noq::VarInt::from_u32(0), b"session ended");
                    None
                }
            };
            let cleared = if let Ok(mut g) = slot.write() {
                if g.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &watched)) {
                    *g = None;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            watched.endpoint.close(noq::VarInt::from_u32(0), b"closed");
            if cleared {
                notify.notify_waiters();
                warn!(
                    peer = %peer_id,
                    %remote_addr,
                    ?reason,
                    "direct physical-NIC QUIC link closed; seamlessly fell back to baseline iroh link"
                );
            }
        });
    }

    fn active_direct(&self) -> Option<Arc<DirectQuicLink>> {
        self.direct.read().ok().and_then(|g| g.clone())
    }

    fn clear_direct_if_same(&self, target: &Arc<DirectQuicLink>) {
        if let Ok(mut g) = self.direct.write() {
            if g.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, target)) {
                *g = None;
            }
        }
        self.direct_notify.notify_waiters();
    }

    pub fn has_direct_link(&self) -> bool {
        self.active_direct().is_some()
    }

    /// Resolves once [`Self::has_direct_link`] differs from `had_direct` (used to seamlessly
    /// migrate long-lived streams like `ReliableInput` onto a newly promoted direct QUIC link).
    pub async fn wait_direct_link_changed(&self, had_direct: bool) {
        loop {
            let notified = self.direct_notify.notified();
            tokio::pin!(notified);
            if self.has_direct_link() != had_direct {
                return;
            }
            notified.await;
        }
    }

    pub fn direct_remote_addr(&self) -> Option<SocketAddr> {
        self.active_direct().map(|d| d.remote_addr)
    }

    /// Negotiated QUIC ALPN bytes (`ALPN_AETHER_V2`, `ALPN_AETHER_V1`, or `ALPN_AETHER_TUNNEL_V1`).
    pub fn alpn(&self) -> &[u8] {
        self.conn.alpn()
    }

    /// Returns `true` when this connection negotiated extensible `ALPN_AETHER_V2` framing
    /// (skippable `[0xAE, 0x01]` control envelopes, version-range negotiation, and feature bits).
    pub fn uses_control_envelope(&self) -> bool {
        self.conn.alpn() == ALPN_AETHER_V2
    }

    /// True if this connection was negotiated on the headless tunnel ALPN (`aether-tunnel/1`).
    pub fn is_tunnel(&self) -> bool {
        self.conn.alpn() == ALPN_AETHER_TUNNEL_V1
    }

    /// Open a raw multiplexed bidirectional QUIC stream (prefers upgraded direct physical-NIC QUIC
    /// link with instant transparent fallback to baseline `iroh`).
    pub async fn open_raw_bi(&self) -> Result<(SendStream, RecvStream), TransportError> {
        if let Some(d) = self.active_direct() {
            match d.conn.open_bi().await {
                Ok((s, r)) => return Ok((SendStream::Direct(s), RecvStream::Direct(r))),
                Err(e) => {
                    debug!(error = %e, "direct QUIC open_bi failed; falling back to baseline iroh");
                    self.clear_direct_if_same(&d);
                }
            }
        }
        self.open_baseline_bi().await
    }

    /// Open a bidirectional stream strictly on the baseline `iroh` connection (used for initial
    /// control-plane signaling such as `DirectUpgrade` exchange).
    pub async fn open_baseline_bi(&self) -> Result<(SendStream, RecvStream), TransportError> {
        let (s, r) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| TransportError::Stream(format!("open_bi failed: {e}")))?;
        Ok((SendStream::Iroh(s), RecvStream::Iroh(r)))
    }

    /// Accept the next raw multiplexed bidirectional QUIC stream from EITHER the baseline `iroh`
    /// connection OR an upgraded direct physical-NIC QUIC link (100% cancel-safe).
    pub async fn accept_raw_bi(&self) -> Result<(SendStream, RecvStream), TransportError> {
        loop {
            let notified = self.direct_notify.notified();
            tokio::pin!(notified);
            let direct = self.active_direct();
            match direct {
                Some(d) => {
                    tokio::select! {
                        res = d.conn.accept_bi() => match res {
                            Ok((s, r)) => return Ok((SendStream::Direct(s), RecvStream::Direct(r))),
                            Err(_) => {
                                self.clear_direct_if_same(&d);
                                continue;
                            }
                        },
                        res = self.conn.accept_bi() => {
                            let (s, r) = res.map_err(|e| TransportError::Stream(format!("accept_bi failed: {e}")))?;
                            return Ok((SendStream::Iroh(s), RecvStream::Iroh(r)));
                        }
                        _ = &mut notified => continue,
                    }
                }
                None => {
                    tokio::select! {
                        res = self.conn.accept_bi() => {
                            let (s, r) = res.map_err(|e| TransportError::Stream(format!("accept_bi failed: {e}")))?;
                            return Ok((SendStream::Iroh(s), RecvStream::Iroh(r)));
                        }
                        _ = &mut notified => continue,
                    }
                }
            }
        }
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        // Shut admission before taking the slot so a concurrent upgrade cannot reattach.
        self.conn.close(VarInt::from_u32(code), reason);
        if let Ok(mut g) = self.direct.write() {
            if let Some(d) = g.take() {
                d.conn.close(noq::VarInt::from_u32(code), reason);
                d.endpoint.close(noq::VarInt::from_u32(code), reason);
            }
        }
        self.direct_notify.notify_waiters();
    }

    pub async fn closed(&self) {
        let _ = self.conn.closed().await;
    }

    /// Non-blocking check whether the baseline connection has already closed.
    pub fn is_closed(&self) -> bool {
        self.conn.close_reason().is_some()
    }

    /// Close and detach only the upgraded direct physical-NIC QUIC link, keeping the baseline
    /// `iroh` connection alive. Returns `true` when a direct link was attached. Used by route
    /// failover to exercise clean failback without tearing down the whole session.
    pub fn detach_direct_link(&self, reason: &[u8]) -> bool {
        let taken = if let Ok(mut g) = self.direct.write() {
            g.take()
        } else {
            None
        };
        self.direct_notify.notify_waiters();
        match taken {
            Some(d) => {
                d.conn.close(noq::VarInt::from_u32(0), reason);
                d.endpoint.close(noq::VarInt::from_u32(0), reason);
                true
            }
            None => false,
        }
    }

    /// If the remote peer explicitly closed the QUIC connection at the application layer
    /// (e.g. Host "Force Disconnect" with code `0` or `CLOSE_CODE_UNAUTHORIZED`), returns
    /// `Some((error_code, reason_utf8))`. Transport timeouts and network drops return `None`.
    pub fn application_close_reason(&self) -> Option<(u32, String)> {
        match self.conn.close_reason()? {
            iroh::endpoint::ConnectionError::ApplicationClosed(app) => Some((
                app.error_code.into_inner() as u32,
                String::from_utf8_lossy(&app.reason).into_owned(),
            )),
            _ => None,
        }
    }

    /// Snapshot live path mode (DirectP2p vs RelayFallback), RTT, recommended delivery mode, and MTU.
    pub fn link_metrics(&self, packet_loss_pct: f32) -> LinkMetrics {
        if let Some(d) = self.active_direct() {
            return LinkMetrics {
                path_mode: PathMode::DirectP2p,
                delivery_mode: VideoDeliveryMode::P2pDatagramFec,
                rtt_ms: d
                    .conn
                    .rtt(noq::PathId::ZERO)
                    .unwrap_or_default()
                    .as_secs_f32()
                    * 1000.0,
                packet_loss_pct,
                max_datagram_bytes: d.conn.max_datagram_size().unwrap_or(1184),
            };
        }

        let paths = self.conn.paths();
        let selected = paths
            .iter()
            .find(|p| p.is_selected())
            .or_else(|| paths.iter().find(|p| p.is_ip()))
            .or_else(|| paths.iter().next());

        let (path_mode, rtt_ms) = match selected {
            Some(path) => {
                let mode = if path.is_ip() {
                    PathMode::DirectP2p
                } else {
                    PathMode::RelayFallback
                };
                (mode, path.rtt().as_secs_f32() * 1000.0)
            }
            None => (PathMode::RelayFallback, 0.0),
        };

        LinkMetrics {
            path_mode,
            delivery_mode: delivery_mode_for_path(path_mode),
            rtt_ms,
            packet_loss_pct,
            max_datagram_bytes: self.conn.max_datagram_size().unwrap_or(1184),
        }
    }

    /// Returns the peer's direct IP address when a direct IP P2P path is selected or active
    /// (used by P2 Direct Encrypted Bulk TCP Bypass to dial the exact reachable peer IP).
    pub fn direct_remote_ip(&self) -> Option<IpAddr> {
        if let Some(d) = self.active_direct() {
            return Some(d.remote_addr.ip());
        }
        let paths = self.conn.paths();
        let ip_path = paths
            .iter()
            .find(|p| p.is_selected() && p.is_ip())
            .or_else(|| paths.iter().find(|p| p.is_ip()))?;
        match ip_path.remote_addr() {
            TransportAddr::Ip(sock) => Some(sock.ip()),
            _ => None,
        }
    }

    /// Returns `true` when the active direct IP path connects over loopback (`127.0.0.1` / `::1`).
    pub fn is_loopback_direct(&self) -> bool {
        self.direct_remote_ip().is_some_and(|ip| ip.is_loopback())
    }

    /// Open the primary bidirectional Control Stream (Viewer side, always anchored on baseline `iroh`
    /// so control signaling survives any direct UDP path rebind or failover).
    pub async fn open_control_stream(&self) -> Result<ControlChannel, TransportError> {
        let (send, recv) = self.open_baseline_bi().await?;
        // Prioritize Control (DirectUpgradeOffer, RequestKeyframe PLI, Telemetry) above video
        // frames so signaling never queues behind large 4K IDR frames on slow relays.
        let _ = send.set_priority(30);
        Ok(ControlChannel {
            sender: ControlSender {
                send,
                use_envelope: self.uses_control_envelope(),
            },
            receiver: ControlReceiver { recv },
        })
    }

    /// Accept the primary bidirectional Control Stream (Host side).
    pub async fn accept_control_stream(&self) -> Result<ControlChannel, TransportError> {
        let (send, recv) = self
            .conn
            .accept_bi()
            .await
            .map_err(|e| TransportError::Stream(format!("accept_bi control failed: {e}")))?;
        let send = SendStream::Iroh(send);
        let _ = send.set_priority(30);
        Ok(ControlChannel {
            sender: ControlSender {
                send,
                use_envelope: self.uses_control_envelope(),
            },
            receiver: ControlReceiver {
                recv: RecvStream::Iroh(recv),
            },
        })
    }

    async fn open_uni_preferred(&self) -> Result<SendStream, TransportError> {
        if let Some(d) = self.active_direct() {
            match d.conn.open_uni().await {
                Ok(s) => return Ok(SendStream::Direct(s)),
                Err(e) => {
                    debug!(error = %e, "direct QUIC open_uni failed; falling back to baseline iroh");
                    self.clear_direct_if_same(&d);
                }
            }
        }
        let s = self
            .conn
            .open_uni()
            .await
            .map_err(|e| TransportError::Stream(format!("open_uni failed: {e}")))?;
        Ok(SendStream::Iroh(s))
    }

    fn send_datagram_preferred(&self, wire: Bytes) -> Result<(), TransportError> {
        if let Some(d) = self.active_direct() {
            if d.conn.send_datagram(wire.clone()).is_ok() {
                return Ok(());
            }
        }
        self.conn
            .send_datagram(wire)
            .map_err(|e| TransportError::Datagram(format!("send datagram failed: {e}")))
    }

    fn max_datagram_size_preferred(&self) -> Option<usize> {
        if let Some(d) = self.active_direct() {
            if let Some(sz) = d.conn.max_datagram_size() {
                return Some(sz);
            }
        }
        self.conn.max_datagram_size()
    }

    fn send_many_datagrams_preferred(&self, packets: &[Bytes]) -> Result<usize, String> {
        if let Some(d) = self.active_direct() {
            let mut sent = 0usize;
            for pkt in packets {
                if d.conn.send_datagram(pkt.clone()).is_ok() {
                    sent += 1;
                } else {
                    break;
                }
            }
            if sent == packets.len() {
                return Ok(sent);
            }
            return finish_partial_datagram_send(packets, sent, |remaining| {
                self.conn
                    .send_many_datagrams(remaining)
                    .map_err(|e| e.to_string())
            });
        }
        self.conn
            .send_many_datagrams(packets)
            .map_err(|e| e.to_string())
    }

    /// Open the dedicated ordered Reliable Input unidirectional stream (Viewer side), preferring
    /// an active direct physical-NIC QUIC link with transparent fallback to baseline `iroh`.
    pub async fn open_reliable_input_stream(&self) -> Result<ReliableInputSender, TransportError> {
        let mut send = self.open_uni_preferred().await?;
        let _ = send.set_priority(20); // Input always has highest scheduling priority.
        send.write_all(&[StreamKind::ReliableInput as u8])
            .await
            .map_err(|e| TransportError::Stream(format!("write input header failed: {e}")))?;
        Ok(ReliableInputSender { send })
    }

    /// Accept the next raw unidirectional QUIC stream from EITHER baseline `iroh` OR upgraded
    /// direct physical-NIC QUIC (100% cancel-safe for `tokio::select!`).
    pub async fn accept_raw_uni(&self) -> Result<RecvStream, TransportError> {
        loop {
            let notified = self.direct_notify.notified();
            tokio::pin!(notified);
            let direct = self.active_direct();
            match direct {
                Some(d) => {
                    tokio::select! {
                        res = d.conn.accept_uni() => match res {
                            Ok(r) => return Ok(RecvStream::Direct(r)),
                            Err(_) => {
                                self.clear_direct_if_same(&d);
                                continue;
                            }
                        },
                        res = self.conn.accept_uni() => {
                            let r = res.map_err(|e| TransportError::Stream(format!("accept_uni failed: {e}")))?;
                            return Ok(RecvStream::Iroh(r));
                        }
                        _ = &mut notified => continue,
                    }
                }
                None => {
                    tokio::select! {
                        res = self.conn.accept_uni() => {
                            let r = res.map_err(|e| TransportError::Stream(format!("accept_uni failed: {e}")))?;
                            return Ok(RecvStream::Iroh(r));
                        }
                        _ = &mut notified => continue,
                    }
                }
            }
        }
    }

    /// Accept the next incoming unidirectional stream and dispatch by leading `StreamKind` byte.
    pub async fn accept_uni_channel(&self) -> Result<IncomingUniChannel, TransportError> {
        let recv = self.accept_raw_uni().await?;
        read_uni_channel(recv).await
    }

    /// Record a frame after its transport write succeeded. Relaxed atomics are sufficient because
    /// these counters are observability metrics, not ordering/synchronization guards.
    fn record_video_sent(&self, payload_bytes: u64) {
        self.video_frames_sent.fetch_add(1, Ordering::Relaxed);
        self.video_bytes_sent
            .fetch_add(payload_bytes, Ordering::Relaxed);
    }

    /// Construct a Route A2 dual-track video sender bound to this dual-path connection.
    pub fn video_sender(&self) -> DualTrackVideoSender {
        let (keyframe_epoch_tx, _) = tokio::sync::watch::channel(0u64);
        DualTrackVideoSender {
            conn: self.clone(),
            fec: FecEncoder::new(self.config.fec),
            datagram_scratch: Vec::with_capacity(64),
            active_moq_cancel: None,
            keyframe_epoch_tx,
            inflight_moq: Arc::new(tokio::sync::Semaphore::new(MOQ_MAX_INFLIGHT_FRAMES)),
            runtime: Arc::new(VideoSenderRuntime::default()),
        }
    }

    /// Send a lossless RGB dirty-rect still refinement frame on a low-priority unidirectional stream.
    pub async fn send_still_refinement(
        &self,
        frame: &StillRefinementFrame,
    ) -> Result<(), TransportError> {
        let payload = encode_payload(frame)?;
        if payload.len() > MAX_MEDIA_STREAM_FRAME_BYTES {
            return Err(TransportError::Protocol(ProtocolError::FrameTooLarge {
                limit: MAX_MEDIA_STREAM_FRAME_BYTES,
                actual: payload.len(),
            }));
        }

        let mut send = self.open_uni_preferred().await?;
        let _ = send.set_priority(1); // Lower priority than interactive input and active motion video.

        let mut framed = BytesMut::with_capacity(1 + 4 + payload.len());
        framed.put_u8(StreamKind::StillRefinement as u8);
        framed.put_u32(payload.len() as u32);
        framed.put_slice(&payload);

        send.write_all(&framed)
            .await
            .map_err(|e| TransportError::Stream(format!("write still refinement failed: {e}")))?;
        send.finish()
            .map_err(|e| TransportError::Stream(format!("finish still refinement failed: {e}")))?;
        Ok(())
    }

    /// Transmit an unreliable high-frequency pointer update via QUIC datagram.
    pub fn send_pointer_move(
        &self,
        sequence: u32,
        timestamp_us: u64,
        pointer: &PointerMoveDatagram,
    ) -> Result<(), TransportError> {
        let header = DatagramHeader {
            kind: DatagramKind::PointerMove,
            flags: 0,
            sequence,
            timestamp_us,
        };
        let wire = encode_datagram_payload(header, pointer)?;
        self.send_datagram_preferred(wire)
    }

    /// Transmit an OWD/RTT probe via QUIC datagram.
    pub fn send_ping_probe(
        &self,
        sequence: u32,
        timestamp_us: u64,
        probe: &PingProbePayload,
    ) -> Result<(), TransportError> {
        let header = DatagramHeader {
            kind: DatagramKind::PingProbe,
            flags: 0,
            sequence,
            timestamp_us,
        };
        let wire = encode_datagram_payload(header, probe)?;
        self.send_datagram_preferred(wire)
    }

    /// Transmit a low-latency self-contained encoded audio frame via QUIC datagram.
    pub fn send_audio_frame(
        &self,
        sequence: u32,
        timestamp_us: u64,
        payload: &[u8],
    ) -> Result<(), TransportError> {
        let header = DatagramHeader {
            kind: DatagramKind::AudioFrame,
            flags: 0,
            sequence,
            timestamp_us,
        };
        let mut buf =
            BytesMut::with_capacity(aether_protocol::wire::DATAGRAM_HEADER_LEN + payload.len());
        header.encode(&mut buf);
        buf.extend_from_slice(payload);
        self.send_datagram_preferred(buf.freeze())
    }

    /// Receive the next raw QUIC datagram from EITHER baseline `iroh` OR upgraded direct QUIC.
    pub async fn read_datagram(&self) -> Result<Bytes, TransportError> {
        loop {
            let notified = self.direct_notify.notified();
            tokio::pin!(notified);
            let direct = self.active_direct();
            match direct {
                Some(d) => {
                    tokio::select! {
                        res = d.conn.read_datagram() => match res {
                            Ok(b) => return Ok(b),
                            Err(_) => {
                                self.clear_direct_if_same(&d);
                                continue;
                            }
                        },
                        res = self.conn.read_datagram() => {
                            return res.map_err(|e| TransportError::Datagram(format!("read datagram failed: {e}")));
                        }
                        _ = &mut notified => continue,
                    }
                }
                None => {
                    tokio::select! {
                        res = self.conn.read_datagram() => {
                            return res.map_err(|e| TransportError::Datagram(format!("read datagram failed: {e}")));
                        }
                        _ = &mut notified => continue,
                    }
                }
            }
        }
    }

    /// Receive a batch of QUIC datagrams in arrival order under one lock hold.
    pub async fn read_many_datagrams(&self, out: &mut [Bytes]) -> Result<usize, TransportError> {
        if out.is_empty() {
            return Ok(0);
        }
        let first = self.read_datagram().await?;
        out[0] = first;
        Ok(1)
    }
}

/// Bidirectional framed channel for reliable [`ControlMessage`] traffic.
pub struct ControlChannel {
    pub sender: ControlSender,
    pub receiver: ControlReceiver,
}

impl ControlChannel {
    pub fn split(self) -> (ControlSender, ControlReceiver) {
        (self.sender, self.receiver)
    }

    pub async fn send(&mut self, msg: &ControlMessage) -> Result<(), TransportError> {
        self.sender.send(msg).await
    }

    pub async fn recv(&mut self) -> Result<Option<ControlMessage>, TransportError> {
        self.receiver.recv().await
    }
}

pub struct ControlSender {
    send: SendStream,
    use_envelope: bool,
}

impl ControlSender {
    pub async fn send(&mut self, msg: &ControlMessage) -> Result<(), TransportError> {
        let framed = if self.use_envelope {
            encode_control_envelope_framed(msg)?
        } else {
            encode_framed(msg)?
        };
        self.send
            .write_all(&framed)
            .await
            .map_err(|e| TransportError::Stream(format!("control write failed: {e}")))
    }

    /// Write pre-encoded framed bytes directly onto the control stream (used by compatibility
    /// tests to inject synthetic future control envelopes).
    pub async fn send_raw_framed(&mut self, framed: &[u8]) -> Result<(), TransportError> {
        self.send
            .write_all(framed)
            .await
            .map_err(|e| TransportError::Stream(format!("control raw write failed: {e}")))
    }

    pub fn finish(&mut self) -> Result<(), TransportError> {
        self.send
            .finish()
            .map_err(|e| TransportError::Stream(format!("control finish failed: {e}")))
    }
}

pub struct ControlReceiver {
    recv: RecvStream,
}

impl ControlReceiver {
    pub async fn recv(&mut self) -> Result<Option<ControlMessage>, TransportError> {
        loop {
            let Some(payload) =
                read_length_prefixed(&mut self.recv, MAX_CONTROL_FRAME_BYTES).await?
            else {
                return Ok(None);
            };
            match decode_control_frame(&payload)? {
                DecodedControlFrame::Message(msg) => return Ok(Some(msg)),
                DecodedControlFrame::SkippedUnknown {
                    msg_kind,
                    payload_len,
                } => {
                    debug!(
                        msg_kind,
                        payload_len,
                        "skipping unknown non-critical control frame for forward compatibility"
                    );
                }
            }
        }
    }
}

/// Dedicated ordered stream for reliable mouse button, wheel, HID key, and `ReleaseAllKeys` events.
pub struct ReliableInputSender {
    send: SendStream,
}

impl ReliableInputSender {
    pub fn is_direct(&self) -> bool {
        matches!(self.send, SendStream::Direct(_))
    }

    pub async fn send(&mut self, event: &ReliableInputEvent) -> Result<(), TransportError> {
        let framed = encode_framed(event)?;
        self.send
            .write_all(&framed)
            .await
            .map_err(|e| TransportError::Stream(format!("reliable input write failed: {e}")))
    }

    pub fn finish(&mut self) -> Result<(), TransportError> {
        self.send
            .finish()
            .map_err(|e| TransportError::Stream(format!("reliable input finish failed: {e}")))
    }
}

pub struct ReliableInputReceiver {
    recv: RecvStream,
}

impl ReliableInputReceiver {
    pub async fn recv(&mut self) -> Result<Option<ReliableInputEvent>, TransportError> {
        let Some(payload) = read_length_prefixed(&mut self.recv, MAX_CONTROL_FRAME_BYTES).await?
        else {
            return Ok(None);
        };
        Ok(Some(decode_payload(&payload)?))
    }
}

/// Dispatched incoming unidirectional QUIC channel.
pub enum IncomingUniChannel {
    ReliableInput(ReliableInputReceiver),
    VideoFrame {
        header: VideoFrameHeader,
        payload: Bytes,
    },
    /// A superseded MoQ frame stream was reset by the sender to avoid stale backlog.
    CancelledVideoFrame,
    StillRefinement(StillRefinementFrame),
}

const MOQ_MAX_INFLIGHT_FRAMES: usize = 4;
const EPOCH_TIMESTAMP_THRESHOLD_US: u64 = 1_000_000_000_000;
const MIN_KEYFRAME_PERMIT_WAIT_MS: u64 = 100;

/// Sender-side outcome for one encoded video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameDisposition {
    /// Frame was handed to the datagram or MoQ stream transport.
    Sent,
    /// Frame exceeded `TransportConfig.max_frame_age_ms` before sending.
    DroppedStale,
    /// A non-keyframe was dropped because the bounded MoQ queue was full or its datagram send failed.
    DroppedBackpressure,
    /// A prior drop triggered loss recovery and non-keyframes wait for the next IDR.
    SkippedAwaitingKeyframe,
}

/// Diagnostic summary returned after transmitting one video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendFrameReport {
    pub delivery_mode: VideoDeliveryMode,
    pub datagrams_sent: usize,
    pub cancelled_previous_stream: bool,
    pub disposition: FrameDisposition,
}

impl SendFrameReport {
    fn delivered(
        delivery_mode: VideoDeliveryMode,
        datagrams_sent: usize,
        cancelled_previous_stream: bool,
    ) -> Self {
        Self {
            delivery_mode,
            datagrams_sent,
            cancelled_previous_stream,
            disposition: FrameDisposition::Sent,
        }
    }

    fn skipped(delivery_mode: VideoDeliveryMode, disposition: FrameDisposition) -> Self {
        Self {
            delivery_mode,
            datagrams_sent: 0,
            cancelled_previous_stream: false,
            disposition,
        }
    }
}

/// Lock-free diagnostics exposed to the Host's queue/backpressure telemetry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VideoSenderStats {
    pub inflight_moq: usize,
    pub peak_inflight_moq: usize,
    pub stale_dropped: u64,
    pub backpressure_dropped: u64,
    pub awaiting_keyframe_skipped: u64,
    pub permit_wait_total_us: u64,
    pub permit_wait_max_us: u64,
    pub keyframe_resets: u64,
}

#[derive(Debug, Default)]
struct VideoSenderRuntime {
    inflight_moq: AtomicUsize,
    peak_inflight_moq: AtomicUsize,
    stale_dropped: AtomicU64,
    backpressure_dropped: AtomicU64,
    awaiting_keyframe_skipped: AtomicU64,
    permit_wait_total_us: AtomicU64,
    permit_wait_max_us: AtomicU64,
    keyframe_resets: AtomicU64,
    /// Gate token: `0` means open; `epoch + 1` means P-frames wait for the keyframe of `epoch`.
    /// A newer epoch raises the token, so an older keyframe cannot clear the newer keyframe's gate.
    awaiting_keyframe: AtomicU64,
}

impl VideoSenderRuntime {
    fn mark_awaiting_keyframe(&self, epoch: u64) {
        self.awaiting_keyframe
            .fetch_max(epoch.wrapping_add(1), Ordering::AcqRel);
    }

    fn clear_awaiting_keyframe(&self, epoch: u64) {
        let _ = self.awaiting_keyframe.compare_exchange(
            epoch.wrapping_add(1),
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn clear_awaiting_keyframe_up_to(&self, epoch: u64) {
        let target = epoch.wrapping_add(1);
        let mut current = self.awaiting_keyframe.load(Ordering::Acquire);
        while current != 0 && current <= target {
            match self.awaiting_keyframe.compare_exchange_weak(
                current,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
    }

    fn is_awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe.load(Ordering::Acquire) != 0
    }

    fn record_awaiting_keyframe_skip(&self) {
        self.awaiting_keyframe_skipped
            .fetch_add(1, Ordering::Relaxed);
    }

    fn record_permit_wait(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u64::MAX as u128) as u64;
        self.permit_wait_total_us.fetch_add(us, Ordering::Relaxed);
        self.permit_wait_max_us.fetch_max(us, Ordering::Relaxed);
    }

    fn mark_inflight(&self, delta: isize) {
        if delta > 0 {
            let now = self
                .inflight_moq
                .fetch_add(delta as usize, Ordering::Relaxed)
                + delta as usize;
            self.peak_inflight_moq.fetch_max(now, Ordering::Relaxed);
        } else {
            self.inflight_moq
                .fetch_sub((-delta) as usize, Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> VideoSenderStats {
        VideoSenderStats {
            inflight_moq: self.inflight_moq.load(Ordering::Relaxed),
            peak_inflight_moq: self.peak_inflight_moq.load(Ordering::Relaxed),
            stale_dropped: self.stale_dropped.load(Ordering::Relaxed),
            backpressure_dropped: self.backpressure_dropped.load(Ordering::Relaxed),
            awaiting_keyframe_skipped: self.awaiting_keyframe_skipped.load(Ordering::Relaxed),
            permit_wait_total_us: self.permit_wait_total_us.load(Ordering::Relaxed),
            permit_wait_max_us: self.permit_wait_max_us.load(Ordering::Relaxed),
            keyframe_resets: self.keyframe_resets.load(Ordering::Relaxed),
        }
    }
}

struct InflightPermitGuard {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    runtime: Arc<VideoSenderRuntime>,
}

impl Drop for InflightPermitGuard {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            drop(permit);
            self.runtime.mark_inflight(-1);
        }
    }
}

fn current_epoch_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
        .min(u64::MAX as u128) as u64
}

fn frame_age_ms(timestamp_us: u64, now_us: u64) -> Option<f32> {
    if timestamp_us < EPOCH_TIMESTAMP_THRESHOLD_US || now_us < timestamp_us {
        return None;
    }
    Some((now_us - timestamp_us) as f32 / 1_000.0)
}

fn keyframe_permit_wait(max_frame_age_ms: u64) -> Duration {
    Duration::from_millis(
        max_frame_age_ms
            .saturating_mul(4)
            .max(MIN_KEYFRAME_PERMIT_WAIT_MS),
    )
}

/// Acquire a bounded in-flight MoQ slot.
///
/// Non-keyframes never wait: dropping a P-frame is cheaper than letting the
/// capture-to-send queue grow while the receiver must wait for an IDR anyway.
enum PermitError {
    Closed,
    Backpressure,
    Superseded,
}

fn keyframe_epoch_open(tx: &tokio::sync::watch::Sender<u64>, epoch: u64) -> bool {
    *tx.borrow() == epoch
}

async fn acquire_moq_permit(
    permits: &Arc<tokio::sync::Semaphore>,
    is_keyframe: bool,
    max_frame_age_ms: u64,
) -> Result<tokio::sync::OwnedSemaphorePermit, PermitError> {
    if is_keyframe {
        match tokio::time::timeout(
            keyframe_permit_wait(max_frame_age_ms),
            permits.clone().acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(PermitError::Closed),
            Err(_) => Err(PermitError::Backpressure),
        }
    } else {
        permits
            .clone()
            .try_acquire_owned()
            .map_err(|err| match err {
                tokio::sync::TryAcquireError::Closed => PermitError::Closed,
                tokio::sync::TryAcquireError::NoPermits => PermitError::Backpressure,
            })
    }
}

/// Bounded keyframe permit acquisition that wakes immediately if a newer keyframe
/// supersedes this epoch while it is waiting for a slot.
async fn acquire_moq_permit_for_epoch(
    permits: &Arc<tokio::sync::Semaphore>,
    is_keyframe: bool,
    max_frame_age_ms: u64,
    epoch_tx: &tokio::sync::watch::Sender<u64>,
    epoch: u64,
) -> Result<tokio::sync::OwnedSemaphorePermit, PermitError> {
    if !is_keyframe {
        return acquire_moq_permit(permits, false, max_frame_age_ms).await;
    }
    let mut epoch_rx = epoch_tx.subscribe();
    if *epoch_rx.borrow() != epoch {
        return Err(PermitError::Superseded);
    }
    let deadline = tokio::time::Instant::now() + keyframe_permit_wait(max_frame_age_ms);
    let acquire = permits.clone().acquire_owned();
    tokio::pin!(acquire);
    let permit = tokio::select! {
        biased;
        changed = epoch_rx.changed() => {
            let _ = changed;
            return Err(PermitError::Superseded);
        }
        _ = tokio::time::sleep_until(deadline) => {
            return if keyframe_epoch_open(epoch_tx, epoch) {
                Err(PermitError::Backpressure)
            } else {
                Err(PermitError::Superseded)
            };
        }
        res = &mut acquire => res.map_err(|_| PermitError::Closed)?,
    };
    if !keyframe_epoch_open(epoch_tx, epoch) {
        drop(permit);
        return Err(PermitError::Superseded);
    }
    Ok(permit)
}

/// Route A2 dual-track video transmitter:
/// - `P2pDatagramFec`: Zero-alloc adaptive SIMD Reed-Solomon FEC shards sent via batch QUIC datagrams;
/// - `RelayCancellableStream`: FEC disabled, each frame sent asynchronously on a prioritized
///   cancellable uni-stream so newer IDR keyframes immediately reset stale in-flight backlog.
pub struct DualTrackVideoSender {
    conn: AetherConnection,
    fec: FecEncoder,
    datagram_scratch: Vec<Bytes>,
    active_moq_cancel: Option<oneshot::Sender<()>>,
    keyframe_epoch_tx: tokio::sync::watch::Sender<u64>,
    inflight_moq: Arc<tokio::sync::Semaphore>,
    runtime: Arc<VideoSenderRuntime>,
}

impl DualTrackVideoSender {
    /// Send a single encoded video frame using the selected Route A2 delivery track.
    ///
    /// On Direct P2P links (`P2pDatagramFec`), keyframes and large inter-frames (`> 16 KiB`) use
    /// QUIC-paced cancellable per-frame streams over the same direct QUIC connection so Wi-Fi/WAN
    /// bursts never drop packets and stall the HEVC reference chain; small P-frames stay on
    /// FEC-protected QUIC datagrams with a minimum parity floor for zero-RTT local loss recovery.
    pub async fn send_frame(
        &mut self,
        mode: VideoDeliveryMode,
        desc: FecFrameDescriptor,
        encode_us: u32,
        payload: &[u8],
        observed_loss_pct: f32,
    ) -> Result<SendFrameReport, TransportError> {
        self.send_frame_bytes(
            mode,
            desc,
            encode_us,
            Bytes::copy_from_slice(payload),
            observed_loss_pct,
        )
        .await
    }

    /// Zero-copy `Bytes` overload avoiding an extra payload copy on MoQ stream transmission.
    pub async fn send_frame_bytes(
        &mut self,
        mode: VideoDeliveryMode,
        desc: FecFrameDescriptor,
        encode_us: u32,
        payload: Bytes,
        observed_loss_pct: f32,
    ) -> Result<SendFrameReport, TransportError> {
        const MAX_DATAGRAM_FEC_FRAME_BYTES: usize = 16 * 1024;
        let max_frame_age_ms = self.conn.config.max_frame_age_ms;
        if let Some(age_ms) = frame_age_ms(desc.timestamp_us, current_epoch_us()) {
            if max_frame_age_ms > 0 && !desc.is_keyframe && age_ms > max_frame_age_ms as f32 {
                self.runtime.stale_dropped.fetch_add(1, Ordering::Relaxed);
                let epoch = *self.keyframe_epoch_tx.borrow();
                self.runtime.mark_awaiting_keyframe(epoch);
                return Ok(SendFrameReport::skipped(
                    mode,
                    FrameDisposition::DroppedStale,
                ));
            }
        }
        if !desc.is_keyframe && self.runtime.is_awaiting_keyframe() {
            self.runtime.record_awaiting_keyframe_skip();
            return Ok(SendFrameReport::skipped(
                mode,
                FrameDisposition::SkippedAwaitingKeyframe,
            ));
        }
        let effective_mode = if mode == VideoDeliveryMode::P2pDatagramFec
            && payload.len() > MAX_DATAGRAM_FEC_FRAME_BYTES
        {
            VideoDeliveryMode::RelayCancellableStream
        } else {
            mode
        };

        match effective_mode {
            VideoDeliveryMode::P2pDatagramFec => {
                // Always attach light RS parity even on clean WAN links so a single stray UDP
                // drop never breaks the HEVC P-frame reference chain and stalls the decoder.
                let effective_loss = observed_loss_pct.max(10.0);
                self.fec.encode_frame_into(
                    desc,
                    &payload,
                    effective_loss,
                    self.conn.max_datagram_size_preferred(),
                    &mut self.datagram_scratch,
                )?;
                match self
                    .conn
                    .send_many_datagrams_preferred(&self.datagram_scratch)
                {
                    Ok(count) => {
                        if desc.is_keyframe {
                            // Advance the recovery epoch and cancel any lingering MoQ stream so
                            // switching back to P2P datagrams clears older awaiting-keyframe gates
                            // without allowing stale relay tasks to re-arm them.
                            let next_epoch = self.keyframe_epoch_tx.borrow().wrapping_add(1);
                            self.keyframe_epoch_tx.send_replace(next_epoch);
                            if self.runtime.inflight_moq.load(Ordering::Relaxed) > 0 {
                                self.runtime.keyframe_resets.fetch_add(1, Ordering::Relaxed);
                            }
                            if let Some(cancel_tx) = self.active_moq_cancel.take() {
                                let _ = cancel_tx.send(());
                            }
                            self.runtime.clear_awaiting_keyframe_up_to(next_epoch);
                        }
                        self.conn.record_video_sent(payload.len() as u64);
                        Ok(SendFrameReport::delivered(
                            VideoDeliveryMode::P2pDatagramFec,
                            count,
                            false,
                        ))
                    }
                    Err(e) => {
                        warn!(
                            error = %e,
                            frame_id = desc.frame_id,
                            bytes = payload.len(),
                            "datagram send failed; falling back to reliable MoQ frame stream"
                        );
                        if !desc.is_keyframe {
                            self.runtime
                                .backpressure_dropped
                                .fetch_add(1, Ordering::Relaxed);
                            let epoch = *self.keyframe_epoch_tx.borrow();
                            self.runtime.mark_awaiting_keyframe(epoch);
                            return Ok(SendFrameReport::skipped(
                                VideoDeliveryMode::RelayCancellableStream,
                                FrameDisposition::DroppedBackpressure,
                            ));
                        }
                        self.send_via_moq_stream(desc, encode_us, payload).await
                    }
                }
            }
            VideoDeliveryMode::RelayCancellableStream => {
                self.send_via_moq_stream(desc, encode_us, payload).await
            }
        }
    }

    async fn send_via_moq_stream(
        &mut self,
        desc: FecFrameDescriptor,
        encode_us: u32,
        payload: Bytes,
    ) -> Result<SendFrameReport, TransportError> {
        let payload_bytes = payload.len() as u64;
        let payload_len = u32::try_from(payload.len()).map_err(|_| {
            TransportError::Protocol(ProtocolError::FrameTooLarge {
                limit: MAX_MEDIA_STREAM_FRAME_BYTES,
                actual: payload.len(),
            })
        })?;
        if payload.len() > MAX_MEDIA_STREAM_FRAME_BYTES {
            return Err(TransportError::Protocol(ProtocolError::FrameTooLarge {
                limit: MAX_MEDIA_STREAM_FRAME_BYTES,
                actual: payload.len(),
            }));
        }

        let header = VideoFrameHeader {
            frame_id: desc.frame_id,
            display_id: desc.display_id,
            codec: desc.codec,
            chroma: desc.chroma,
            bit_depth: desc.bit_depth,
            is_keyframe: desc.is_keyframe,
            timestamp_us: desc.timestamp_us,
            encode_us,
            payload_len,
        };
        let header_bytes = encode_payload(&header)?;

        let mut cancelled_previous = false;
        // Capture the epoch this frame belongs to BEFORE waiting for a permit. A newer keyframe
        // may advance the epoch while this task is waiting; re-reading the watch value afterward
        // would incorrectly treat the stale frame as belonging to that newer epoch.
        let my_epoch;
        if desc.is_keyframe {
            let next_epoch = self.keyframe_epoch_tx.borrow().wrapping_add(1);
            // Use `send_replace` instead of `send`: a sender without active receivers must still
            // advance the epoch, otherwise the first keyframe is mistaken for superseded.
            self.keyframe_epoch_tx.send_replace(next_epoch);
            my_epoch = next_epoch;
            if self.runtime.inflight_moq.load(Ordering::Relaxed) > 0 {
                self.runtime.keyframe_resets.fetch_add(1, Ordering::Relaxed);
            }
            // A newer keyframe owns recovery from this point: keep the gate closed until its
            // stream is actually opened, so an older task exiting cannot flip it back.
            self.runtime.mark_awaiting_keyframe(next_epoch);
            if let Some(cancel_tx) = self.active_moq_cancel.take() {
                if cancel_tx.send(()).is_ok() {
                    cancelled_previous = true;
                }
            }
        } else {
            my_epoch = *self.keyframe_epoch_tx.borrow();
        }

        // Bound in-flight relay streams to at most 4 so slow relays cannot build unbounded queues.
        // Keyframes cancel older streams above, immediately freeing permits; keyframes are allowed
        // a bounded wait for a permit, while non-keyframes are never allowed to stall capture.
        let wait_started = Instant::now();
        let permit = match acquire_moq_permit_for_epoch(
            &self.inflight_moq,
            desc.is_keyframe,
            self.conn.config.max_frame_age_ms,
            &self.keyframe_epoch_tx,
            my_epoch,
        )
        .await
        {
            Ok(permit) => permit,
            Err(PermitError::Superseded) => {
                // The newer keyframe owns the P-frame gate; this task must not install a
                // cancel handle or clear that gate.
                return Ok(SendFrameReport::skipped(
                    VideoDeliveryMode::RelayCancellableStream,
                    FrameDisposition::SkippedAwaitingKeyframe,
                ));
            }
            Err(PermitError::Closed) => {
                self.runtime.mark_awaiting_keyframe(my_epoch);
                return Err(TransportError::Stream("moq sender closed".to_string()));
            }
            Err(PermitError::Backpressure) => {
                self.runtime
                    .backpressure_dropped
                    .fetch_add(1, Ordering::Relaxed);
                self.runtime.mark_awaiting_keyframe(my_epoch);
                return Ok(SendFrameReport::skipped(
                    VideoDeliveryMode::RelayCancellableStream,
                    FrameDisposition::DroppedBackpressure,
                ));
            }
        };
        self.runtime.record_permit_wait(wait_started.elapsed());
        if *self.keyframe_epoch_tx.borrow() != my_epoch {
            // Superseded while waiting for a permit. Do not install this cancel handle or clear
            // the awaiting-keyframe gate owned by the newer keyframe. Dropping the local permit
            // returns the slot to the newer keyframe.
            let _ = permit;
            return Ok(SendFrameReport::skipped(
                VideoDeliveryMode::RelayCancellableStream,
                FrameDisposition::SkippedAwaitingKeyframe,
            ));
        }
        self.runtime.mark_inflight(1);

        let mut prefix = BytesMut::with_capacity(1 + 4 + header_bytes.len() + 4);
        prefix.put_u8(StreamKind::VideoFrame as u8);
        prefix.put_u32(header_bytes.len() as u32);
        prefix.put_slice(&header_bytes);
        prefix.put_u32(payload_len);
        let prefix = prefix.freeze();

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        self.active_moq_cancel = Some(cancel_tx);
        let mut epoch_rx = self.keyframe_epoch_tx.subscribe();

        // Opening the uni-stream happens inside the cancellable task. A newer keyframe advances
        // the epoch immediately, so a stream still awaiting `open_uni` is cancelled before it can
        // enqueue an obsolete multi-megabyte frame on a slow relay.
        let conn = self.conn.clone();
        let is_keyframe = desc.is_keyframe;
        let frame_id = desc.frame_id;
        let runtime = self.runtime.clone();
        tokio::spawn(async move {
            let _permit_guard = InflightPermitGuard {
                permit: Some(permit),
                runtime: runtime.clone(),
            };
            let mut open_fut = Box::pin(conn.open_uni_preferred());
            let mut open_epoch_rx = epoch_rx.clone();
            let mut epoch_changed = Box::pin(async {
                loop {
                    if open_epoch_rx.changed().await.is_err() || *open_epoch_rx.borrow() != my_epoch
                    {
                        return;
                    }
                }
            });
            let mut send = tokio::select! {
                biased;
                _ = &mut cancel_rx => {
                    if *epoch_rx.borrow() == my_epoch {
                        runtime.mark_awaiting_keyframe(my_epoch);
                    }
                    return;
                }
                _ = &mut epoch_changed => {
                    return;
                }
                res = &mut open_fut => match res {
                    Ok(send) => send,
                    Err(e) => {
                        debug!(error = %e, frame_id, "open_uni video frame failed in async task");
                        if *epoch_rx.borrow() == my_epoch {
                            runtime.mark_awaiting_keyframe(my_epoch);
                        }
                        return;
                    }
                },
            };
            drop(epoch_changed);
            // The permit wait or task scheduling may have raced a newer keyframe. Only the latest
            // keyframe may open the P-frame gate; a superseded one is reset as soon as it opens.
            let idr_is_latest = *epoch_rx.borrow() == my_epoch;
            if is_keyframe && !idr_is_latest {
                let _ = send.reset(VarInt::from_u32(STREAM_RESET_SUPERSEDED_FRAME));
                return;
            }
            if is_keyframe {
                runtime.clear_awaiting_keyframe(my_epoch);
            }
            if *epoch_rx.borrow() != my_epoch {
                let _ = send.reset(VarInt::from_u32(STREAM_RESET_SUPERSEDED_FRAME));
                return;
            }
            let _ = send.set_priority(if is_keyframe { 10 } else { 5 });
            let mut chunks = [prefix, payload];
            tokio::select! {
                biased;
                _ = &mut cancel_rx => {
                    let _ = send.reset(VarInt::from_u32(STREAM_RESET_SUPERSEDED_FRAME));
                    if *epoch_rx.borrow() == my_epoch {
                        runtime.mark_awaiting_keyframe(my_epoch);
                    }
                }
                _ = async {
                    while epoch_rx.changed().await.is_ok() {
                        if *epoch_rx.borrow() != my_epoch {
                            break;
                        }
                    }
                } => {
                    // Epoch changed or the sender was dropped: reset even if the write already
                    // streamed part of an obsolete frame, so the receiver does not wait for EOF.
                    let _ = send.reset(VarInt::from_u32(STREAM_RESET_SUPERSEDED_FRAME));
                }
                res = async {
                    send.write_all_chunks(&mut chunks)
                        .await
                        .map_err(|e| e.to_string())?;
                    send.finish().map_err(|e| e.to_string())
                } => match res {
                    Ok(()) => conn.record_video_sent(payload_bytes),
                    Err(e) => {
                        debug!(error = %e, frame_id, "async MoQ frame stream write ended");
                        if *epoch_rx.borrow() == my_epoch {
                            runtime.mark_awaiting_keyframe(my_epoch);
                        }
                    }
                }
            }
        });

        Ok(SendFrameReport::delivered(
            VideoDeliveryMode::RelayCancellableStream,
            0,
            cancelled_previous,
        ))
    }

    /// Snapshot sender-side queue and drop diagnostics.
    pub fn stats(&self) -> VideoSenderStats {
        self.runtime.snapshot()
    }

    /// Explicitly cancel the most recently spawned in-flight MoQ frame stream.
    pub async fn cancel_active_relay_frame(&mut self) -> bool {
        let next_epoch = self.keyframe_epoch_tx.borrow().wrapping_add(1);
        self.keyframe_epoch_tx.send_replace(next_epoch);
        self.runtime.mark_awaiting_keyframe(next_epoch);
        if let Some(cancel_tx) = self.active_moq_cancel.take() {
            cancel_tx.send(()).is_ok()
        } else {
            false
        }
    }
}

/// Read and decode a single unidirectional channel stream accepted via [`AetherConnection::accept_raw_uni`].
pub async fn read_uni_channel(mut recv: RecvStream) -> Result<IncomingUniChannel, TransportError> {
    let mut tag = [0u8; 1];
    match recv.read_exact_classified(&mut tag).await {
        Ok(()) => {}
        Err(RecvExactErr::Reset(_)) => {
            return Ok(IncomingUniChannel::CancelledVideoFrame);
        }
        Err(RecvExactErr::EofZero) => {
            return Err(TransportError::Stream(
                "failed reading stream kind tag: unexpected EOF".to_string(),
            ));
        }
        Err(RecvExactErr::Other(e)) => {
            return Err(TransportError::Stream(format!(
                "failed reading stream kind tag: {e}"
            )));
        }
    }

    let kind = StreamKind::try_from(tag[0])?;
    match kind {
        StreamKind::ReliableInput => Ok(IncomingUniChannel::ReliableInput(ReliableInputReceiver {
            recv,
        })),
        StreamKind::VideoFrame => read_moq_video_frame(recv).await,
        StreamKind::StillRefinement => {
            let bytes = read_length_prefixed(&mut recv, MAX_MEDIA_STREAM_FRAME_BYTES)
                .await?
                .ok_or_else(|| {
                    TransportError::Stream("unexpected EOF reading still refinement".to_string())
                })?;
            let frame: StillRefinementFrame = decode_payload(&bytes)?;
            Ok(IncomingUniChannel::StillRefinement(frame))
        }
    }
}

async fn read_moq_video_frame(mut recv: RecvStream) -> Result<IncomingUniChannel, TransportError> {
    let header_bytes = match read_length_prefixed(&mut recv, MAX_CONTROL_FRAME_BYTES).await {
        Ok(Some(b)) => b,
        Ok(None) => return Ok(IncomingUniChannel::CancelledVideoFrame),
        Err(TransportError::Stream(msg)) if msg.contains("reset") => {
            return Ok(IncomingUniChannel::CancelledVideoFrame);
        }
        Err(err) => return Err(err),
    };
    let header: VideoFrameHeader = decode_payload(&header_bytes)?;

    let payload = match read_length_prefixed(&mut recv, MAX_MEDIA_STREAM_FRAME_BYTES).await {
        Ok(Some(b)) => b,
        Ok(None) => return Ok(IncomingUniChannel::CancelledVideoFrame),
        Err(TransportError::Stream(msg)) if msg.contains("reset") => {
            return Ok(IncomingUniChannel::CancelledVideoFrame);
        }
        Err(err) => return Err(err),
    };
    if payload.len() != header.payload_len as usize {
        return Err(TransportError::Stream(format!(
            "MoQ frame payload length mismatch: header={}, actual={}",
            header.payload_len,
            payload.len()
        )));
    }

    Ok(IncomingUniChannel::VideoFrame { header, payload })
}

/// Write a 4-byte length-prefixed postcard-encoded message onto a QUIC [`SendStream`].
pub async fn write_framed_message<T: Serialize>(
    send: &mut SendStream,
    msg: &T,
) -> Result<(), TransportError> {
    let framed = encode_framed(msg)?;
    send.write_all(&framed)
        .await
        .map_err(|e| TransportError::Stream(format!("framed write failed: {e}")))
}

/// Read a 4-byte length-prefixed postcard-encoded message from a QUIC [`RecvStream`].
/// Returns `Ok(None)` on clean EOF.
pub async fn read_framed_message<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_len: usize,
) -> Result<Option<T>, TransportError> {
    let Some(bytes) = read_length_prefixed(recv, max_len).await? else {
        return Ok(None);
    };
    Ok(Some(decode_payload(&bytes)?))
}

async fn read_length_prefixed(
    recv: &mut RecvStream,
    max_len: usize,
) -> Result<Option<Bytes>, TransportError> {
    let mut len_buf = [0u8; 4];
    match recv.read_exact_classified(&mut len_buf).await {
        Ok(()) => {}
        Err(RecvExactErr::EofZero) => return Ok(None),
        Err(RecvExactErr::Reset(code)) => {
            return Err(TransportError::Stream(format!("stream reset: {code}")));
        }
        Err(RecvExactErr::Other(e)) => {
            return Err(TransportError::Stream(format!(
                "failed reading frame length: {e}"
            )));
        }
    }

    let len = u32::from_be_bytes(len_buf) as usize;
    if len > max_len {
        return Err(TransportError::Protocol(ProtocolError::FrameTooLarge {
            limit: max_len,
            actual: len,
        }));
    }

    let mut body = vec![0u8; len];
    match recv.read_exact_classified(&mut body).await {
        Ok(()) => Ok(Some(Bytes::from(body))),
        Err(RecvExactErr::Reset(code)) => {
            Err(TransportError::Stream(format!("stream reset: {code}")))
        }
        Err(RecvExactErr::EofZero) => Err(TransportError::Stream(format!(
            "failed reading frame body ({len} bytes): unexpected EOF"
        ))),
        Err(RecvExactErr::Other(e)) => Err(TransportError::Stream(format!(
            "failed reading frame body ({len} bytes): {e}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use aether_protocol::control::{ClientCapabilities, OsKind};
    use aether_protocol::input::{KeyState, MouseButton, NormalizedPoint};
    use aether_protocol::media::{
        BitDepth, ChromaSubsampling, StillPatchCodec, StillRefinementTile, VideoCodec,
    };
    use aether_protocol::wire::decode_datagram_payload;

    use super::*;
    use crate::fec::{FecReassembler, ReassembleOutcome};

    async fn promote_loopback(
        h_conn: &AetherConnection,
        v_conn: &AetherConnection,
    ) -> noq::Connection {
        use crate::direct_p2p::DirectPunchPrepared;

        // Punch and attach direct Ed25519 RPK QUIC link on both sides.
        let h_prep = DirectPunchPrepared::prepare(&[], true).await.unwrap();
        let v_prep = DirectPunchPrepared::prepare(&[], true).await.unwrap();
        let h_offer = h_prep.offer.clone();
        let v_offer = v_prep.offer.clone();

        let h_sec = h_conn.local_secret_key().clone();
        let h_rem = h_conn.remote_id();
        let v_sec = v_conn.local_secret_key().clone();
        let v_rem = v_conn.remote_id();
        let (h_link, v_link) = tokio::join!(
            h_prep.punch_and_establish(true, &h_sec, h_rem, v_offer),
            v_prep.punch_and_establish(false, &v_sec, v_rem, h_offer),
        );
        let h_link = h_link.expect("host direct link");
        let v_link = v_link.expect("viewer direct link");
        let v_direct_conn = v_link.conn.clone();

        h_conn.attach_direct_link(h_link);
        v_conn.attach_direct_link(v_link);
        assert!(h_conn.has_direct_link());
        assert!(v_conn.has_direct_link());
        assert_eq!(v_conn.link_metrics(0.0).path_mode, PathMode::DirectP2p);

        v_direct_conn
    }

    #[tokio::test]
    async fn dual_path_direct_upgrade_promotes_and_fails_over_cleanly_to_baseline() {
        let host_cfg = TransportConfig::loopback();
        let viewer_cfg = TransportConfig::loopback();
        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(viewer_cfg, None).await.unwrap();
        host.set_allowed_peer_ids(vec![viewer.endpoint_id().to_string()]);

        let host_addr = host.endpoint_addr();
        let h_acc = tokio::spawn(async move {
            let conn = host.accept_once().await.unwrap();
            (host, conn)
        });
        let v_conn = viewer.connect_tunnel(host_addr).await.unwrap();
        let (host, h_conn) = h_acc.await.unwrap();

        assert!(!h_conn.has_direct_link());
        assert!(!v_conn.has_direct_link());

        let v_direct_conn = promote_loopback(&h_conn, &v_conn).await;
        // Verify bi-stream + datagram flow over the promoted direct link.
        let h_echo = {
            let hc = h_conn.clone();
            tokio::spawn(async move {
                let (mut s, mut r) = hc.accept_raw_bi().await.unwrap();
                let mut buf = [0u8; 6];
                r.read_exact(&mut buf).await.unwrap();
                s.write_all(&buf).await.unwrap();
                s.finish().unwrap();
            })
        };
        let (mut vs, mut vr) = v_conn.open_raw_bi().await.unwrap();
        vs.write_all(b"DIRECT").await.unwrap();
        vs.finish().unwrap();
        let mut got = [0u8; 6];
        vr.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"DIRECT");
        h_echo.await.unwrap();

        // Simulate abrupt direct UDP path loss (e.g. Wi-Fi roam / NAT rebind).
        v_direct_conn.close(noq::VarInt::from_u32(99), b"simulated_wifi_roam");
        for _ in 0..40 {
            if !v_conn.has_direct_link() && !h_conn.has_direct_link() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!v_conn.has_direct_link());
        assert!(!h_conn.has_direct_link());

        // Session MUST survive seamlessly on baseline iroh link with zero drop!
        let h_echo2 = {
            let hc = h_conn.clone();
            tokio::spawn(async move {
                let (mut s, mut r) = hc.accept_raw_bi().await.unwrap();
                let mut buf = [0u8; 8];
                r.read_exact(&mut buf).await.unwrap();
                s.write_all(&buf).await.unwrap();
                s.finish().unwrap();
            })
        };
        let (mut vs2, mut vr2) = v_conn.open_raw_bi().await.unwrap();
        vs2.write_all(b"FAILOVER").await.unwrap();
        vs2.finish().unwrap();
        let mut got2 = [0u8; 8];
        vr2.read_exact(&mut got2).await.unwrap();
        assert_eq!(&got2, b"FAILOVER");
        h_echo2.await.unwrap();

        // Re-promote, then remove the peer at the transport layer only. An
        // already accepted direct stream must close even if immediately re-paired.
        let direct = promote_loopback(&h_conn, &v_conn).await;
        let (mut tx, _rx) = v_conn.open_raw_bi().await.unwrap();
        tx.write_all(b"live").await.unwrap();
        let (_reply, mut read) = h_conn.accept_raw_bi().await.unwrap();
        let mut buf = [0; 4];
        read.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"live");
        host.set_allowed_peer_ids(Vec::new());
        host.set_allowed_peer_ids(vec![viewer.endpoint_id().to_string()]);
        tokio::time::timeout(Duration::from_secs(5), direct.closed())
            .await
            .expect("old direct socket survived revocation");
        assert!(tx.write_all(b"expired").await.is_err());
        assert!(h_conn.is_closed());

        v_conn.close(0, b"done");
        h_conn.close(0, b"done");
        viewer.close().await;
        host.close().await;
    }

    #[test]
    fn environment_proxy_keeps_all_relays_without_pinning_a_home() {
        let mut cfg = TransportConfig {
            respect_env_proxy: true,
            ..Default::default()
        };
        cfg.configure_relays(
            vec!["https://one.example,https://two.example".into()],
            "a,b",
        );
        let servers = cfg.effective_relay_servers();
        assert!(!cfg.can_probe_relays(servers.len()));
        let (map, status) = initial_relay_map(&servers, 0, cfg.respect_env_proxy).unwrap();
        assert_eq!(map.len(), 2);
        assert!(status.is_none());
        for server in &servers {
            assert!(map.contains(&server.url.parse().unwrap()));
        }
        let (managed, status) = initial_relay_map(&servers, 1, false).unwrap();
        assert_eq!(managed.len(), 1);
        assert_eq!(status.unwrap().active_index, 1);
    }

    #[test]
    fn an_explicit_stop_takes_precedence_over_replacement() {
        let mut state = DesktopSessionState::Running;
        assert!(state.replace_if_running());
        assert_eq!(state.close_code(), CLOSE_CODE_REPLACED);
        assert!(!is_terminal_peer_close(state.close_code(), true));
        assert!(is_terminal_peer_close(state.close_code(), false));
        state = DesktopSessionState::Stopped;
        assert!(!state.replace_if_running());
        assert!(is_terminal_peer_close(state.close_code(), true));
        assert!(is_terminal_peer_close(CLOSE_CODE_UNAUTHORIZED, true));
        assert!(is_terminal_peer_close(CLOSE_CODE_SESSION_CONFLICT, false));
        assert!(!is_terminal_peer_close(CLOSE_CODE_SESSION_CONFLICT, true));
        assert!(!is_terminal_peer_close(1, false));
    }

    #[tokio::test]
    async fn peer_tracking_does_not_keep_a_dropped_connection_alive() {
        let host = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        host.set_allowed_peer_ids(vec![viewer.endpoint_id().to_string()]);
        let addr = host.endpoint_addr();
        tokio::time::timeout(Duration::from_secs(10), async {
            let (incoming, outgoing) =
                tokio::join!(host.accept_once(), viewer.connect_tunnel(addr));
            let incoming = incoming.unwrap();
            let outgoing = outgoing.unwrap();
            assert_eq!(
                viewer.active_peers.read().unwrap().get(&host.endpoint_id()),
                Some(&1)
            );
            drop(outgoing);
            incoming.closed().await;
            while !viewer.active_peers.read().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("tracking must release the last connection");
        viewer.close().await;
        host.close().await;
    }

    #[tokio::test]
    async fn listener_survives_incompatible_and_unauthorized_connections() {
        let key = SecretKey::generate();
        let mut config = TransportConfig::loopback();
        config.allowed_peer_ids.push(key.public().to_string());
        let host = AetherEndpoint::bind(config, None).await.unwrap();
        let trusted = AetherEndpoint::bind(TransportConfig::loopback(), Some(key))
            .await
            .unwrap();
        let guest = AetherEndpoint::bind(TransportConfig::loopback(), None)
            .await
            .unwrap();
        let addr = host.endpoint_addr();
        let listener = host.clone();
        let accept = tokio::spawn(async move { listener.accept_authorized().await });
        tokio::time::timeout(Duration::from_secs(8), async {
            assert!(guest
                .connect_with_alpn(addr.clone(), b"unsupported-version")
                .await
                .is_err());
            let rejected = guest.connect(addr.clone()).await.unwrap();
            rejected.closed().await;
            let connected = trusted.connect(addr).await.unwrap();
            let accepted = accept.await.unwrap().unwrap();
            assert_eq!(accepted.remote_id(), trusted.endpoint_id());
            connected.close(0, b"done");
        })
        .await
        .expect("failed peers must not stop the listener");
        let stopping = host.clone();
        let stopped = tokio::spawn(async move { stopping.accept_authorized().await });
        host.close().await;
        assert!(matches!(
            stopped.await.unwrap(),
            Err(TransportError::EndpointClosed)
        ));
        guest.close().await;
        trusted.close().await;
    }

    #[tokio::test]
    async fn unauthorized_peer_is_rejected_by_ed25519_allowlist() {
        let host_cfg = TransportConfig::loopback(); // empty allowlist => reject all
        let viewer_cfg = TransportConfig::loopback();

        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(viewer_cfg, None).await.unwrap();
        let host_addr = host.endpoint_addr();

        // Keep `host` alive while the QUIC CONNECTION_CLOSE frame is flushed to the viewer.
        let host_accept = host.clone();
        let accept_task = tokio::spawn(async move { host_accept.accept_once().await });
        let conn = viewer.connect(host_addr).await.unwrap();

        let host_res = accept_task.await.unwrap();
        assert!(matches!(host_res, Err(TransportError::UnauthorizedPeer(_))));

        tokio::time::timeout(Duration::from_secs(3), conn.closed())
            .await
            .expect("viewer connection should close after host rejection");

        host.close().await;
        viewer.close().await;
    }

    #[tokio::test]
    async fn moq_relay_track_handles_stream_reset_gracefully_without_breaking_session() {
        let viewer_key = SecretKey::generate();
        let viewer_id = viewer_key.public();

        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(viewer_id.to_string());

        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();
        let (host_conn, viewer_conn) =
            tokio::try_join!(host.accept_once(), viewer.connect(host.endpoint_addr())).unwrap();

        // Simulate a sender opening a VideoFrame MoQ stream and cancelling it mid-flight (RESET_STREAM).
        let mut stale_stream = host_conn.conn.open_uni().await.unwrap();
        stale_stream
            .write_all(&[StreamKind::VideoFrame as u8, 0, 0, 0, 10])
            .await
            .unwrap();
        stale_stream
            .reset(VarInt::from_u32(STREAM_RESET_SUPERSEDED_FRAME))
            .unwrap();

        let outcome =
            tokio::time::timeout(Duration::from_secs(3), viewer_conn.accept_uni_channel())
                .await
                .expect("accept_uni_channel timed out")
                .unwrap();
        assert!(matches!(outcome, IncomingUniChannel::CancelledVideoFrame));

        // Verify the connection remains healthy and immediately delivers the next fresh frame.
        let mut sender = host_conn.video_sender();
        let fresh_payload = vec![0x5Au8; 4096];
        let desc = FecFrameDescriptor {
            frame_id: 99,
            display_id: 0,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe: true,
            timestamp_us: 9_999_999,
        };
        sender
            .send_frame(
                VideoDeliveryMode::RelayCancellableStream,
                desc,
                1200,
                &fresh_payload,
                0.0,
            )
            .await
            .unwrap();

        match tokio::time::timeout(Duration::from_secs(3), viewer_conn.accept_uni_channel())
            .await
            .unwrap()
            .unwrap()
        {
            IncomingUniChannel::VideoFrame { header, payload } => {
                assert_eq!(header.frame_id, 99);
                assert_eq!(&payload[..], &fresh_payload[..]);
            }
            _ => panic!("expected fresh VideoFrame after cancelled stale stream"),
        }

        host.close().await;
        viewer.close().await;
    }

    #[tokio::test]
    async fn moq_sender_drops_stale_pframes_then_delivers_keyframe_and_resumes() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let viewer_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(viewer_key.public().to_string());
        host_cfg.max_frame_age_ms = 25;
        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();
        let (host_conn, viewer_conn) =
            tokio::try_join!(host.accept_once(), viewer.connect(host.endpoint_addr())).unwrap();
        let mut sender = host_conn.video_sender();
        let now_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;

        for i in 0..10u32 {
            let desc = FecFrameDescriptor {
                frame_id: i + 1,
                display_id: 0,
                codec: VideoCodec::H264,
                chroma: ChromaSubsampling::Yuv420,
                bit_depth: BitDepth::Bit8,
                is_keyframe: false,
                timestamp_us: now_us.saturating_sub(100_000),
            };
            let report = sender
                .send_frame(
                    VideoDeliveryMode::RelayCancellableStream,
                    desc,
                    1_000,
                    &[0x55u8; 2_048],
                    0.0,
                )
                .await
                .unwrap();
            assert_eq!(report.disposition, FrameDisposition::DroppedStale);
        }
        assert_eq!(sender.stats().stale_dropped, 10);

        let idr_desc = FecFrameDescriptor {
            frame_id: 100,
            display_id: 0,
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit8,
            is_keyframe: true,
            timestamp_us: now_us,
        };
        let idr_report = sender
            .send_frame(
                VideoDeliveryMode::RelayCancellableStream,
                idr_desc,
                1_000,
                &[0x33u8; 2_048],
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(idr_report.disposition, FrameDisposition::Sent);

        match tokio::time::timeout(Duration::from_secs(3), viewer_conn.accept_uni_channel())
            .await
            .expect("keyframe receive timed out")
            .unwrap()
        {
            IncomingUniChannel::VideoFrame { header, payload } => {
                assert_eq!(header.frame_id, 100);
                assert!(header.is_keyframe);
                assert_eq!(payload.len(), 2_048);
            }
            _ => panic!("expected IDR VideoFrame"),
        }

        let post_idr = sender
            .send_frame(
                VideoDeliveryMode::RelayCancellableStream,
                FecFrameDescriptor {
                    frame_id: 101,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: false,
                    timestamp_us: now_us,
                },
                1_000,
                &[0x44u8; 2_048],
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(post_idr.disposition, FrameDisposition::Sent);
        match tokio::time::timeout(Duration::from_secs(3), viewer_conn.accept_uni_channel())
            .await
            .expect("post-IDR P-frame receive timed out")
            .unwrap()
        {
            IncomingUniChannel::VideoFrame { header, .. } => assert_eq!(header.frame_id, 101),
            _ => panic!("expected post-IDR VideoFrame"),
        }

        // The old stale P-frame descriptors remain only as local variables; ensure no
        // CancelledVideoFrame was queued ahead of the IDR by polling with a short timeout.
        let leftover =
            tokio::time::timeout(Duration::from_millis(40), viewer_conn.accept_uni_channel()).await;
        assert!(leftover.is_err(), "no stale stream should reach the viewer");
        host_conn.close(0, b"done");
        viewer_conn.close(0, b"done");
        viewer.close().await;
        host.close().await;
    }

    #[tokio::test]
    async fn authorized_session_runs_control_input_p2p_fec_and_relay_moq_tracks() {
        let viewer_key = SecretKey::generate();
        let viewer_id = viewer_key.public();

        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(viewer_id.to_string());

        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();
        let host_addr = host.endpoint_addr();

        let (host_conn, viewer_conn) =
            tokio::try_join!(host.accept_once(), viewer.connect(host_addr))
                .expect("authorized loopback connection must succeed");
        assert_eq!(host_conn.remote_id(), viewer_id);

        // Verify loopback connection reports DirectP2p + P2pDatagramFec.
        let metrics = viewer_conn.link_metrics(0.0);
        assert_eq!(metrics.path_mode, PathMode::DirectP2p);
        assert_eq!(metrics.delivery_mode, VideoDeliveryMode::P2pDatagramFec);

        // 1. Bidirectional Control Stream handshake.
        let (mut viewer_ctrl, mut host_ctrl) = tokio::try_join!(
            async {
                let mut ch = viewer_conn.open_control_stream().await?;
                ch.send(&ControlMessage::Hello {
                    device_name: "win-4090".to_string(),
                    capabilities: ClientCapabilities {
                        protocol_version: aether_protocol::PROTOCOL_VERSION,
                        os: OsKind::Windows,
                        app_version: "0.1.0".to_string(),
                        supported_codecs: vec![VideoCodec::Hevc, VideoCodec::H264],
                        supported_chroma: vec![
                            ChromaSubsampling::Yuv444,
                            ChromaSubsampling::Yuv420,
                        ],
                        supported_bit_depths: vec![BitDepth::Bit10, BitDepth::Bit8],
                        supports_still_rgb_refinement: true,
                        max_width: 3840,
                        max_height: 2160,
                        max_fps: 120,
                    },
                    auth_proof: None,
                })
                .await?;
                Ok::<_, TransportError>(ch)
            },
            host_conn.accept_control_stream()
        )
        .unwrap();

        let hello = host_ctrl.recv().await.unwrap().unwrap();
        assert!(matches!(hello, ControlMessage::Hello { .. }));
        host_ctrl
            .send(&ControlMessage::Heartbeat { unix_ms: 12345 })
            .await
            .unwrap();
        assert_eq!(
            viewer_ctrl.recv().await.unwrap(),
            Some(ControlMessage::Heartbeat { unix_ms: 12345 })
        );

        // 2. Reliable Input Stream (ordered mouse click + HID key + ReleaseAllKeys).
        let (mut input_tx, incoming_input) = tokio::try_join!(
            viewer_conn.open_reliable_input_stream(),
            host_conn.accept_uni_channel()
        )
        .unwrap();
        let mut input_rx = match incoming_input {
            IncomingUniChannel::ReliableInput(rx) => rx,
            _ => panic!("expected ReliableInput stream"),
        };

        let events = [
            ReliableInputEvent::MouseButton {
                point: NormalizedPoint {
                    display_id: 0,
                    x: 0.5,
                    y: 0.25,
                },
                button: MouseButton::Left,
                state: KeyState::Pressed,
            },
            ReliableInputEvent::Key {
                hid_usage: 0x06, // 'C'
                state: KeyState::Pressed,
            },
            ReliableInputEvent::ReleaseAllKeys,
        ];
        for ev in &events {
            input_tx.send(ev).await.unwrap();
        }
        for expected in &events {
            assert_eq!(input_rx.recv().await.unwrap().as_ref(), Some(expected));
        }

        // 3. Track A (DirectP2p Datagram + SIMD FEC): send a real 14KB frame over QUIC datagrams,
        //    intentionally drop 2 shards on the receiver side, and verify RS-SIMD reconstructs exact bytes.
        let mut video_tx = host_conn.video_sender();
        let frame_p2p: Vec<u8> = (0..14_321).map(|i| ((i * 17) % 256) as u8).collect();
        let desc_p2p = FecFrameDescriptor {
            frame_id: 1,
            display_id: 0,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe: true,
            timestamp_us: 1_000_000,
        };
        let report = video_tx
            .send_frame(
                VideoDeliveryMode::P2pDatagramFec,
                desc_p2p,
                2100,
                &frame_p2p,
                10.0,
            )
            .await
            .unwrap();
        assert!(report.datagrams_sent > 12);

        let mut reassembler = FecReassembler::default();
        let mut recovered = None;
        let mut idx = 0usize;
        while recovered.is_none() {
            let d = tokio::time::timeout(Duration::from_secs(3), viewer_conn.read_datagram())
                .await
                .expect("datagram recv timed out")
                .unwrap();
            idx += 1;
            // Drop the 1st and 4th received datagrams to exercise live RS-SIMD recovery over QUIC.
            if idx == 1 || idx == 4 {
                continue;
            }
            if let ReassembleOutcome::Completed { frame, .. } =
                reassembler.push_datagram(d, Instant::now()).unwrap()
            {
                recovered = Some(frame);
            }
        }
        let recovered = recovered.unwrap();
        assert!(recovered.recovered_with_fec);
        assert_eq!(&recovered.payload[..], &frame_p2p[..]);

        // 4. Track B (RelayFallback MoQ Stream — zero FEC): send keyframe + lossless RGB still tile.
        let frame_moq: Vec<u8> = (0..24_576).map(|i| (i % 251) as u8).collect();
        let desc_moq = FecFrameDescriptor {
            frame_id: 2,
            display_id: 0,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe: true,
            timestamp_us: 1_016_666,
        };
        let moq_report = video_tx
            .send_frame(
                VideoDeliveryMode::RelayCancellableStream,
                desc_moq,
                1900,
                &frame_moq,
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(moq_report.datagrams_sent, 0);

        match viewer_conn.accept_uni_channel().await.unwrap() {
            IncomingUniChannel::VideoFrame { header, payload } => {
                assert_eq!(header.frame_id, 2);
                assert_eq!(header.bit_depth, BitDepth::Bit10);
                assert_eq!(&payload[..], &frame_moq[..]);
            }
            _ => panic!("expected MoQ VideoFrame stream"),
        }

        // Lossless RGB StillRefinement frame over dedicated low-priority stream.
        let still = StillRefinementFrame {
            base_frame_id: 2,
            display_id: 0,
            timestamp_us: 1_250_000,
            tiles: vec![StillRefinementTile {
                x: 120,
                y: 80,
                width: 64,
                height: 32,
                codec: StillPatchCodec::RawRgb24,
                data: vec![0x7Fu8; 64 * 32 * 3],
            }],
        };
        host_conn.send_still_refinement(&still).await.unwrap();
        match viewer_conn.accept_uni_channel().await.unwrap() {
            IncomingUniChannel::StillRefinement(got) => assert_eq!(got, still),
            _ => panic!("expected StillRefinement stream"),
        }

        // 5. PointerMove & OWD PingProbe datagrams.
        let ptr_msg = PointerMoveDatagram {
            point: NormalizedPoint {
                display_id: 0,
                x: 0.75,
                y: 0.42,
            },
            relative_dx: 12,
            relative_dy: -4,
        };
        viewer_conn
            .send_pointer_move(1, 2_000_000, &ptr_msg)
            .unwrap();
        let raw_ptr = tokio::time::timeout(Duration::from_secs(2), host_conn.read_datagram())
            .await
            .unwrap()
            .unwrap();
        let (hdr, dec_ptr): (DatagramHeader, PointerMoveDatagram) =
            decode_datagram_payload(raw_ptr).unwrap();
        assert_eq!(hdr.kind, DatagramKind::PointerMove);
        assert_eq!(dec_ptr, ptr_msg);

        let probe = PingProbePayload {
            probe_id: 42,
            is_reply: false,
            sender_timestamp_us: 3_000_000,
            echoed_timestamp_us: 0,
        };
        viewer_conn.send_ping_probe(2, 3_000_000, &probe).unwrap();
        let raw_probe = tokio::time::timeout(Duration::from_secs(2), host_conn.read_datagram())
            .await
            .unwrap()
            .unwrap();
        let (hdr2, dec_probe): (DatagramHeader, PingProbePayload) =
            decode_datagram_payload(raw_probe).unwrap();
        assert_eq!(hdr2.kind, DatagramKind::PingProbe);
        assert_eq!(dec_probe, probe);

        host.close().await;
        viewer.close().await;
    }

    #[tokio::test]
    async fn dual_alpn_multiplexes_desktop_and_tunnel_on_same_endpoint() {
        let client_key = SecretKey::generate();
        let client_id = client_key.public();

        let mut host_cfg = TransportConfig::loopback();
        host_cfg.allowed_peer_ids.push(client_id.to_string());

        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let client = AetherEndpoint::bind(TransportConfig::loopback(), Some(client_key))
            .await
            .unwrap();
        let addr = host.endpoint_addr();

        // 1. Desktop ALPN
        let (h_desk, c_desk) =
            tokio::try_join!(host.accept_once(), client.connect(addr.clone())).unwrap();
        assert_eq!(h_desk.alpn(), ALPN_AETHER_V2);
        assert!(!h_desk.is_tunnel());
        assert_eq!(c_desk.alpn(), ALPN_AETHER_V2);

        // 2. Tunnel ALPN on the exact same Host endpoint concurrently
        let (h_tun, c_tun) =
            tokio::try_join!(host.accept_once(), client.connect_tunnel(addr)).unwrap();
        assert_eq!(h_tun.alpn(), ALPN_AETHER_TUNNEL_V1);
        assert!(h_tun.is_tunnel());
        assert_eq!(c_tun.alpn(), ALPN_AETHER_TUNNEL_V1);

        // Raw bi-stream ping-pong over tunnel connection
        let (mut c_send, mut c_recv) = c_tun.open_raw_bi().await.unwrap();
        write_framed_message(&mut c_send, &"hello-tunnel".to_string())
            .await
            .unwrap();
        let (mut h_send, mut h_recv) = h_tun.accept_raw_bi().await.unwrap();
        let got: Option<String> = read_framed_message(&mut h_recv, MAX_CONTROL_FRAME_BYTES)
            .await
            .unwrap();
        assert_eq!(got.as_deref(), Some("hello-tunnel"));
        write_framed_message(&mut h_send, &"ack-tunnel".to_string())
            .await
            .unwrap();
        let reply: Option<String> = read_framed_message(&mut c_recv, MAX_CONTROL_FRAME_BYTES)
            .await
            .unwrap();
        assert_eq!(reply.as_deref(), Some("ack-tunnel"));

        host.close().await;
        client.close().await;
    }

    #[test]
    fn anti_hijack_dns_parses_sslip_nip_and_filters_fake_ip_and_ula() {
        assert_eq!(
            parse_embedded_ipv4_hostname("relay.203-0-113-10.sslip.io"),
            Some(Ipv4Addr::new(203, 0, 113, 10))
        );
        assert_eq!(
            parse_embedded_ipv4_hostname("relay.203.0.113.10.sslip.io."),
            Some(Ipv4Addr::new(203, 0, 113, 10))
        );
        assert_eq!(
            parse_embedded_ipv4_hostname("aether-192-0-2-1.nip.io"),
            Some(Ipv4Addr::new(192, 0, 2, 1))
        );
        assert_eq!(parse_embedded_ipv4_hostname("relay.example.com"), None);

        assert!(is_fake_ip_v4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(is_fake_ip_v4(Ipv4Addr::new(198, 19, 255, 254)));
        assert!(!is_fake_ip_v4(Ipv4Addr::new(203, 0, 113, 10)));
        assert!(!is_fake_ip_v4(Ipv4Addr::new(198, 51, 100, 35)));

        assert!(is_ula_v6("fd00:db8::1".parse().unwrap()));
        assert!(!is_ula_v6("2001:db8::1".parse().unwrap()));

        assert!(is_unsuitable_p2p_ip(IpAddr::V4(Ipv4Addr::new(
            198, 18, 0, 1
        ))));
        assert!(is_unsuitable_p2p_ip("fd00:db8::1".parse().unwrap()));
        assert!(!is_unsuitable_p2p_ip("2001:db8::1".parse().unwrap()));
        assert!(!is_unsuitable_p2p_ip(IpAddr::V4(Ipv4Addr::new(
            192, 0, 2, 35
        ))));
    }

    #[test]
    fn partial_datagram_send_resumes_only_the_remaining_suffix() {
        let packets = [
            Bytes::from_static(b"a"),
            Bytes::from_static(b"b"),
            Bytes::from_static(b"c"),
        ];
        let mut observed = None;
        let total = finish_partial_datagram_send(&packets, 1, |remaining| {
            observed = Some(remaining.to_vec());
            Ok(remaining.len())
        })
        .unwrap();
        assert_eq!(total, 3);
        assert_eq!(
            observed.unwrap(),
            vec![Bytes::from_static(b"b"), Bytes::from_static(b"c")]
        );

        let mut called = false;
        let already_all = finish_partial_datagram_send(&packets, 3, |_| {
            called = true;
            Ok(0)
        })
        .unwrap();
        assert_eq!(already_all, 3);
        assert!(!called, "nothing left to send must not call fallback");

        let total_two = finish_partial_datagram_send(&packets, 2, |remaining| {
            assert_eq!(remaining, &packets[2..]);
            Ok(1)
        })
        .unwrap();
        assert_eq!(total_two, 3);
    }

    #[test]
    fn frame_age_ignores_non_epoch_and_future_timestamps() {
        let now = 1_700_000_000_000_000u64;
        assert_eq!(frame_age_ms(now - 100_000, now), Some(100.0));
        assert_eq!(frame_age_ms(10_000_000, now), None);
        assert_eq!(frame_age_ms(now + 1, now), None);
        assert_eq!(frame_age_ms(now, now), Some(0.0));
    }

    #[test]
    fn keyframe_permit_wait_is_bounded_by_frame_age_budget() {
        assert_eq!(keyframe_permit_wait(0), Duration::from_millis(100));
        assert_eq!(keyframe_permit_wait(25), Duration::from_millis(100));
        assert_eq!(keyframe_permit_wait(100), Duration::from_millis(400));
        assert_eq!(
            keyframe_permit_wait(u64::MAX),
            Duration::from_millis(u64::MAX)
        );
    }

    #[tokio::test]
    async fn full_moq_queue_drops_pframes_immediately_and_recovers_without_waiting() {
        let permits = Arc::new(tokio::sync::Semaphore::new(MOQ_MAX_INFLIGHT_FRAMES));
        let mut held = Vec::new();
        for _ in 0..MOQ_MAX_INFLIGHT_FRAMES {
            held.push(permits.clone().acquire_owned().await.unwrap());
        }

        let started = Instant::now();
        assert!(matches!(
            acquire_moq_permit(&permits, false, 25).await,
            Err(PermitError::Backpressure)
        ));
        assert!(
            started.elapsed() < Duration::from_millis(20),
            "non-keyframe path must never wait for a permit"
        );

        drop(held.pop());
        assert!(acquire_moq_permit(&permits, false, 25).await.is_ok());
    }

    #[tokio::test]
    async fn keyframe_permit_wait_times_out_when_all_slots_stay_full() {
        let permits = Arc::new(tokio::sync::Semaphore::new(MOQ_MAX_INFLIGHT_FRAMES));
        let mut held = Vec::new();
        for _ in 0..MOQ_MAX_INFLIGHT_FRAMES {
            held.push(permits.clone().acquire_owned().await.unwrap());
        }

        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            acquire_moq_permit(&permits, true, 0),
        )
        .await
        .expect("keyframe wait itself has a bounded timeout");
        assert!(matches!(result, Err(PermitError::Backpressure)));
        assert!(
            (Duration::from_millis(80)..Duration::from_millis(500)).contains(&started.elapsed()),
            "unexpected keyframe wait: {:?}",
            started.elapsed()
        );
        drop(held);
        assert!(acquire_moq_permit(&permits, true, 0).await.is_ok());
    }

    #[tokio::test]
    async fn closed_moq_permit_semaphore_is_reported_as_closed_not_backpressure() {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        permits.close();
        assert!(matches!(
            acquire_moq_permit(&permits, false, 25).await,
            Err(PermitError::Closed)
        ));
        assert!(matches!(
            acquire_moq_permit(&permits, true, 25).await,
            Err(PermitError::Closed)
        ));
    }

    #[test]
    fn awaiting_keyframe_gate_skips_pframes_and_only_matching_epoch_clears() {
        let runtime = VideoSenderRuntime::default();
        runtime.mark_awaiting_keyframe(1);
        assert!(runtime.is_awaiting_keyframe());
        runtime.record_awaiting_keyframe_skip();
        assert_eq!(runtime.snapshot().awaiting_keyframe_skipped, 1);
        runtime.clear_awaiting_keyframe(1);
        assert!(!runtime.is_awaiting_keyframe());
    }

    #[test]
    fn stale_keyframe_cannot_clear_newer_keyframe_gate() {
        let runtime = VideoSenderRuntime::default();
        runtime.mark_awaiting_keyframe(1);
        runtime.mark_awaiting_keyframe(2);
        assert!(runtime.is_awaiting_keyframe());

        // An old keyframe (epoch 1) completes late; it must not open the gate owned by epoch 2.
        runtime.clear_awaiting_keyframe(1);
        assert!(runtime.is_awaiting_keyframe());
        assert_eq!(runtime.awaiting_keyframe.load(Ordering::Acquire), 3);

        runtime.clear_awaiting_keyframe(2);
        assert!(!runtime.is_awaiting_keyframe());
    }

    #[test]
    fn keyframe_epoch_advances_without_active_receivers() {
        let (tx, _) = tokio::sync::watch::channel(0u64);
        // Burning the only receiver must still leave the watch Sender usable.
        let next = tx.borrow().wrapping_add(1);
        tx.send_replace(next);
        assert_eq!(*tx.borrow(), 1);
        let next = tx.borrow().wrapping_add(1);
        tx.send_replace(next);
        assert_eq!(*tx.borrow(), 2);
    }

    #[test]
    fn clear_awaiting_keyframe_up_to_clears_older_gate_but_preserves_newer_epoch() {
        let runtime = VideoSenderRuntime::default();
        runtime.mark_awaiting_keyframe(1);
        runtime.clear_awaiting_keyframe_up_to(2);
        assert!(!runtime.is_awaiting_keyframe());

        runtime.mark_awaiting_keyframe(5);
        runtime.clear_awaiting_keyframe_up_to(4);
        assert!(runtime.is_awaiting_keyframe());
        assert_eq!(runtime.awaiting_keyframe.load(Ordering::Acquire), 6);

        runtime.clear_awaiting_keyframe_up_to(5);
        assert!(!runtime.is_awaiting_keyframe());
    }

    #[tokio::test]
    async fn acquire_moq_permit_for_epoch_wakes_immediately_when_superseded() {
        let permits = Arc::new(tokio::sync::Semaphore::new(MOQ_MAX_INFLIGHT_FRAMES));
        let mut held = Vec::new();
        for _ in 0..MOQ_MAX_INFLIGHT_FRAMES {
            held.push(permits.clone().acquire_owned().await.unwrap());
        }
        let (epoch_tx, _) = tokio::sync::watch::channel(1u64);
        let epoch_tx_bg = epoch_tx.clone();
        let started = Instant::now();
        let waiter = tokio::spawn(async move {
            acquire_moq_permit_for_epoch(&permits, true, 100, &epoch_tx_bg, 1).await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        epoch_tx.send_replace(2);
        let res = waiter.await.unwrap();
        assert!(matches!(res, Err(PermitError::Superseded)));
        assert!(
            started.elapsed() < Duration::from_millis(120),
            "superseded keyframe must wake well before the 400ms wait budget: {:?}",
            started.elapsed()
        );
        drop(held);
    }

    #[tokio::test]
    async fn p2p_datagram_keyframe_clears_awaiting_keyframe_gate_and_resumes_pframes() {
        let viewer_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(viewer_key.public().to_string());
        host_cfg.max_frame_age_ms = 25;
        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();
        let (host_conn, viewer_conn) =
            tokio::try_join!(host.accept_once(), viewer.connect(host.endpoint_addr())).unwrap();
        let mut sender = host_conn.video_sender();
        let now_us = current_epoch_us();

        let stale_rep = sender
            .send_frame(
                VideoDeliveryMode::P2pDatagramFec,
                FecFrameDescriptor {
                    frame_id: 1,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: false,
                    timestamp_us: now_us.saturating_sub(100_000),
                },
                1_000,
                &[0x11u8; 512],
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(stale_rep.disposition, FrameDisposition::DroppedStale);

        let gated_rep = sender
            .send_frame(
                VideoDeliveryMode::P2pDatagramFec,
                FecFrameDescriptor {
                    frame_id: 2,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: false,
                    timestamp_us: now_us,
                },
                1_000,
                &[0x22u8; 512],
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(
            gated_rep.disposition,
            FrameDisposition::SkippedAwaitingKeyframe
        );

        let idr_rep = sender
            .send_frame(
                VideoDeliveryMode::P2pDatagramFec,
                FecFrameDescriptor {
                    frame_id: 3,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: true,
                    timestamp_us: now_us,
                },
                1_000,
                &[0x33u8; 512],
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(idr_rep.disposition, FrameDisposition::Sent);
        assert_eq!(idr_rep.delivery_mode, VideoDeliveryMode::P2pDatagramFec);

        let resumed_rep = sender
            .send_frame(
                VideoDeliveryMode::P2pDatagramFec,
                FecFrameDescriptor {
                    frame_id: 4,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: false,
                    timestamp_us: now_us,
                },
                1_000,
                &[0x44u8; 512],
                0.0,
            )
            .await
            .unwrap();
        assert_eq!(
            resumed_rep.disposition,
            FrameDisposition::Sent,
            "fresh P-frame after P2P datagram IDR must resume immediately"
        );
        assert_eq!(sender.stats().stale_dropped, 1);
        assert_eq!(sender.stats().awaiting_keyframe_skipped, 1);

        host_conn.close(0, b"done");
        viewer_conn.close(0, b"done");
        viewer.close().await;
        host.close().await;
    }

    #[tokio::test]
    async fn oversized_moq_keyframe_does_not_advance_epoch_or_lock_gate() {
        let viewer_key = SecretKey::generate();
        let mut host_cfg = TransportConfig::loopback();
        host_cfg
            .allowed_peer_ids
            .push(viewer_key.public().to_string());
        let host = AetherEndpoint::bind(host_cfg, None).await.unwrap();
        let viewer = AetherEndpoint::bind(TransportConfig::loopback(), Some(viewer_key))
            .await
            .unwrap();
        let (host_conn, viewer_conn) =
            tokio::try_join!(host.accept_once(), viewer.connect(host.endpoint_addr())).unwrap();
        let mut sender = host_conn.video_sender();
        let initial_epoch = *sender.keyframe_epoch_tx.borrow();

        let err = sender
            .send_frame_bytes(
                VideoDeliveryMode::RelayCancellableStream,
                FecFrameDescriptor {
                    frame_id: 1,
                    display_id: 0,
                    codec: VideoCodec::H264,
                    chroma: ChromaSubsampling::Yuv420,
                    bit_depth: BitDepth::Bit8,
                    is_keyframe: true,
                    timestamp_us: current_epoch_us(),
                },
                1_000,
                Bytes::from(vec![0u8; MAX_MEDIA_STREAM_FRAME_BYTES + 1]),
                0.0,
            )
            .await
            .expect_err("oversized keyframe must return FrameTooLarge");
        assert!(matches!(
            err,
            TransportError::Protocol(ProtocolError::FrameTooLarge { .. })
        ));
        assert_eq!(*sender.keyframe_epoch_tx.borrow(), initial_epoch);
        assert!(!sender.runtime.is_awaiting_keyframe());

        host_conn.close(0, b"done");
        viewer_conn.close(0, b"done");
        viewer.close().await;
        host.close().await;
    }
}
