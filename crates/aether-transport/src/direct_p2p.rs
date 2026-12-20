//! Self-built OS-kernel TUN-bypass P2P hole-punching and direct QUIC (`noq`) upgrade engine.
//!
//! Works across Windows, macOS, and Linux even behind Clash/Mihomo/Wintun/Surge/VPN TUN adapters,
//! multi-homed corporate ISP split-routing, and symmetric NATs, without requiring proxy rule edits
//! or relay modifications:
//! 1. Binds UDP sockets pinned directly to physical NICs (`IP_UNICAST_IF` / `IP_BOUND_IF` /
//!    `SO_BINDTODEVICE`).
//! 2. Discovers every public egress IPv4/IPv6 via parallel multi-ISP RFC 5389 STUN + UPnP IGD.
//! 3. Exchanges authenticated [`DirectPunchOffer`]s over the already-established `iroh` channel.
//! 4. Executes 3-stage progressive BLAKE3-authenticated UDP hole-punching (direct multi-ISP ->
//!    stride-predicted port sweep -> multi-socket birthday attack).
//! 5. Hands the **exact winning punched `std::net::UdpSocket`** directly to `noq::Endpoint::new`
//!    with mutually-pinned Ed25519 RFC 7250 Raw Public Key TLS 1.3 (zero MITM, zero X.509 bloat).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use aether_protocol::control::{DirectPunchOffer, NatKind};
use iroh::{EndpointId, PublicKey, SecretKey, Signature};
use noq::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use noq::rustls;
use noq::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use noq::rustls::crypto::{verify_tls13_signature_with_raw_key, WebPkiSupportedAlgorithms};
use noq::rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use noq::rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, SignatureScheme};
use noq::{
    ClientConfig, Endpoint, EndpointConfig, IdleTimeout, ServerConfig, TransportConfig, VarInt,
};
use ring::rand::{SecureRandom, SystemRandom};
use rustls_pki_types::{
    alg_id, CertificateDer, InvalidSignature, ServerName, SignatureVerificationAlgorithm,
    SubjectPublicKeyInfoDer, UnixTime,
};
use tokio::net::UdpSocket;
use tracing::{debug, info, warn};

use crate::iroh_backend::is_unsuitable_p2p_ip;
use crate::p2p_boost::{
    bind_loopback_udp_socket, bind_physical_udp_socket, birthday_attack_ports,
    discover_physical_interfaces, symmetric_nat_probe_ports, PhysicalInterface,
};
use crate::stun::{probe_stun_on_socket, try_upnp_map_udp};

/// Dedicated ALPN for AetherDesk's self-built direct physical-NIC QUIC link.
pub const ALPN_AETHER_DIRECT_V1: &[u8] = b"aether-direct/1";

const PUNCH_MAGIC: &[u8; 8] = b"AETHP2P1";
const PUNCH_PKT_LEN: usize = 42;
const KIND_SYN: u8 = 1;
const KIND_SYN_ACK: u8 = 2;
const KIND_ACK: u8 = 3;

/// Live upgraded direct QUIC connection backed by an OS-kernel-pinned physical UDP socket.
pub struct DirectQuicLink {
    pub endpoint: Endpoint,
    pub conn: noq::Connection,
    pub remote_addr: SocketAddr,
    pub local_addr: SocketAddr,
}

impl std::fmt::Debug for DirectQuicLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectQuicLink")
            .field("local_addr", &self.local_addr)
            .field("remote_addr", &self.remote_addr)
            .finish()
    }
}

/// Prepared physical-NIC UDP sockets and discovered multi-ISP STUN/UPnP/LAN/IPv6 candidates ready
/// to exchange with a remote peer and start simultaneous hole-punching.
pub struct DirectPunchPrepared {
    pub offer: DirectPunchOffer,
    primary_nic: Option<PhysicalInterface>,
    v4_socket: Option<UdpSocket>,
    v6_socket: Option<UdpSocket>,
    loopback_only: bool,
}

