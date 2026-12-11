//! Pure-Rust RFC 5389 STUN Binding client + multi-ISP public address discovery + NAT classifier
//! + best-effort UPnP IGD gateway port mapper.
//!
//! Runs directly on the **exact physical-NIC-pinned UDP socket** that will later be handed to
//! `noq::Endpoint` for direct QUIC, guaranteeing:
//! 1. Clash/Mihomo/Surge/VPN TUN adapters are bypassed during public IP discovery.
//! 2. Multi-homed ISP split-routing (e.g. corporate Telecom / Unicom / Overseas egress) discovers
//!    **every distinct external `(public_ip, mapped_port)`** instead of only one relay-facing IP.
//! 3. Observed NAT port behavior classifies `OpenOrCone` vs `SymmetricSequential` vs
//!    `SymmetricRandom` in ~40–250 ms without blocking session startup.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use aether_protocol::control::NatKind;
use tokio::net::UdpSocket;
use tracing::{debug, trace};

use crate::iroh_backend::is_unsuitable_p2p_ip;

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Multi-ISP + global public RFC 5389 STUN endpoints queried in parallel so split-routed networks
/// (corporate/campus multi-ISP egress) uncover every public egress IP on the exact same UDP port.
pub const DEFAULT_STUN_SERVERS: &[(&str, u16)] = &[
    ("stun.miwifi.com", 3478),
    ("stun.chat.bilibili.com", 3478),
    ("stun.cloudflare.com", 3478),
    ("stun.l.google.com", 19302),
    ("stun1.l.google.com", 19302),
];

/// Summary of public addresses and NAT mapping behavior observed on a single UDP socket.
#[derive(Debug, Clone)]
pub struct StunDiscoveryReport {
    pub mapped_addrs: Vec<SocketAddr>,
    pub nat_kind: NatKind,
    pub responses: usize,
}

/// Build a 20-byte RFC 5389 STUN Binding Request with the given 12-byte transaction ID.
pub fn encode_binding_request(tx_id: [u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(&tx_id);
    pkt
}

/// Parse an RFC 5389 STUN Binding Response, returning `(tx_id, mapped_socket_addr)`.
pub fn decode_binding_response(buf: &[u8]) -> Option<([u8; 12], SocketAddr)> {
    if buf.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let cookie = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if msg_type != STUN_BINDING_RESPONSE || cookie != STUN_MAGIC_COOKIE {
        return None;
    }
    if buf.len() < 20 + msg_len {
        return None;
    }

    let mut tx_id = [0u8; 12];
    tx_id.copy_from_slice(&buf[8..20]);

    let mut pos = 20usize;
    let end = 20 + msg_len;
    let mut fallback_mapped: Option<SocketAddr> = None;

    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
        let attr_len = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) as usize;
        pos += 4;
        if pos + attr_len > end {
            break;
        }
        let val = &buf[pos..pos + attr_len];
        if attr_type == ATTR_XOR_MAPPED_ADDRESS {
            if let Some(addr) = parse_xor_mapped(val, &tx_id) {
                return Some((tx_id, addr));
            }
        } else if attr_type == ATTR_MAPPED_ADDRESS && fallback_mapped.is_none() {
            fallback_mapped = parse_mapped(val);
        }
        // STUN attributes are padded to 4-byte boundaries.
        pos += (attr_len + 3) & !3;
    }

    fallback_mapped.map(|a| (tx_id, a))
}

fn parse_xor_mapped(val: &[u8], tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if val.len() < 8 {
        return None;
    }
    let family = val[1];
    let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
    match family {
        0x01 => {
            let xip = u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(xip)), xport))
        }
        0x02 if val.len() >= 20 => {
            let mut mask = [0u8; 16];
            mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            mask[4..16].copy_from_slice(tx_id);
            let mut octets = [0u8; 16];
            for i in 0..16 {
                octets[i] = val[4 + i] ^ mask[i];
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), xport))
        }
        _ => None,
    }
}

