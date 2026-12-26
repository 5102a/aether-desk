//! On-demand, link-local address hints for desktop pairing. Receiving a hint never
//! opens a connection or changes an ACL. QUIC and the pairing inbox still verify
//! identity and require a separate decision on the host.
use super::AetherEndpoint;
use crate::p2p_boost::is_physical_interface;
use iroh::{EndpointAddr, EndpointId, SecretKey, Signature, TransportAddr, Watcher};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{net::UdpSocket, task::JoinSet, time::timeout};
use tracing::debug;

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 65, 68);
const PORT: u16 = 18107;
const QUERY: &[u8; 8] = b"AD-LAN1?";
const REPLY: &[u8; 8] = b"AD-LAN1!";
// Different domain from challenge replies. A presence announcement is only
// eligible for the foreground picker, never for reconnecting a saved device.
const PRESENT: &[u8; 8] = b"AD-LAN1+";
const NAME_LIMIT: usize = 64;
const QUERY_LEN: usize = 192;
const WINDOW: Duration = Duration::from_secs(120);

#[derive(Clone, Default)]
pub(super) struct Visibility {
    until: Arc<Mutex<Option<Instant>>>,
    listeners: Arc<AtomicUsize>,
    changed: Arc<tokio::sync::Notify>,
}

struct Listening<'a>(&'a Visibility);

impl Drop for Listening<'_> {
    fn drop(&mut self) {
        self.0.listeners.fetch_sub(1, Ordering::Release);
    }
}