impl DirectPunchPrepared {
    /// Bind physical-NIC-pinned IPv4/IPv6 UDP sockets and discover all direct candidates in parallel.
    pub async fn prepare(
        extra_stun_servers: &[SocketAddr],
        loopback_only: bool,
    ) -> std::io::Result<Self> {
        let mut session_token = [0u8; 16];
        let rng = SystemRandom::new();
        let _ = rng.fill(&mut session_token);

        if loopback_only {
            let std_v4 = bind_loopback_udp_socket()?;
            let local_v4 = std_v4.local_addr()?;
            let v4_socket = UdpSocket::from_std(std_v4)?;
            return Ok(Self {
                offer: DirectPunchOffer {
                    session_token,
                    nat_kind: NatKind::OpenOrCone,
                    candidates: vec![local_v4],
                },
                primary_nic: None,
                v4_socket: Some(v4_socket),
                v6_socket: None,
                loopback_only: true,
            });
        }

        let nics = discover_physical_interfaces().await;
        let primary_nic = nics.first().cloned();
        let v6_nic = nics.iter().find(|n| !n.ipv6_global.is_empty()).cloned();

        let v4_socket = bind_physical_udp_socket(primary_nic.as_ref(), false)
            .or_else(|_| bind_physical_udp_socket(None, false))
            .ok()
            .and_then(|s| UdpSocket::from_std(s).ok());

        let v6_socket = v6_nic.as_ref().and_then(|nic| {
            bind_physical_udp_socket(Some(nic), true)
                .ok()
                .and_then(|s| UdpSocket::from_std(s).ok())
        });

        let v4_local_port = v4_socket
            .as_ref()
            .and_then(|s| s.local_addr().ok())
            .map(|a| a.port())
            .unwrap_or(0);
        let primary_lan_v4 = primary_nic.as_ref().and_then(|n| n.ipv4.first().copied());

        // Run Multi-ISP STUN (v4), UPnP IGD (v4), and IPv6 STUN concurrently with a tight 650 ms cap.
        let v4_stun_fut = async {
            if let Some(ref sock) = v4_socket {
                Some(
                    probe_stun_on_socket(
                        sock,
                        extra_stun_servers,
                        false,
                        Duration::from_millis(650),
                    )
                    .await,
                )
            } else {
                None
            }
        };
        let v6_stun_fut = async {
            if let Some(ref sock) = v6_socket {
                Some(
                    probe_stun_on_socket(
                        sock,
                        extra_stun_servers,
                        true,
                        Duration::from_millis(450),
                    )
                    .await,
                )
            } else {
                None
            }
        };
        let upnp_fut = async {
            if let Some(lan_v4) = primary_lan_v4 {
                if v4_local_port != 0 && is_rfc1918_or_cgnat(lan_v4) {
                    return try_upnp_map_udp(lan_v4, v4_local_port, Duration::from_millis(450))
                        .await;
                }
            }
            None
        };

        let (v4_stun, v6_stun, upnp_addr) = tokio::join!(v4_stun_fut, v6_stun_fut, upnp_fut);

        let mut candidates: Vec<SocketAddr> = Vec::new();
        let mut push_cand = |addr: SocketAddr| {
            if addr.port() != 0 && !is_unsuitable_p2p_ip(addr.ip()) && !candidates.contains(&addr) {
                candidates.push(addr);
            }
        };

        // 1. Global IPv6 candidates (lowest latency when both peers have real global IPv6).
        if let Some(ref rep) = v6_stun {
            for &a in &rep.mapped_addrs {
                push_cand(a);
            }
        }
        if let (Some(ref nic), Some(ref sock)) = (&v6_nic, &v6_socket) {
            if let Ok(local) = sock.local_addr() {
                for &v6 in &nic.ipv6_global {
                    push_cand(SocketAddr::new(IpAddr::V6(v6), local.port()));
                }
            }
        }

        // 2. UPnP router-mapped external IPv4.
        if let Some(ext) = upnp_addr {
            push_cand(ext);
        }

        // 3. ALL distinct Multi-ISP STUN public IPv4s (solves corporate ISP split-routing!).
        let mut nat_kind = NatKind::Unknown;
        if let Some(ref rep) = v4_stun {
            nat_kind = rep.nat_kind;
            for &a in &rep.mapped_addrs {
                push_cand(a);
            }
        }

        // 4. Physical LAN IPv4 addresses (solves same-LAN / same-Wi-Fi direct 0.5 ms P2P).
        if v4_local_port != 0 {
            for nic in &nics {
                for &v4 in &nic.ipv4 {
                    push_cand(SocketAddr::new(IpAddr::V4(v4), v4_local_port));
                }
            }
        }

        info!(
            nic = ?primary_nic.as_ref().map(|n| n.friendly_name.as_deref().unwrap_or(&n.name)),
            nic_index = primary_nic.as_ref().map(|n| n.index).unwrap_or(0),
            ?nat_kind,
            candidates = ?candidates,
            "prepared physical-NIC-bypass direct P2P candidates"
        );

        Ok(Self {
            offer: DirectPunchOffer {
                session_token,
                nat_kind,
                candidates,
            },
            primary_nic,
            v4_socket,
            v6_socket,
            loopback_only: false,
        })
    }

    /// Execute 3-stage authenticated UDP hole-punching against `remote_offer` on our pinned
    /// physical UDP sockets, then immediately hand the exact winning punched socket to `noq`
    /// for a mutually-authenticated Ed25519 RPK TLS 1.3 QUIC handshake.
    pub async fn punch_and_establish(
        self,
        is_host: bool,
        local_secret: &SecretKey,
        remote_id: EndpointId,
        remote_offer: DirectPunchOffer,
    ) -> Result<DirectQuicLink, String> {
        self.punch_and_establish_with_rtt(is_host, local_secret, remote_id, remote_offer, None)
            .await
    }