fn parse_mapped(val: &[u8]) -> Option<SocketAddr> {
    if val.len() < 8 {
        return None;
    }
    let family = val[1];
    let port = u16::from_be_bytes([val[2], val[3]]);
    match family {
        0x01 => Some(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(val[4], val[5], val[6], val[7])),
            port,
        )),
        0x02 if val.len() >= 20 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&val[4..20]);
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// Probe multiple STUN servers concurrently on `socket` (IPv4 or IPv6) within `timeout`,
/// returning every distinct valid external `SocketAddr` observed plus the inferred `NatKind`.
///
/// Any non-STUN datagrams received during the short discovery window are discarded safely.
pub async fn probe_stun_on_socket(
    socket: &UdpSocket,
    extra_servers: &[SocketAddr],
    is_ipv6: bool,
    timeout: Duration,
) -> StunDiscoveryReport {
    let mut targets: Vec<SocketAddr> = Vec::new();
    for &addr in extra_servers {
        if addr.is_ipv6() == is_ipv6 && !is_unsuitable_p2p_ip(addr.ip()) && !targets.contains(&addr)
        {
            targets.push(addr);
        }
    }

    // Resolve default STUN hostnames in parallel with a tight cap so broken DNS never stalls us.
    let resolve_futs = DEFAULT_STUN_SERVERS.iter().map(|&(host, port)| async move {
        let lookup = tokio::time::timeout(
            Duration::from_millis(350),
            tokio::net::lookup_host((host, port)),
        )
        .await;
        let Ok(Ok(addrs)) = lookup else {
            return Vec::new();
        };
        addrs
            .filter(|a| a.is_ipv6() == is_ipv6 && !is_unsuitable_p2p_ip(a.ip()))
            .take(2)
            .collect::<Vec<_>>()
    });
    let resolved = futures_join_all_bounded(resolve_futs).await;
    for list in resolved {
        for addr in list {
            if !targets.contains(&addr) {
                targets.push(addr);
            }
        }
    }

    if targets.is_empty() {
        return StunDiscoveryReport {
            mapped_addrs: Vec::new(),
            nat_kind: NatKind::UdpBlocked,
            responses: 0,
        };
    }

    let mut pending: HashMap<[u8; 12], SocketAddr> = HashMap::new();
    let base_seed = Instant::now().elapsed().as_nanos() as u64 ^ 0xA374_5700_u64;
    for (idx, &target) in targets.iter().enumerate() {
        let tx_id = make_tx_id(base_seed, idx as u32);
        let req = encode_binding_request(tx_id);
        if socket.send_to(&req, target).await.is_ok() {
            pending.insert(tx_id, target);
        }
    }

    let mut observed: Vec<(SocketAddr, SocketAddr)> = Vec::new(); // (server, mapped)
    let mut mapped_addrs: Vec<SocketAddr> = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;
    let mut retry_sent = false;
    let retry_at = tokio::time::Instant::now() + timeout / 2;
    let mut buf = [0u8; 512];

    while !pending.is_empty() {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        // Once we already have >= 3 distinct STUN responses, wait at most 80 ms for stragglers.
        let effective_deadline = if observed.len() >= 3 {
            deadline.min(now + Duration::from_millis(80))
        } else {
            deadline
        };
        let wait_until = if !retry_sent && retry_at < effective_deadline {
            retry_at
        } else {
            effective_deadline
        };

        match tokio::time::timeout_at(wait_until, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, _src))) => {
                if let Some((tx_id, mapped)) = decode_binding_response(&buf[..n]) {
                    if let Some(server) = pending.remove(&tx_id) {
                        if !is_unsuitable_p2p_ip(mapped.ip()) && mapped.port() != 0 {
                            trace!(%server, %mapped, "STUN Binding Response");
                            observed.push((server, mapped));
                            if !mapped_addrs.contains(&mapped) {
                                mapped_addrs.push(mapped);
                            }
                        }
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {
                if !retry_sent && tokio::time::Instant::now() >= retry_at && observed.len() < 2 {
                    retry_sent = true;
                    for (&tx_id, &target) in &pending {
                        let req = encode_binding_request(tx_id);
                        let _ = socket.send_to(&req, target).await;
                    }
                } else {
                    break;
                }
            }
        }
    }

    let nat_kind = classify_nat(&observed);
    debug!(
        is_ipv6,
        responses = observed.len(),
        mapped = ?mapped_addrs,
        ?nat_kind,
        "completed multi-STUN discovery on physical UDP socket"
    );
    StunDiscoveryReport {
        mapped_addrs,
        nat_kind,
        responses: observed.len(),
    }
}

/// Classify NAT mapping behavior from multi-server STUN observations on the SAME local UDP port.
pub fn classify_nat(observed: &[(SocketAddr, SocketAddr)]) -> NatKind {
    if observed.is_empty() {
        return NatKind::UdpBlocked;
    }
    if observed.len() == 1 {
        return NatKind::OpenOrCone;
    }
    let first_port = observed[0].1.port();
    if observed.iter().all(|(_, m)| m.port() == first_port) {
        // Even on multi-homed ISP split-routing (different public IPs per ISP), preserving the
        // exact same mapped port means the peer can punch every egress IP directly on this port!
        return NatKind::OpenOrCone;
    }

    // Ports differ across STUN servers -> Symmetric NAT. Check whether port deltas are small/sequential.
    let mut ports: Vec<u16> = observed.iter().map(|(_, m)| m.port()).collect();
    ports.sort_unstable();
    ports.dedup();
    let max_span = ports
        .last()
        .copied()
        .unwrap_or(0)
        .saturating_sub(ports.first().copied().unwrap_or(0));
    if max_span <= 64 {
        let step =
            ((max_span as i32) / (ports.len().saturating_sub(1).max(1) as i32)).clamp(1, 32) as i16;
        NatKind::SymmetricSequential { stride: step }
    } else {
        NatKind::SymmetricRandom
    }
}