impl Visibility {
    fn listening(&self) -> Listening<'_> {
        self.listeners.fetch_add(1, Ordering::Release);
        Listening(self)
    }

    fn ready(&self) -> bool {
        self.listeners.load(Ordering::Acquire) != 0
    }

    fn remaining(&self) -> Duration {
        self.until
            .lock()
            .ok()
            .and_then(|until| *until)
            .map(|until| until.saturating_duration_since(Instant::now()))
            .unwrap_or_default()
    }

    fn open(&self) -> bool {
        !self.remaining().is_zero()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct NearbyDevice {
    pub id: String,
    pub label: String,
    pub direct_addr: SocketAddrV4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Network {
    ip: Ipv4Addr,
    mask: u32,
}

impl Network {
    fn contains(self, ip: Ipv4Addr) -> bool {
        ip.is_private() && (ip.to_bits() & self.mask) == (self.ip.to_bits() & self.mask)
    }
}

async fn networks() -> Vec<Network> {
    tokio::task::spawn_blocking(|| {
        let mut result = Vec::new();
        for iface in netdev::get_interfaces()
            .into_iter()
            .filter(is_physical_interface)
        {
            for net in iface.ipv4 {
                let ip = net.addr();
                if ip.is_private() && net.prefix_len() >= 8 && net.prefix_len() <= 30 {
                    let link = Network {
                        ip,
                        mask: u32::MAX << (32 - net.prefix_len()),
                    };
                    if !result.contains(&link) {
                        result.push(link);
                    }
                }
            }
        }
        result.truncate(8);
        result
    })
    .await
    .unwrap_or_default()
}

// A reconnect asks about a device whose key the viewer already has. Avoid
// multicasting a durable device identifier. This tag confers no authority.
fn lookup_tag(nonce: &[u8], id: EndpointId) -> [u8; 16] {
    let mut h = blake3::Hasher::new();
    h.update(QUERY);
    h.update(nonce);
    h.update(id.as_bytes());
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&h.finalize().as_bytes()[..16]);
    tag
}

fn query(nonce: [u8; 16], target: Option<EndpointId>) -> [u8; QUERY_LEN] {
    // Pad to the maximum reply size so a query cannot amplify network traffic.
    let mut wire = [0; QUERY_LEN];
    wire[..8].copy_from_slice(QUERY);
    wire[8..24].copy_from_slice(&nonce);
    if let Some(id) = target {
        wire[24..40].copy_from_slice(&lookup_tag(&nonce, id));
    }
    wire
}

fn label(text: &str) -> String {
    let mut name = String::new();
    for ch in text.trim().chars().filter(|c| {
        !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        if name.len() + ch.len_utf8() > NAME_LIMIT {
            break;
        }
        name.push(ch);
    }
    name
}

fn reply(
    key: &SecretKey,
    msg: &[u8],
    visible: bool,
    addr: SocketAddrV4,
    name: &str,
) -> Option<Vec<u8>> {
    if msg.len() != QUERY_LEN || &msg[..8] != QUERY || msg[40..].iter().any(|&b| b != 0) {
        return None;
    }
    let browse = msg[24..40] == [0; 16];
    if (browse && !visible) || (!browse && msg[24..40] != lookup_tag(&msg[8..24], key.public())) {
        return None;
    }
    Some(signed_hint(
        key,
        REPLY,
        &msg[8..24],
        addr,
        browse.then_some(name),
    ))
}

fn signed_hint(
    key: &SecretKey,
    kind: &[u8; 8],
    stamp: &[u8],
    addr: SocketAddrV4,
    name: Option<&str>,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(QUERY_LEN);
    buf.extend_from_slice(kind);
    buf.extend_from_slice(stamp);
    buf.extend_from_slice(&addr.ip().octets());
    buf.extend_from_slice(&addr.port().to_be_bytes());
    if let Some(name) = name {
        buf.extend_from_slice(key.public().as_bytes());
        buf.extend_from_slice(label(name).as_bytes());
    }
    buf.extend_from_slice(&key.sign(&buf).to_bytes());
    buf
}

fn presence_stamp(seconds: u64) -> [u8; 16] {
    let mut stamp = [0; 16];
    stamp[..8].copy_from_slice(&seconds.to_be_bytes());
    stamp
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn parse_presence(packet: &[u8], source: SocketAddrV4, now: u64) -> Option<NearbyDevice> {
    let seconds = u64::from_be_bytes(packet.get(8..16)?.try_into().ok()?);
    if now.abs_diff(seconds) > 5 {
        return None;
    }
    parse_hint(packet, PRESENT, presence_stamp(seconds), source, None)
}

fn parse_reply(
    packet: &[u8],
    nonce: [u8; 16],
    source: SocketAddrV4,
    target: Option<EndpointId>,
) -> Option<NearbyDevice> {
    parse_hint(packet, REPLY, nonce, source, target)
}

fn parse_hint(
    packet: &[u8],
    kind: &[u8; 8],
    nonce: [u8; 16],
    source: SocketAddrV4,
    target: Option<EndpointId>,
) -> Option<NearbyDevice> {
    if packet.len() > QUERY_LEN
        || packet.len() < 94
        || source.port() != PORT
        || !source.ip().is_private()
    {
        return None;
    }
    let (msg, sig) = packet.split_at(packet.len() - 64);
    if &msg[..8] != kind || msg[8..24] != nonce || msg[24..28] != source.ip().octets() {
        return None;
    }
    let port = u16::from_be_bytes(msg[28..30].try_into().ok()?);
    if port == 0 {
        return None;
    }
    let (id, name) = match target {
        Some(id) if msg.len() == 30 => (id, String::new()),
        Some(_) => return None,
        None => {
            let id = EndpointId::from_bytes(msg.get(30..62)?.try_into().ok()?).ok()?;
            let raw = std::str::from_utf8(&msg[62..]).ok()?;
            if raw.len() > NAME_LIMIT {
                return None;
            }
            (id, label(raw))
        }
    };
    id.verify(msg, &Signature::try_from(sig).ok()?).ok()?;
    Some(NearbyDevice {
        id: id.to_string(),
        label: name,
        direct_addr: SocketAddrV4::new(*source.ip(), port),
    })
}

fn socket(local: SocketAddrV4, reuse: bool) -> io::Result<Socket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(reuse)?;
    // BSD requires SO_REUSEPORT on each listener for multiple local desktop
    // instances to receive the same multicast. Never enable it on client sockets.
    #[cfg(target_os = "macos")]
    if reuse {
        sock.set_reuse_port(true)?;
    }
    sock.set_nonblocking(true)?;
    sock.bind(&local.into())?;
    Ok(sock)
}

fn as_udp(sock: Socket) -> io::Result<UdpSocket> {
    UdpSocket::from_std(sock.into())
}

fn multicast_listener(links: &[Network]) -> io::Result<(UdpSocket, Vec<Network>)> {
    let sock = socket(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT), true)?;
    let mut joined = Vec::new();
    for link in links {
        if sock.join_multicast_v4(&GROUP, &link.ip).is_ok() {
            joined.push(*link);
        }
    }
    if joined.is_empty() {
        return Err(io::ErrorKind::AddrNotAvailable.into());
    }
    sock.set_multicast_ttl_v4(1)?;
    Ok((as_udp(sock)?, joined))
}

fn local_addr(ep: &AetherEndpoint, link: &Network) -> Option<SocketAddrV4> {
    ep.endpoint_addr()
        .ip_addrs()
        .find(|a| a.ip() == link.ip)
        .map(|a| SocketAddrV4::new(link.ip, a.port()))
}

// LANs can deliver multicast in only one direction. Send a short-lived,
// signed picker hint from the host only during explicit public visibility.
// When hidden this future sleeps indefinitely without periodic wakeups.
async fn announce(ep: &AetherEndpoint, name: &str, sock: &UdpSocket, joined: &[Network]) {
    loop {
        if !ep.nearby.open() {
            ep.nearby.changed.notified().await;
            continue;
        }
        for link in joined {
            let Some(addr) = local_addr(ep, link) else {
                continue;
            };
            if socket2::SockRef::from(sock)
                .set_multicast_if_v4(&link.ip)
                .is_err()
            {
                continue;
            }
            let bytes = signed_hint(
                &ep.secret_key,
                PRESENT,
                &presence_stamp(unix_seconds()),
                addr,
                Some(name),
            );
            if ep.nearby.open() {
                let _ = sock.send_to(&bytes, SocketAddrV4::new(GROUP, PORT)).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn listen(ep: &AetherEndpoint, name: &str, links: &[Network]) -> io::Result<()> {
    let (sock, joined) = multicast_listener(links)?;
    let presence = announce(ep, name, &sock, &joined);
    tokio::pin!(presence);
    let _listening = ep.nearby.listening();
    let mut buf = [0u8; QUERY_LEN + 1];
    let mut since = Instant::now();
    let mut budget = 16;
    loop {
        let (n, from) = tokio::select! {
            _ = &mut presence => return Ok(()),
            recv = sock.recv_from(&mut buf) => recv?,
        };
        let SocketAddr::V4(from) = from else { continue };
        if n != QUERY_LEN || from.port() < 1024 || from.port() == PORT || &buf[..8] != QUERY {
            continue;
        }
        if since.elapsed() >= Duration::from_secs(1) {
            budget = 16;
            since = Instant::now();
        }
        if budget == 0 {
            continue;
        }
        let Some(link) = joined.iter().find(|link| link.contains(*from.ip())) else {
            continue;
        };
        let Some(addr) = local_addr(ep, link) else {
            continue;
        };
        if let Some(bytes) = reply(&ep.secret_key, &buf[..n], ep.nearby.open(), addr, name) {
            budget -= 1;
            let _ = sock.send_to(&bytes, from).await;
        }
    }
}

impl AetherEndpoint {
    /// Lasts at most two minutes. The caller can hide immediately on dialog close.
    pub fn set_nearby_visible(&self, visible: bool) {
        if let Ok(mut until) = self.nearby.until.lock() {
            *until = visible.then(|| Instant::now() + WINDOW);
            if visible {
                self.nearby.changed.notify_one();
            }
        }
    }

    /// A discovery window has no effect until a listener has actually joined
    /// the group. Network changes or cancellation immediately drop that state.
    pub fn nearby_ready(&self) -> bool {
        self.nearby.ready()
            && self
                .endpoint_addr()
                .ip_addrs()
                .any(|ip| matches!(ip, SocketAddr::V4(v4) if v4.ip().is_private()))
    }

    pub fn nearby_seconds_left(&self) -> u64 {
        if !self.nearby_ready() {
            return 0;
        }
        let d = self.nearby.remaining();
        d.as_secs() + u64::from(d.subsec_nanos() > 0)
    }

    /// Run only alongside an active desktop host. Dropping this future drops all sockets.
    pub async fn serve_nearby(&self, name: &str) {
        if self.config.bind_loopback_only {
            return;
        }
        let mut changes = self.endpoint.watch_addr();
        loop {
            let links = networks().await;
            let _ = changes.get();
            tokio::select! {
                _ = self.endpoint.closed() => return,
                change = changes.updated() => if change.is_err() { return; },
                Err(err) = listen(self, name, &links) => {
                    debug!(%err, "local discovery unavailable; pairing links remain usable");
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            }
        }
    }
}

async fn browse_link(link: Network, target: Option<EndpointId>) -> io::Result<Vec<NearbyDevice>> {
    let sock = socket(SocketAddrV4::new(link.ip, 0), false)?;
    sock.set_multicast_if_v4(&link.ip)?;
    sock.set_multicast_ttl_v4(1)?;
    let sock = as_udp(sock)?;
    let mut nonce = [0; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| io::Error::other("discovery nonce unavailable"))?;
    let msg = query(nonce, target);
    let mut buf = [0; QUERY_LEN + 1];
    let mut devices = Vec::new();
    let attempts = if target.is_some() { 3 } else { 2 };
    let wait = Duration::from_millis(if target.is_some() { 150 } else { 375 });
    for _ in 0..attempts {
        sock.send_to(&msg, SocketAddrV4::new(GROUP, PORT)).await?;
        let deadline = tokio::time::Instant::now() + wait;
        // Cap work per request, including malformed datagrams.
        for _ in 0..64 {
            let Ok(result) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await
            else {
                break;
            };
            let (n, SocketAddr::V4(from)) = result? else {
                continue;
            };
            if !link.contains(*from.ip()) {
                continue;
            }
            if let Some(device) = parse_reply(&buf[..n], nonce, from, target) {
                devices.push(device);
                if target.is_some() {
                    return Ok(devices);
                }
            }
        }
    }
    Ok(devices)
}

async fn collect_presence(links: Vec<Network>) -> io::Result<Vec<NearbyDevice>> {
    let (sock, joined) = multicast_listener(&links)?;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(750);
    let mut buf = [0; QUERY_LEN + 1];
    let mut devices = Vec::new();
    for _ in 0..128 {
        let Ok(result) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await else {
            break;
        };
        let (n, SocketAddr::V4(from)) = result? else {
            continue;
        };
        if !joined.iter().any(|link| link.contains(*from.ip())) {
            continue;
        }
        if let Some(device) = parse_presence(&buf[..n], from, unix_seconds()) {
            devices.push(device);
        }
    }
    Ok(devices)
}

async fn find(target: Option<EndpointId>) -> Vec<NearbyDevice> {
    let mut search = JoinSet::new();
    let links = networks().await;
    if target.is_none() {
        search.spawn(collect_presence(links.clone()));
    }
    for link in links {
        search.spawn(browse_link(link, target));
    }
    let mut result: Vec<NearbyDevice> = Vec::new();
    while let Some(done) = search.join_next().await {
        if let Ok(Ok(devices)) = done {
            for device in devices {
                if !result.iter().any(|d| d.id == device.id) {
                    result.push(device);
                    if result.len() == 32 || target.is_some() {
                        return result;
                    }
                }
            }
        }
    }
    result.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.id.cmp(&b.id)));
    result
}

/// Only triggered by an explicit action in the pairing dialog.
pub async fn discover(local: EndpointId) -> Vec<NearbyDevice> {
    let mut devices = timeout(Duration::from_secs(2), find(None))
        .await
        .unwrap_or_default();
    devices.retain(|d| d.id != local.to_string());
    devices
}

fn update_private_hint(mut addr: EndpointAddr, hint: SocketAddrV4) -> Option<EndpointAddr> {
    if addr.ip_addrs().any(|a| *a == SocketAddr::V4(hint)) {
        return None;
    }
    addr.addrs
        .retain(|a| !matches!(a, TransportAddr::Ip(SocketAddr::V4(ip)) if ip.ip().is_private()));
    Some(addr.with_ip_addr(hint.into()))
}

async fn refresh(addr: EndpointAddr) -> Option<EndpointAddr> {
    let mut found = timeout(Duration::from_millis(2500), find(Some(addr.id)))
        .await
        .ok()?;
    update_private_hint(addr, found.pop()?.direct_addr)
}

/// The ephemeral QUIC port can change when a desktop restarts. Try the saved
/// endpoint immediately. Only look up a signed hint if that dial stalls or
/// fails. Drop the old dial before the retry, and never replay application data.
pub async fn dial<T, E, F, Fut>(addr: EndpointAddr, connect: F) -> Result<T, E>
where
    F: Fn(EndpointAddr) -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    if !addr
        .ip_addrs()
        .any(|a| matches!(a, SocketAddr::V4(s) if s.ip().is_private()))
    {
        return connect(addr).await;
    }
    let next = {
        let first = connect(addr.clone());
        tokio::pin!(first);
        let lookup = async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            refresh(addr).await
        };
        tokio::pin!(lookup);
        tokio::select! {
            biased;
            result = &mut first => match result {
                Ok(value) => return Ok(value),
                Err(err) => match lookup.await {
                    Some(updated) => updated,
                    None => return Err(err),
                },
            },
            hint = &mut lookup => match hint {
                Some(updated) => updated,
                None => return first.await,
            }
        }
    };
    debug!("retrying with a verified LAN address");
    connect(next).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_tracks_the_listener_lifetime_and_expiry() {
        let visibility = Visibility::default();
        assert!(!visibility.ready());
        let listener = visibility.listening();
        assert!(visibility.ready());
        assert!(!visibility.open());
        *visibility.until.lock().unwrap() = Some(Instant::now() + WINDOW);
        assert!(visibility.open());
        *visibility.until.lock().unwrap() = Some(Instant::now());
        assert!(!visibility.open());
        drop(listener);
        assert!(!visibility.ready());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn independent_hosts_can_bind_the_same_listener_port() {
        let first = socket(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0), true).unwrap();
        let addr = first.local_addr().unwrap().as_socket_ipv4().unwrap();
        let other = socket(addr, true).unwrap();
        assert_eq!(other.local_addr().unwrap().as_socket_ipv4(), Some(addr));
    }

    #[test]
    fn refresh_only_replaces_stale_private_hints() {
        let id = SecretKey::generate().public();
        let old = source();
        let fresh = SocketAddrV4::new(*old.ip(), 4444);
        let global: SocketAddr = "[2001:db8::1]:5678".parse().unwrap();
        let addr = EndpointAddr::new(id)
            .with_ip_addr(old.into())
            .with_ip_addr(global)
            .with_relay_url("https://relay.example.org".parse().unwrap());
        assert!(update_private_hint(addr.clone(), old).is_none());
        let updated = update_private_hint(addr, fresh).unwrap();
        assert_eq!(updated.id, id);
        assert_eq!(updated.relay_urls().count(), 1);
        assert!(updated.ip_addrs().any(|a| *a == global));
        assert!(updated.ip_addrs().any(|a| *a == SocketAddr::V4(fresh)));
        assert!(!updated.ip_addrs().any(|a| *a == SocketAddr::V4(old)));
    }

    #[tokio::test]
    async fn immediate_success_does_not_wait_for_or_replay_discovery() {
        let addr = EndpointAddr::new(SecretKey::generate().public()).with_ip_addr(source().into());
        let result = timeout(
            Duration::from_millis(30),
            dial(addr, |_| std::future::ready(Ok::<_, ()>(7))),
        )
        .await;
        assert_eq!(result.unwrap(), Ok(7));
    }

    fn source() -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 10), PORT)
    }

    #[test]
    fn browse_needs_visibility_and_signature_bound_to_address_and_challenge() {
        let key = SecretKey::generate();
        let nonce = [15; 16];
        let msg = query(nonce, None);
        let addr = SocketAddrV4::new(*source().ip(), 5555);
        assert!(reply(&key, &msg, false, addr, "secret name").is_none());
        assert!(reply(&key, &msg[..191], true, addr, "").is_none());
        let mut response = reply(&key, &msg, true, addr, "PC\n\u{202e}桌面").unwrap();
        let parsed = parse_reply(&response, nonce, source(), None).unwrap();
        assert_eq!(parsed.id, key.public().to_string());
        assert_eq!(parsed.direct_addr, addr);
        assert_eq!(parsed.label, "PC桌面");
        assert!(parse_reply(&response, [16; 16], source(), None).is_none());
        let other = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 11), PORT);
        assert!(parse_reply(&response, nonce, other, None).is_none());
        for len in 0..response.len() {
            assert!(parse_reply(&response[..len], nonce, source(), None).is_none());
        }
        response[29] ^= 1;
        assert!(parse_reply(&response, nonce, source(), None).is_none());
    }

    #[test]
    fn refresh_uses_known_key_only_without_broadcasting_name_or_identity() {
        let key = SecretKey::generate();
        let stranger = SecretKey::generate();
        let nonce = [91; 16];
        let msg = query(nonce, Some(key.public()));
        let host = SocketAddrV4::new(*source().ip(), 7890);
        assert!(reply(&stranger, &msg, true, host, "other").is_none());
        let bytes = reply(&key, &msg, false, host, "private").unwrap();
        assert_eq!(bytes.len(), 94);
        assert!(parse_reply(&bytes, nonce, source(), None).is_none());
        assert!(parse_reply(&bytes, nonce, source(), Some(stranger.public())).is_none());
        let device = parse_reply(&bytes, nonce, source(), Some(key.public())).unwrap();
        assert!(device.label.is_empty());
        assert_eq!(device.direct_addr, host);
    }

    #[test]
    fn public_presence_is_fresh_signed_and_cannot_answer_a_challenge() {
        let key = SecretKey::generate();
        let addr = SocketAddrV4::new(*source().ip(), 9000);
        let stamp = presence_stamp(1000);
        let mut wire = signed_hint(&key, PRESENT, &stamp, addr, Some("preview"));
        let device = parse_presence(&wire, source(), 1003).unwrap();
        assert_eq!(device.direct_addr, addr);
        assert_eq!(device.label, "preview");
        assert_eq!(device.id, key.public().to_string());
        assert!(parse_presence(&wire, source(), 1006).is_none());
        assert!(parse_presence(&wire, source(), 994).is_none());
        assert!(parse_reply(&wire, stamp, source(), None).is_none());
        assert!(parse_reply(&wire, stamp, source(), Some(key.public())).is_none());
        let reply = reply(&key, &query(stamp, None), true, addr, "preview").unwrap();
        assert!(parse_presence(&reply, source(), 1000).is_none());
        for n in 0..wire.len() {
            assert!(parse_presence(&wire[..n], source(), 1000).is_none());
        }
        wire[29] ^= 1;
        assert!(parse_presence(&wire, source(), 1000).is_none());
    }

    #[test]
    fn discovery_only_accepts_private_ips_in_the_joined_network() {
        let link = Network {
            ip: Ipv4Addr::new(192, 168, 2, 3),
            mask: 0xffff_ff00,
        };
        assert!(link.contains(Ipv4Addr::new(192, 168, 2, 20)));
        assert!(!link.contains(Ipv4Addr::new(192, 168, 3, 20)));
        assert!(!link.contains(Ipv4Addr::LOCALHOST));
        assert!(!link.contains(Ipv4Addr::new(198, 18, 0, 1)));
    }
}