    /// Variant of [`Self::punch_and_establish`] accepting the baseline signaling link's observed
    /// RTT so the hole-punching window scales automatically on high-RTT / congested relays without
    /// slowing down fast links (which still converge and exit immediately in ~15–60 ms).
    pub async fn punch_and_establish_with_rtt(
        mut self,
        is_host: bool,
        local_secret: &SecretKey,
        remote_id: EndpointId,
        remote_offer: DirectPunchOffer,
        signaling_rtt: Option<Duration>,
    ) -> Result<DirectQuicLink, String> {
        if remote_offer.candidates.is_empty() {
            return Err("remote peer offered zero direct UDP candidates".to_string());
        }

        let local_id = local_secret.public();
        let (host_id, client_id) = if is_host {
            (local_id, remote_id)
        } else {
            (remote_id, local_id)
        };
        let mut shared_token = [0u8; 16];
        for (i, token) in shared_token.iter_mut().enumerate() {
            *token = self.offer.session_token[i] ^ remote_offer.session_token[i];
        }
        let mac_key = derive_punch_mac_key(&shared_token, &host_id, &client_id);

        let v4_targets: Vec<SocketAddr> = remote_offer
            .candidates
            .iter()
            .copied()
            .filter(|a| a.is_ipv4())
            .collect();
        let v6_targets: Vec<SocketAddr> = remote_offer
            .candidates
            .iter()
            .copied()
            .filter(|a| a.is_ipv6())
            .collect();

        let v4_sock = self.v4_socket.take();
        let v6_sock = self.v6_socket.take();

        // Race IPv4 and IPv6 Stage 1+2 punching concurrently; first verified pair wins!
        let winner = match (v4_sock, v6_sock) {
            (Some(s4), Some(s6)) if !v4_targets.is_empty() && !v6_targets.is_empty() => {
                let s4_targets = v4_targets.clone();
                let s6_targets = v6_targets.clone();
                let mut f4 = Box::pin(run_primary_punch(
                    s4,
                    &s4_targets,
                    is_host,
                    &shared_token,
                    &mac_key,
                    self.offer.nat_kind,
                    remote_offer.nat_kind,
                    self.loopback_only,
                    signaling_rtt,
                ));
                let mut f6 = Box::pin(run_primary_punch(
                    s6,
                    &s6_targets,
                    is_host,
                    &shared_token,
                    &mac_key,
                    self.offer.nat_kind,
                    remote_offer.nat_kind,
                    self.loopback_only,
                    signaling_rtt,
                ));
                tokio::select! {
                    r4 = &mut f4 => match r4 {
                        Ok(win) => Ok(win),
                        Err(_) => f6.await,
                    },
                    r6 = &mut f6 => match r6 {
                        Ok(win) => Ok(win),
                        Err(_) => f4.await,
                    },
                }
            }
            (Some(s4), _) if !v4_targets.is_empty() => {
                run_primary_punch(
                    s4,
                    &v4_targets,
                    is_host,
                    &shared_token,
                    &mac_key,
                    self.offer.nat_kind,
                    remote_offer.nat_kind,
                    self.loopback_only,
                    signaling_rtt,
                )
                .await
            }
            (_, Some(s6)) if !v6_targets.is_empty() => {
                run_primary_punch(
                    s6,
                    &v6_targets,
                    is_host,
                    &shared_token,
                    &mac_key,
                    self.offer.nat_kind,
                    remote_offer.nat_kind,
                    self.loopback_only,
                    signaling_rtt,
                )
                .await
            }
            _ => Err("no compatible IPv4/IPv6 socket+candidate pair available".to_string()),
        };

        // Stage 3 fallback: if Stage 1+2 did not converge and at least one peer is behind a
        // Symmetric NAT (and we have IPv4 public candidates), run a bounded multi-socket birthday
        // attack on physical-NIC-pinned sockets!
        let (winning_sock, verified_remote) = match winner {
            Ok(w) => w,
            Err(first_err) => {
                let symmetric_involved = matches!(
                    self.offer.nat_kind,
                    NatKind::SymmetricSequential { .. } | NatKind::SymmetricRandom
                ) || matches!(
                    remote_offer.nat_kind,
                    NatKind::SymmetricSequential { .. } | NatKind::SymmetricRandom
                );
                let pub_v4_targets: Vec<SocketAddr> = v4_targets
                    .iter()
                    .copied()
                    .filter(|a| match a.ip() {
                        IpAddr::V4(v4) => !is_rfc1918_or_cgnat(v4) && !v4.is_loopback(),
                        IpAddr::V6(_) => false,
                    })
                    .collect();
                if !self.loopback_only && symmetric_involved && !pub_v4_targets.is_empty() {
                    debug!(
                        targets = ?pub_v4_targets,
                        "Stage 1+2 did not converge; running Stage 3 multi-socket birthday punch"
                    );
                    run_birthday_punch(
                        self.primary_nic.as_ref(),
                        &pub_v4_targets,
                        is_host,
                        &shared_token,
                        &mac_key,
                    )
                    .await
                    .map_err(|e| format!("{first_err}; birthday punch failed: {e}"))?
                } else {
                    return Err(first_err);
                }
            }
        };

        let local_addr = winning_sock
            .local_addr()
            .map_err(|e| format!("local_addr failed: {e}"))?;
        info!(
            is_host,
            %local_addr,
            %verified_remote,
            "authenticated direct UDP hole punched; upgrading exact socket to Ed25519 RPK QUIC"
        );

        // Drain any remaining buffered punch packets before transferring the exact OS socket to noq.
        let mut drain_buf = [0u8; 256];
        while winning_sock.try_recv_from(&mut drain_buf).is_ok() {}

        let std_sock = winning_sock
            .into_std()
            .map_err(|e| format!("tokio UdpSocket::into_std failed: {e}"))?;

        establish_noq_on_punched_socket(
            std_sock,
            local_addr,
            verified_remote,
            is_host,
            local_secret,
            remote_id,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_primary_punch(
    socket: UdpSocket,
    targets: &[SocketAddr],
    is_host: bool,
    shared_token: &[u8; 16],
    mac_key: &[u8; 32],
    local_nat: NatKind,
    remote_nat: NatKind,
    loopback_only: bool,
    signaling_rtt: Option<Duration>,
) -> Result<(UdpSocket, SocketAddr), String> {
    let syn_pkt = build_punch_pkt(KIND_SYN, is_host, shared_token, mac_key);
    let syn_ack_pkt = build_punch_pkt(KIND_SYN_ACK, is_host, shared_token, mac_key);
    let ack_pkt = build_punch_pkt(KIND_ACK, is_host, shared_token, mac_key);

    // Scale primary punch budget with the baseline signaling link's RTT so even congested
    // 1.5–2.5s overseas relays carrying an initial 4K IDR frame still leave plenty of overlap
    // between Host and Viewer punch bursts. Healthy links still return immediately in ~15–60 ms.
    let budget_ms = if loopback_only {
        2_000
    } else {
        let rtt_ms = signaling_rtt.map(|d| d.as_millis() as u64).unwrap_or(0);
        rtt_ms
            .saturating_mul(4)
            .saturating_add(3_500)
            .clamp(4_500, 12_000)
    };
    let total_budget = Duration::from_millis(budget_ms);
    let stage2_at =
        tokio::time::Instant::now() + Duration::from_millis((budget_ms / 3).clamp(1_500, 3_500));
    let deadline = tokio::time::Instant::now() + total_budget;

    let mut stage2_targets: Vec<SocketAddr> = Vec::new();
    let allow_stage2 = !loopback_only
        && (matches!(
            remote_nat,
            NatKind::SymmetricSequential { .. } | NatKind::SymmetricRandom | NatKind::Unknown
        ) || matches!(
            local_nat,
            NatKind::SymmetricSequential { .. } | NatKind::SymmetricRandom
        ));
    if allow_stage2 {
        for &t in targets {
            if let IpAddr::V4(v4) = t.ip() {
                if !is_rfc1918_or_cgnat(v4) && !v4.is_loopback() {
                    for port in symmetric_nat_probe_ports(t.port(), 48) {
                        let cand = SocketAddr::new(IpAddr::V4(v4), port);
                        if !targets.contains(&cand) && !stage2_targets.contains(&cand) {
                            stage2_targets.push(cand);
                        }
                    }
                }
            }
        }
    }

    let mut peer_verified_addr: Option<SocketAddr> = None;
    let mut got_syn_ack_or_ack = false;
    let mut sent_ack = false;
    let mut stage2_cursor = 0usize;
    let mut send_tick = tokio::time::interval(Duration::from_millis(45));
    send_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; 256];

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err("primary UDP hole-punch timed out".to_string());
        }
        tokio::select! {
            _ = send_tick.tick() => {
                if let Some(peer) = peer_verified_addr {
                    let _ = socket.send_to(&syn_ack_pkt, peer).await;
                    if got_syn_ack_or_ack {
                        let _ = socket.send_to(&ack_pkt, peer).await;
                    }
                } else {
                    for &t in targets {
                        let _ = socket.send_to(&syn_pkt, t).await;
                    }
                    if !stage2_targets.is_empty() && now >= stage2_at {
                        // Burst 16 stride-predicted ports per tick without flooding router conntrack.
                        for _ in 0..16 {
                            let idx = stage2_cursor % stage2_targets.len();
                            stage2_cursor = stage2_cursor.wrapping_add(1);
                            let _ = socket.send_to(&syn_pkt, stage2_targets[idx]).await;
                        }
                    }
                }
            }
            res = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)) => {
                let Ok(Ok((n, src))) = res else { continue };
                let Some((kind, sender_is_host)) = verify_punch_pkt(&buf[..n], shared_token, mac_key) else {
                    continue;
                };
                if sender_is_host == is_host {
                    // Ignore reflected self packets.
                    continue;
                }
                peer_verified_addr = Some(src);
                match kind {
                    KIND_SYN => {
                        let _ = socket.send_to(&syn_ack_pkt, src).await;
                    }
                    KIND_SYN_ACK => {
                        got_syn_ack_or_ack = true;
                        for _ in 0..3 {
                            let _ = socket.send_to(&ack_pkt, src).await;
                        }
                        sent_ack = true;
                        // Client can proceed immediately once it has sent ACK burst and given
                        // Host a tiny moment to observe ACK; Host waits briefly for ACK or proceeds.
                        if !is_host {
                            tokio::time::sleep(Duration::from_millis(35)).await;
                            return Ok((socket, src));
                        }
                    }
                    KIND_ACK => {
                        if !sent_ack {
                            for _ in 0..2 {
                                let _ = socket.send_to(&ack_pkt, src).await;
                            }
                        }
                        if !is_host {
                            tokio::time::sleep(Duration::from_millis(35)).await;
                        }
                        return Ok((socket, src));
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn run_birthday_punch(
    primary_nic: Option<&PhysicalInterface>,
    pub_v4_targets: &[SocketAddr],
    is_host: bool,
    shared_token: &[u8; 16],
    mac_key: &[u8; 32],
) -> Result<(UdpSocket, SocketAddr), String> {
    const EXTRA_SOCKETS: usize = 24;
    const PORTS_PER_SOCKET: usize = 64;

    let syn_pkt = build_punch_pkt(KIND_SYN, is_host, shared_token, mac_key);
    let syn_ack_pkt = build_punch_pkt(KIND_SYN_ACK, is_host, shared_token, mac_key);
    let ack_pkt = build_punch_pkt(KIND_ACK, is_host, shared_token, mac_key);

    let mut sockets = Vec::with_capacity(EXTRA_SOCKETS);
    for _ in 0..EXTRA_SOCKETS {
        if let Ok(s) = bind_physical_udp_socket(primary_nic, false)
            .or_else(|_| bind_physical_udp_socket(None, false))
        {
            if let Ok(ts) = UdpSocket::from_std(s) {
                sockets.push(ts);
            }
        }
    }
    if sockets.is_empty() {
        return Err("failed to bind birthday-attack UDP sockets".to_string());
    }

    let seed_base = u32::from_le_bytes([
        shared_token[0],
        shared_token[1],
        shared_token[2],
        shared_token[3],
    ]) ^ if is_host { 0x1111_2222 } else { 0x3333_4444 };

    // Spray disjoint birthday-paradox port sets from every secondary pinned socket.
    for (s_idx, sock) in sockets.iter().enumerate() {
        let ports = birthday_attack_ports(
            seed_base.wrapping_add(s_idx as u32 * 7919),
            PORTS_PER_SOCKET,
        );
        for &target in pub_v4_targets.iter().take(2) {
            for &port in &ports {
                let dst = SocketAddr::new(target.ip(), port);
                let _ = sock.send_to(&syn_pkt, dst).await;
            }
        }
    }

    let (win_tx, mut win_rx) = tokio::sync::mpsc::channel::<(usize, SocketAddr, u8)>(4);
    let cancel = Arc::new(tokio::sync::Notify::new());
    let shared_tok_copy = *shared_token;
    let mac_key_copy = *mac_key;

    // Wrap each socket in Arc for concurrent polling, then recover ownership of the winner.
    let arc_sockets: Vec<Arc<UdpSocket>> = sockets.into_iter().map(Arc::new).collect();
    let mut tasks = Vec::with_capacity(arc_sockets.len());
    for (idx, sock) in arc_sockets.iter().enumerate() {
        let s = Arc::clone(sock);
        let tx = win_tx.clone();
        let c = Arc::clone(&cancel);
        tasks.push(tokio::spawn(async move {
            let mut buf = [0u8; 256];
            loop {
                tokio::select! {
                    _ = c.notified() => break,
                    res = s.recv_from(&mut buf) => {
                        let Ok((n, src)) = res else { break };
                        if let Some((kind, sender_is_host)) = verify_punch_pkt(&buf[..n], &shared_tok_copy, &mac_key_copy) {
                            if sender_is_host != is_host {
                                let _ = tx.send((idx, src, kind)).await;
                                break;
                            }
                        }
                    }
                }
            }
        }));
    }
    drop(win_tx);

    let winner = tokio::time::timeout(Duration::from_millis(1_100), win_rx.recv())
        .await
        .ok()
        .flatten();
    cancel.notify_waiters();
    for t in tasks {
        t.abort();
        let _ = t.await;
    }

    let Some((win_idx, src, kind)) = winner else {
        return Err("birthday-attack multi-socket spray timed out".to_string());
    };

    // Unwrap the winning Arc<UdpSocket> now that all polling tasks have exited.
    let mut opt_sockets: Vec<Option<Arc<UdpSocket>>> = arc_sockets.into_iter().map(Some).collect();
    let win_arc = opt_sockets[win_idx]
        .take()
        .ok_or_else(|| "missing winning socket".to_string())?;
    drop(opt_sockets);
    let win_sock =
        Arc::try_unwrap(win_arc).map_err(|_| "winning socket still referenced".to_string())?;

    // Complete 3-way confirmation on the winning socket.
    match kind {
        KIND_SYN => {
            for _ in 0..3 {
                let _ = win_sock.send_to(&syn_ack_pkt, src).await;
            }
            let mut buf = [0u8; 256];
            let _ = tokio::time::timeout(Duration::from_millis(250), async {
                while let Ok((n, from)) = win_sock.recv_from(&mut buf).await {
                    if from == src
                        && matches!(
                            verify_punch_pkt(&buf[..n], shared_token, mac_key),
                            Some((KIND_SYN_ACK | KIND_ACK, sh)) if sh != is_host
                        )
                    {
                        let _ = win_sock.send_to(&ack_pkt, src).await;
                        break;
                    }
                }
            })
            .await;
        }
        KIND_SYN_ACK | KIND_ACK => {
            for _ in 0..3 {
                let _ = win_sock.send_to(&ack_pkt, src).await;
            }
            if !is_host {
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
        }
        _ => {}
    }

    Ok((win_sock, src))
}

async fn establish_noq_on_punched_socket(
    std_sock: std::net::UdpSocket,
    local_addr: SocketAddr,
    remote_addr: SocketAddr,
    is_host: bool,
    local_secret: &SecretKey,
    remote_id: EndpointId,
) -> Result<DirectQuicLink, String> {
    let runtime = Arc::new(noq::TokioRuntime);
    let ep_cfg = EndpointConfig::default();

    if is_host {
        let server_cfg = build_noq_server_config(local_secret, remote_id)?;
        let endpoint = Endpoint::new(ep_cfg, Some(server_cfg), std_sock, runtime)
            .map_err(|e| format!("noq server Endpoint::new failed: {e}"))?;
        let incoming = tokio::time::timeout(Duration::from_secs(4), endpoint.accept())
            .await
            .map_err(|_| "timed out waiting for direct QUIC incoming handshake".to_string())?
            .ok_or_else(|| "direct QUIC endpoint closed before accept".to_string())?;
        let conn = tokio::time::timeout(Duration::from_secs(4), incoming)
            .await
            .map_err(|_| "direct QUIC TLS 1.3 server handshake timed out".to_string())?
            .map_err(|e| format!("direct QUIC server handshake failed: {e}"))?;
        Ok(DirectQuicLink {
            endpoint,
            conn,
            remote_addr,
            local_addr,
        })
    } else {
        let client_cfg = build_noq_client_config(local_secret, remote_id)?;
        let endpoint = Endpoint::new(ep_cfg, None, std_sock, runtime)
            .map_err(|e| format!("noq client Endpoint::new failed: {e}"))?;
        endpoint.set_default_client_config(client_cfg);
        let connecting = endpoint
            .connect(remote_addr, "aether.direct")
            .map_err(|e| format!("noq client connect failed: {e}"))?;
        let conn = tokio::time::timeout(Duration::from_secs(4), connecting)
            .await
            .map_err(|_| "direct QUIC TLS 1.3 client handshake timed out".to_string())?
            .map_err(|e| format!("direct QUIC client handshake failed: {e}"))?;
        Ok(DirectQuicLink {
            endpoint,
            conn,
            remote_addr,
            local_addr,
        })
    }
}

fn build_direct_transport_config() -> Arc<TransportConfig> {
    let mut cfg = TransportConfig::default();
    cfg.keep_alive_interval(Some(Duration::from_secs(3)));
    if let Ok(idle) = IdleTimeout::try_from(Duration::from_secs(15)) {
        cfg.max_idle_timeout(Some(idle));
    }
    cfg.max_concurrent_bidi_streams(VarInt::from_u32(256));
    cfg.max_concurrent_uni_streams(VarInt::from_u32(256));
    cfg.stream_receive_window(VarInt::from_u32(16 * 1024 * 1024));
    cfg.receive_window(VarInt::from_u32(32 * 1024 * 1024));
    cfg.send_window(32 * 1024 * 1024);
    cfg.datagram_send_buffer_size(4 * 1024 * 1024);
    cfg.datagram_receive_buffer_size(Some(8 * 1024 * 1024));
    Arc::new(cfg)
}

#[allow(deprecated)]
fn ring_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn build_noq_server_config(
    local_secret: &SecretKey,
    expected_client_id: EndpointId,
) -> Result<ServerConfig, String> {
    let provider = ring_crypto_provider();
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("rustls server versions: {e}"))?
        .with_client_cert_verifier(Arc::new(PinnedEd25519ClientVerifier {
            expected_peer: expected_client_id,
        }))
        .with_cert_resolver(Arc::new(Ed25519RpkResolver::new(local_secret)));
    tls.alpn_protocols = vec![ALPN_AETHER_DIRECT_V1.to_vec()];
    let quic_tls = QuicServerConfig::try_from(tls)
        .map_err(|e| format!("QuicServerConfig conversion failed: {e}"))?;
    let mut server_cfg = ServerConfig::with_crypto(Arc::new(quic_tls));
    server_cfg.transport_config(build_direct_transport_config());
    Ok(server_cfg)
}

fn build_noq_client_config(
    local_secret: &SecretKey,
    expected_host_id: EndpointId,
) -> Result<ClientConfig, String> {
    let provider = ring_crypto_provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("rustls client versions: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedEd25519ServerVerifier {
            expected_peer: expected_host_id,
        }))
        .with_client_cert_resolver(Arc::new(Ed25519RpkResolver::new(local_secret)));
    tls.alpn_protocols = vec![ALPN_AETHER_DIRECT_V1.to_vec()];
    let quic_tls = QuicClientConfig::try_from(tls)
        .map_err(|e| format!("QuicClientConfig conversion failed: {e}"))?;
    let mut client_cfg = ClientConfig::new(Arc::new(quic_tls));
    client_cfg.transport_config(build_direct_transport_config());
    Ok(client_cfg)
}

fn derive_punch_mac_key(
    shared_token: &[u8; 16],
    host_id: &EndpointId,
    client_id: &EndpointId,
) -> [u8; 32] {
    let mut mat = [0u8; 80];
    mat[0..16].copy_from_slice(shared_token);
    mat[16..48].copy_from_slice(host_id.as_bytes());
    mat[48..80].copy_from_slice(client_id.as_bytes());
    blake3::derive_key("aether-desk-direct-punch-v1", &mat)
}

fn build_punch_pkt(
    kind: u8,
    is_host: bool,
    shared_token: &[u8; 16],
    mac_key: &[u8; 32],
) -> [u8; PUNCH_PKT_LEN] {
    let mut pkt = [0u8; PUNCH_PKT_LEN];
    pkt[0..8].copy_from_slice(PUNCH_MAGIC);
    pkt[8] = kind;
    pkt[9] = u8::from(is_host);
    pkt[10..26].copy_from_slice(shared_token);
    let mac = blake3::keyed_hash(mac_key, &pkt[0..26]);
    pkt[26..42].copy_from_slice(&mac.as_bytes()[0..16]);
    pkt
}

fn verify_punch_pkt(buf: &[u8], shared_token: &[u8; 16], mac_key: &[u8; 32]) -> Option<(u8, bool)> {
    if buf.len() != PUNCH_PKT_LEN || &buf[0..8] != PUNCH_MAGIC || &buf[10..26] != shared_token {
        return None;
    }
    let expected = blake3::keyed_hash(mac_key, &buf[0..26]);
    // Constant-time 16-byte MAC comparison.
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= buf[26 + i] ^ expected.as_bytes()[i];
    }
    if diff != 0 {
        return None;
    }
    let kind = buf[8];
    let sender_is_host = buf[9] != 0;
    Some((kind, sender_is_host))
}

fn is_rfc1918_or_cgnat(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

// ---------------------------------------------------------------------------
// Mutually-pinned RFC 7250 Ed25519 Raw Public Key TLS 1.3 for `noq`
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Ed25519RpkResolver {
    key: Arc<rustls::sign::CertifiedKey>,
}

impl Ed25519RpkResolver {
    fn new(secret: &SecretKey) -> Self {
        let signing_key = Arc::new(AetherEd25519SigningKey(secret.clone()));
        let spki = signing_key.spki();
        let cert = CertificateDer::from(spki.to_vec());
        Self {
            key: Arc::new(rustls::sign::CertifiedKey::new(vec![cert], signing_key)),
        }
    }
}

impl rustls::client::ResolvesClientCert for Ed25519RpkResolver {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[SignatureScheme],
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(Arc::clone(&self.key))
    }

    fn only_raw_public_keys(&self) -> bool {
        true
    }

    fn has_certs(&self) -> bool {
        true
    }
}

impl rustls::server::ResolvesServerCert for Ed25519RpkResolver {
    fn resolve(
        &self,
        _client_hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(Arc::clone(&self.key))
    }