/// Best-effort UPnP IGD UDP port mapping on the physical gateway router for `local_addr`.
/// Returns the externally mapped `SocketAddr` when the home router supports UPnP IGD.
pub async fn try_upnp_map_udp(
    local_v4: Ipv4Addr,
    local_port: u16,
    timeout: Duration,
) -> Option<SocketAddr> {
    let mut opts = igd_next::SearchOptions::default();
    opts.bind_addr = SocketAddr::V4(SocketAddrV4::new(local_v4, 0));
    opts.timeout = Some(timeout);
    let gw = tokio::time::timeout(timeout, igd_next::aio::tokio::search_gateway(opts))
        .await
        .ok()?
        .ok()?;
    let ext_ip = tokio::time::timeout(timeout, gw.get_external_ip())
        .await
        .ok()?
        .ok()?;
    if is_unsuitable_p2p_ip(ext_ip) {
        return None;
    }
    let local_sock = SocketAddr::V4(SocketAddrV4::new(local_v4, local_port));
    // Prefer mapping the exact same external port first; fall back to router-chosen external port.
    if tokio::time::timeout(
        timeout,
        gw.add_port(
            igd_next::PortMappingProtocol::UDP,
            local_port,
            local_sock,
            3600,
            "AetherDesk Direct P2P",
        ),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some()
    {
        return Some(SocketAddr::new(ext_ip, local_port));
    }
    let mapped_port = tokio::time::timeout(
        timeout,
        gw.add_any_port(
            igd_next::PortMappingProtocol::UDP,
            local_sock,
            3600,
            "AetherDesk Direct P2P",
        ),
    )
    .await
    .ok()?
    .ok()?;
    Some(SocketAddr::new(ext_ip, mapped_port))
}

fn make_tx_id(seed: u64, idx: u32) -> [u8; 12] {
    let mut hash_in = [0u8; 16];
    hash_in[0..8].copy_from_slice(&seed.to_le_bytes());
    hash_in[8..12].copy_from_slice(&idx.to_le_bytes());
    let pid = std::process::id();
    hash_in[12..16].copy_from_slice(&pid.to_le_bytes());
    let digest = blake3::hash(&hash_in);
    let mut tx_id = [0u8; 12];
    tx_id.copy_from_slice(&digest.as_bytes()[0..12]);
    tx_id
}

async fn futures_join_all_bounded<F, T>(futs: impl Iterator<Item = F>) -> Vec<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let mut handles = Vec::new();
    for f in futs {
        handles.push(tokio::spawn(f));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(v) = h.await {
            out.push(v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_binding_request_and_xor_mapped_response_roundtrip() {
        let tx_id = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC,
        ];
        let req = encode_binding_request(tx_id);
        assert_eq!(&req[0..2], &0x0001u16.to_be_bytes());
        assert_eq!(&req[4..8], &STUN_MAGIC_COOKIE.to_be_bytes());
        assert_eq!(&req[8..20], &tx_id);

        // Construct synthetic RFC 5389 XOR-MAPPED-ADDRESS response for 122.224.103.73:52685
        let ip = Ipv4Addr::new(122, 224, 103, 73);
        let port = 52685u16;
        let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        let xip = u32::from(ip) ^ STUN_MAGIC_COOKIE;
        let mut resp = Vec::new();
        resp.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        resp.extend_from_slice(&12u16.to_be_bytes());
        resp.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp.extend_from_slice(&tx_id);
        resp.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        resp.extend_from_slice(&8u16.to_be_bytes());
        resp.extend_from_slice(&[0x00, 0x01]);
        resp.extend_from_slice(&xport.to_be_bytes());
        resp.extend_from_slice(&xip.to_be_bytes());

        let (got_tx, got_addr) = decode_binding_response(&resp).expect("valid STUN response");
        assert_eq!(got_tx, tx_id);
        assert_eq!(got_addr, SocketAddr::new(IpAddr::V4(ip), port));
    }

    #[test]
    fn classifies_multihomed_port_preserving_vs_symmetric_nat() {
        let s1: SocketAddr = "111.206.174.3:3478".parse().unwrap();
        let s2: SocketAddr = "106.13.249.54:3478".parse().unwrap();
        // Multi-homed ISP split-routing with preserved port -> OpenOrCone!
        let multi_isp = vec![
            (s1, "101.71.133.201:52685".parse().unwrap()),
            (s2, "122.224.103.73:52685".parse().unwrap()),
        ];
        assert_eq!(classify_nat(&multi_isp), NatKind::OpenOrCone);

        // Sequential symmetric NAT (+2 stride)
        let seq = vec![
            (s1, "101.71.133.201:41000".parse().unwrap()),
            (s2, "101.71.133.201:41002".parse().unwrap()),
        ];
        assert_eq!(
            classify_nat(&seq),
            NatKind::SymmetricSequential { stride: 2 }
        );

        // Random symmetric NAT
        let rand_nat = vec![
            (s1, "101.71.133.201:21345".parse().unwrap()),
            (s2, "101.71.133.201:54321".parse().unwrap()),
        ];
        assert_eq!(classify_nat(&rand_nat), NatKind::SymmetricRandom);
    }
}