    fn only_raw_public_keys(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
struct AetherEd25519SigningKey(SecretKey);

impl AetherEd25519SigningKey {
    fn spki(&self) -> SubjectPublicKeyInfoDer<'static> {
        rustls::sign::public_key_to_spki(&alg_id::ED25519, self.0.public().as_bytes())
    }
}

impl rustls::sign::SigningKey for AetherEd25519SigningKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn rustls::sign::Signer>> {
        if offered.contains(&SignatureScheme::ED25519) {
            Some(Box::new(self.clone()))
        } else {
            None
        }
    }

    fn algorithm(&self) -> rustls::SignatureAlgorithm {
        rustls::SignatureAlgorithm::ED25519
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        Some(self.spki())
    }
}

impl rustls::sign::Signer for AetherEd25519SigningKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        Ok(self.0.sign(message).to_bytes().to_vec())
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

#[derive(Debug)]
struct Ed25519VerifyAlg;

impl SignatureVerificationAlgorithm for Ed25519VerifyAlg {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let pk = PublicKey::try_from(public_key).map_err(|_| InvalidSignature)?;
        let sig = Signature::try_from(signature).map_err(|_| InvalidSignature)?;
        pk.verify(message, &sig).map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> rustls_pki_types::AlgorithmIdentifier {
        alg_id::ED25519
    }

    fn signature_alg_id(&self) -> rustls_pki_types::AlgorithmIdentifier {
        alg_id::ED25519
    }
}

const ED25519_VERIFY_ALG: Ed25519VerifyAlg = Ed25519VerifyAlg;
const SUPPORTED_ED25519_ALGS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[&ED25519_VERIFY_ALG],
    mapping: &[(SignatureScheme::ED25519, &[&ED25519_VERIFY_ALG])],
};

#[derive(Debug)]
struct PinnedEd25519ServerVerifier {
    expected_peer: EndpointId,
}

impl ServerCertVerifier for PinnedEd25519ServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        let expected_spki =
            rustls::sign::public_key_to_spki(&alg_id::ED25519, self.expected_peer.as_bytes());
        if SubjectPublicKeyInfoDer::from(end_entity.as_ref()) != expected_spki {
            warn!(expected = %self.expected_peer, "direct QUIC server RPK mismatch");
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &SUPPORTED_ED25519_ALGS,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SUPPORTED_ED25519_ALGS.supported_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct PinnedEd25519ClientVerifier {
    expected_peer: EndpointId,
}

impl ClientCertVerifier for PinnedEd25519ClientVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        let expected_spki =
            rustls::sign::public_key_to_spki(&alg_id::ED25519, self.expected_peer.as_bytes());
        if SubjectPublicKeyInfoDer::from(end_entity.as_ref()) != expected_spki {
            warn!(expected = %self.expected_peer, "direct QUIC client RPK mismatch");
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ));
        }
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &SUPPORTED_ED25519_ALGS,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SUPPORTED_ED25519_ALGS.supported_schemes()
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn direct_p2p_punch_hands_exact_socket_to_mutually_pinned_ed25519_noq_quic() {
        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let host_id = host_key.public();
        let client_id = client_key.public();

        let host_prep = DirectPunchPrepared::prepare(&[], true).await.unwrap();
        let client_prep = DirectPunchPrepared::prepare(&[], true).await.unwrap();

        let host_offer = host_prep.offer.clone();
        let client_offer = client_prep.offer.clone();

        let h_task = tokio::spawn(async move {
            host_prep
                .punch_and_establish(true, &host_key, client_id, client_offer)
                .await
        });
        let c_task = tokio::spawn(async move {
            client_prep
                .punch_and_establish(false, &client_key, host_id, host_offer)
                .await
        });

        let (h_res, c_res) = tokio::join!(h_task, c_task);
        let host_link = h_res.unwrap().expect("host direct QUIC link");
        let client_link = c_res.unwrap().expect("client direct QUIC link");

        // Verify bidirectional stream + datagram over the upgraded Ed25519-RPK direct QUIC link!
        let (mut c_tx, mut c_rx) = client_link.conn.open_bi().await.unwrap();
        let h_accept = tokio::spawn(async move {
            let (mut h_tx, mut h_rx) = host_link.conn.accept_bi().await.unwrap();
            let data = h_rx.read_to_end(1024).await.unwrap();
            h_tx.write_all(&data).await.unwrap();
            h_tx.finish().unwrap();
            let dgram = host_link.conn.read_datagram().await.unwrap();
            host_link.conn.send_datagram(dgram).unwrap();
            host_link
        });

        c_tx.write_all(b"AETHER_DIRECT_QUIC_OK").await.unwrap();
        c_tx.finish().unwrap();
        let echoed = c_rx.read_to_end(1024).await.unwrap();
        assert_eq!(echoed, b"AETHER_DIRECT_QUIC_OK");

        client_link
            .conn
            .send_datagram(bytes::Bytes::from_static(b"DGRAM_PING"))
            .unwrap();
        let dgram_echo = client_link.conn.read_datagram().await.unwrap();
        assert_eq!(&dgram_echo[..], b"DGRAM_PING");

        let host_link = h_accept.await.unwrap();
        client_link.conn.close(0u32.into(), b"done");
        host_link.conn.close(0u32.into(), b"done");
        client_link.endpoint.close(0u32.into(), b"done");
        host_link.endpoint.close(0u32.into(), b"done");
    }

    #[tokio::test]
    #[ignore = "live network multi-ISP STUN + physical NIC diagnostic probe"]
    async fn live_prepare_physical_nic_and_multi_stun_probe() {
        let t0 = std::time::Instant::now();
        let prep = DirectPunchPrepared::prepare(&[], false)
            .await
            .expect("live prepare");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "LIVE_PREPARE ({ms:.1} ms): nic={:?} idx={} nat={:?} candidates={:?}",
            prep.primary_nic
                .as_ref()
                .map(|n| (&n.name, &n.friendly_name)),
            prep.primary_nic.as_ref().map(|n| n.index).unwrap_or(0),
            prep.offer.nat_kind,
            prep.offer.candidates
        );
        assert!(!prep.offer.candidates.is_empty());
    }

    #[tokio::test]
    async fn direct_p2p_rejects_wrong_ed25519_peer_identity() {
        let host_key = SecretKey::generate();
        let client_key = SecretKey::generate();
        let wrong_id = SecretKey::generate().public();

        let host_prep = DirectPunchPrepared::prepare(&[], true).await.unwrap();
        let client_prep = DirectPunchPrepared::prepare(&[], true).await.unwrap();
        let host_offer = host_prep.offer.clone();
        let client_offer = client_prep.offer.clone();
        let client_id = client_key.public();

        let h_task = tokio::spawn(async move {
            host_prep
                .punch_and_establish(true, &host_key, client_id, client_offer)
                .await
        });
        let c_task = tokio::spawn(async move {
            // Client expects `wrong_id`, so punch MAC fails (and even if bypassed, RPK TLS rejects!)
            client_prep
                .punch_and_establish(false, &client_key, wrong_id, host_offer)
                .await
        });

        let (h_res, c_res) = tokio::join!(h_task, c_task);
        assert!(h_res.unwrap().is_err());
        assert!(c_res.unwrap().is_err());
    }
}
