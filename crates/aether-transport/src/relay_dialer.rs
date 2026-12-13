//! Automatic optimal-path prober for `iroh-relay` HTTPS/WebSocket signaling.
//!
//! Why this exists (first principles):
//! - Users frequently run split-tunnel VPNs (`utun*` on macOS, WireGuard/Wintun/TAP on Windows)
//!   or System HTTP Proxies (Clash/Mihomo/v2rayN) where the OS default route (`en0` / ISP) either
//!   blackholes or severely degrades an overseas `iroh-relay` VPS while the VPN or system proxy
//!   reaches that exact relay in ~100 ms.
//! - Meanwhile, direct P2P media (`DirectPunchPrepared`) intentionally binds raw UDP directly to
//!   physical NICs (`en0` / Ethernet) so domestic-to-domestic 4K video stays at ~7 ms RTT and
//!   never traverses the VPN or relay VPS.
//! - Algorithm (zero overhead on fast direct paths, sub-second failover on blocked/lossy routes):
//!   1. Give the OS default direct TCP route a short `250 ms` head start. If direct connects within
//!      `250 ms`, return `DirectOk` immediately with zero extra probes and zero proxy overhead.
//!   2. Otherwise, keep the direct probe running AND race in parallel:
//!      - Every active non-loopback IPv4 interface (prioritizing VPN/TUN interfaces via OS-native
//!        `IP_BOUND_IF` on macOS, `IP_UNICAST_IF` + source bind on Windows, `SO_BINDTODEVICE` on
//!        Linux);
//!      - Any configured `HTTPS_PROXY` / `HTTP_PROXY` env var or OS System HTTP Proxy (macOS
//!        `scutil --proxy`, Windows `HKCU\...\Internet Settings`), verified via an actual HTTP
//!        `CONNECT host:port` handshake so dead/stale proxies never win.
//!   3. Whichever path succeeds first wins!
//!      - Direct wins -> `DirectOk` (no proxy).
//!      - VPN/alternate interface wins -> spawns a strictly-scoped loopback HTTP `CONNECT` bridge
//!        (`127.0.0.1:0`, allowlisting ONLY the configured relay host/IP and port) and returns
//!        its `Url` to `iroh::EndpointBuilder::proxy_url`.
//!      - System/env HTTP proxy wins -> hands that `Url` directly to `iroh::EndpointBuilder::proxy_url`.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, info, warn};
use url::Url;

use crate::iroh_backend::{is_fake_ip_v4, parse_embedded_ipv4_hostname};

/// Head start given to the OS default direct route before launching VPN/proxy race probes.
/// Healthy domestic/fast direct relays connect well inside 250 ms with zero extra probes.
const DIRECT_HEAD_START: Duration = Duration::from_millis(250);
/// Remaining total race budget across direct + VPN interfaces + system/env HTTP proxies.
const OPTIMAL_RACE_TIMEOUT: Duration = Duration::from_millis(2600);
/// Per-tunnel upstream connect timeout inside the loopback HTTP CONNECT bridge.
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// RAII guard keeping the strictly-scoped loopback HTTP `CONNECT` bridge alive for the
/// lifetime of its owning [`crate::iroh_backend::AetherEndpoint`].
pub(crate) struct RelayProxyGuard {
    accept_task: JoinHandle<()>,
}

impl Drop for RelayProxyGuard {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

/// Active relay signaling proxy selection returned to [`crate::iroh_backend::AetherEndpoint::bind`].
pub(crate) struct RelayProxyBinding {
    pub proxy_url: Url,
    pub path_label: String,
    pub guard: Option<Arc<RelayProxyGuard>>,
}

/// Outcome of probing optimal relay signaling paths.
pub(crate) enum RelayProxyOutcome {
    /// Default route reached the relay fastest; stay 100% direct with no proxy.
    DirectOk,
    /// A VPN/alternate interface or verified HTTP proxy reached the relay fastest.
    ViaProxy(RelayProxyBinding),
    /// No path reached the relay within the probe budget; let `iroh` continue normal retries.
    Unreachable,
}

#[derive(Debug, Clone)]
struct CandidateInterface {
    name: String,
    // reason: interface index is bound via IP_BOUND_IF/IP_UNICAST_IF on Windows/macOS
    #[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
    index: u32,
    ipv4: Ipv4Addr,
    is_vpn_like: bool,
}

#[derive(Debug, Clone)]
struct RelayTarget {
    raw_url: String,
    host: String,
    port: u16,
    addr: SocketAddr,
}

enum RaceWinner {
    Direct(u64),
    Interface(CandidateInterface, u64),
    HttpProxy(Url, String, u64),
}

fn is_vpn_interface_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("utun")
        || low.starts_with("tun")
        || low.starts_with("tap")
        || low.starts_with("wg")
        || low.starts_with("ppp")
        || low.starts_with("ipsec")
        || low.contains("tailscale")
        || low.contains("wintun")
        || low.contains("wireguard")
        || low.contains("clash")
        || low.contains("mihomo")
        || low.contains("surge")
        || low.contains("sing-box")
        || low.contains("shadow")
        || low.contains("vpn")
}

fn interface_index_by_name(name: &str) -> u32 {
    #[cfg(unix)]
    {
        if let Ok(cstr) = std::ffi::CString::new(name) {
            return unsafe { libc::if_nametoindex(cstr.as_ptr()) };
        }
    }
    let _ = name;
    0
}

fn discover_candidate_interfaces_sync() -> Vec<CandidateInterface> {
    let mut out = Vec::new();
    for iface in netdev::get_interfaces() {
        if !iface.is_up() || iface.is_loopback() {
            continue;
        }
        #[cfg(unix)]
        if !iface.is_running() {
            continue;
        }
        let Some(ipv4) = iface.ipv4.iter().map(|n| n.addr()).find(|ip| {
            !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local() && !is_fake_ip_v4(*ip)
        }) else {
            continue;
        };
        let idx = if iface.index != 0 {
            iface.index
        } else {
            interface_index_by_name(&iface.name)
        };
        let mut is_vpn = is_vpn_interface_name(&iface.name);
        if let Some(ref friendly) = iface.friendly_name {
            is_vpn |= is_vpn_interface_name(friendly);
        }
        if let Some(ref desc) = iface.description {
            is_vpn |= is_vpn_interface_name(desc);
        }
        out.push(CandidateInterface {
            name: iface.name,
            index: idx,
            ipv4,
            is_vpn_like: is_vpn,
        });
    }
    // Try VPN/TUN interfaces first, then any secondary non-default interfaces.
    out.sort_by(|a, b| {
        b.is_vpn_like
            .cmp(&a.is_vpn_like)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

fn normalize_http_proxy_url(raw: &str) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
        Some(parsed)
    } else {
        None
    }
}

/// Parse macOS `scutil --proxy` output into an HTTP/HTTPS proxy URL if enabled.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn parse_macos_scutil_proxy(output: &str) -> Option<Url> {
    let mut http_en = false;
    let mut http_host = String::new();
    let mut http_port = String::new();
    let mut https_en = false;
    let mut https_host = String::new();
    let mut https_port = String::new();

    for line in output.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "HTTPSEnable" => https_en = val == "1",
            "HTTPSProxy" => https_host = val.to_string(),
            "HTTPSPort" => https_port = val.to_string(),
            "HTTPEnable" => http_en = val == "1",
            "HTTPProxy" => http_host = val.to_string(),
            "HTTPPort" => http_port = val.to_string(),
            _ => {}
        }
    }
    if https_en && !https_host.is_empty() && !https_port.is_empty() {
        return normalize_http_proxy_url(&format!("http://{https_host}:{https_port}"));
    }
    if http_en && !http_host.is_empty() && !http_port.is_empty() {
        return normalize_http_proxy_url(&format!("http://{http_host}:{http_port}"));
    }
    None
}

/// Parse Windows `reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings"`
/// output into an HTTP proxy URL when `ProxyEnable = 1` (e.g. Clash/Mihomo/v2rayN System Proxy).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn parse_windows_inet_proxy(output: &str) -> Option<Url> {
    let mut enabled = false;
    let mut server = String::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 3 {
            if parts[0].eq_ignore_ascii_case("ProxyEnable") {
                enabled = parts[2] == "0x1" || parts[2] == "1";
            } else if parts[0].eq_ignore_ascii_case("ProxyServer") {
                server = parts[2..].join(" ");
            }
        }
    }
    if !enabled || server.is_empty() {
        return None;
    }
    // Windows ProxyServer may be `127.0.0.1:7890` OR `http=127.0.0.1:7890;https=127.0.0.1:7890;...`.
    if server.contains('=') {
        let mut https_cand = None;
        let mut http_cand = None;
        for entry in server.split(';') {
            if let Some((proto, addr)) = entry.split_once('=') {
                let p = proto.trim().to_ascii_lowercase();
                if p == "https" {
                    https_cand = normalize_http_proxy_url(addr);
                } else if p == "http" {
                    http_cand = normalize_http_proxy_url(addr);
                }
            }
        }
        return https_cand.or(http_cand);
    }
    normalize_http_proxy_url(&server)
}

fn discover_http_proxies_sync() -> Vec<(Url, String)> {
    let mut proxies: Vec<(Url, String)> = Vec::new();
    let mut push_unique = |url: Url, label: &str| {
        if !proxies.iter().any(|(u, _)| u == &url) {
            proxies.push((url, label.to_string()));
        }
    };

    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(raw) = std::env::var(key) {
            if let Some(u) = normalize_http_proxy_url(&raw) {
                push_unique(u, &format!("env:{key}"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil").arg("--proxy").output() {
            if out.status.success() {
                if let Some(u) = parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout)) {
                    push_unique(u, "macos-system-proxy");
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("reg.exe")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                if let Some(u) = parse_windows_inet_proxy(&String::from_utf8_lossy(&out.stdout)) {
                    push_unique(u, "windows-system-proxy");
                }
            }
        }
    }

    proxies
}

pub(crate) async fn probe_http_connect_proxy(
    proxy_url: &Url,
    target_host: &str,
    target_port: u16,
) -> bool {
    let Some(proxy_host) = proxy_url.host_str() else {
        return false;
    };
    let proxy_port = proxy_url.port_or_known_default().unwrap_or(8080);
    let Ok(mut stream) = TcpStream::connect((proxy_host, proxy_port)).await else {
        return false;
    };
    let _ = stream.set_nodelay(true);
    let req = format!(
        "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).await.is_err() {
        return false;
    }
    let mut resp = [0u8; 256];
    let Ok(n) = stream.read(&mut resp).await else {
        return false;
    };
    if n == 0 {
        return false;
    }
    let first_line = String::from_utf8_lossy(&resp[..n]);
    let status_line = first_line.lines().next().unwrap_or("");
    status_line.contains(" 200")
}

async fn resolve_relay_target(raw_url: &str) -> Option<RelayTarget> {
    let parsed = Url::parse(raw_url).ok()?;
    let host = parsed.host_str()?.trim_matches(['[', ']']).to_string();
    if host.is_empty() {
        return None;
    }
    let port = parsed.port_or_known_default().unwrap_or(443);

    if let Some(v4) = parse_embedded_ipv4_hostname(&host) {
        return Some(RelayTarget {
            raw_url: raw_url.to_string(),
            host,
            port,
            addr: SocketAddr::new(IpAddr::V4(v4), port),
        });
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(RelayTarget {
            raw_url: raw_url.to_string(),
            host,
            port,
            addr: SocketAddr::new(ip, port),
        });
    }

    let lookup = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    .ok()?
    .ok()?;
    let mut first_v6 = None;
    for sock in lookup {
        match sock.ip() {
            IpAddr::V4(v4) if !is_fake_ip_v4(v4) => {
                return Some(RelayTarget {
                    raw_url: raw_url.to_string(),
                    host: host.clone(),
                    port,
                    addr: SocketAddr::new(IpAddr::V4(v4), port),
                });
            }
            IpAddr::V6(v6) if first_v6.is_none() => {
                first_v6 = Some(SocketAddr::new(IpAddr::V6(v6), port));
            }
            _ => {}
        }
    }
    first_v6.map(|addr| RelayTarget {
        raw_url: raw_url.to_string(),
        host,
        port,
        addr,
    })
}

async fn connect_tcp_on_interface(
    iface: &CandidateInterface,
    target: SocketAddr,
) -> io::Result<TcpStream> {
    if !target.is_ipv4() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "interface-pinned relay dialer requires IPv4 target",
        ));
    }

    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    sock.set_nonblocking(true)?;
    let _ = sock.set_tcp_nodelay(true);

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
        if iface.index == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("interface {} has no ifindex", iface.name),
            ));
        }
        let idx = iface.index;
        let rc = unsafe {
            libc::setsockopt(
                sock.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_BOUND_IF,
                (&idx as *const u32).cast(),
                std::mem::size_of::<u32>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        let raw_fd = sock.into_raw_fd();
        let tokio_sock = unsafe { TcpSocket::from_raw_fd(raw_fd) };
        tokio_sock.connect(target).await
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::io::{AsRawSocket, FromRawSocket, IntoRawSocket};
        use windows_sys::Win32::Networking::WinSock::{
            setsockopt, IPPROTO_IP, IP_UNICAST_IF, SOCKET,
        };
        if iface.index != 0 {
            let idx_be = iface.index.to_be();
            let _ = unsafe {
                setsockopt(
                    sock.as_raw_socket() as SOCKET,
                    IPPROTO_IP,
                    IP_UNICAST_IF,
                    (&idx_be as *const u32).cast::<u8>(),
                    std::mem::size_of::<u32>() as i32,
                )
            };
        }
        sock.bind(&SocketAddr::from((iface.ipv4, 0)).into())?;
        let raw = sock.into_raw_socket();
        let tokio_sock = unsafe { TcpSocket::from_raw_socket(raw) };
        tokio_sock.connect(target).await
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
    {
        use std::os::fd::{FromRawFd, IntoRawFd};
        if !iface.name.is_empty() {
            let _ = sock.bind_device(Some(iface.name.as_bytes()));
        }
        sock.bind(&SocketAddr::from((iface.ipv4, 0)).into())?;
        let raw_fd = sock.into_raw_fd();
        let tokio_sock = unsafe { TcpSocket::from_raw_fd(raw_fd) };
        tokio_sock.connect(target).await
    }
}

/// Automatically probe the fastest reachable path to the configured relay (Direct OS default
/// route with a 250 ms head start, racing against active VPN/TUN interfaces and OS/env HTTP
/// proxies if direct is slow or blocked).
pub(crate) async fn prepare_relay_proxy_if_needed(relay_urls: &[String]) -> RelayProxyOutcome {
    let Some(first_url) = relay_urls.first() else {
        return RelayProxyOutcome::DirectOk;
    };
    let Some(target) = resolve_relay_target(first_url).await else {
        return RelayProxyOutcome::Unreachable;
    };
    if !target.addr.is_ipv4() {
        return RelayProxyOutcome::DirectOk;
    }

    let probe_start = Instant::now();
    // Phase 1: fast 250 ms head start for the OS default direct route.
    let direct_fut = TcpStream::connect(target.addr);
    tokio::pin!(direct_fut);
    let direct_still_pending = match tokio::time::timeout(DIRECT_HEAD_START, &mut direct_fut).await
    {
        Ok(Ok(stream)) => {
            drop(stream);
            debug!(
                relay = %target.raw_url,
                addr = %target.addr,
                connect_ms = probe_start.elapsed().as_millis() as u64,
                "default route reached relay directly within head start; staying zero-proxy"
            );
            return RelayProxyOutcome::DirectOk;
        }
        Ok(Err(e)) => {
            debug!(
                relay = %target.raw_url,
                addr = %target.addr,
                error = %e,
                "default route to relay failed immediately; probing VPN/proxy paths"
            );
            false
        }
        Err(_) => {
            debug!(
                relay = %target.raw_url,
                addr = %target.addr,
                "default route >250ms; racing direct vs active VPN interfaces and system/env proxies"
            );
            true
        }
    };

    // Phase 2: discover candidate VPN/alternate interfaces + OS/env HTTP proxies in parallel.
    let (candidates, http_proxies) = tokio::task::spawn_blocking(|| {
        (
            discover_candidate_interfaces_sync(),
            discover_http_proxies_sync(),
        )
    })
    .await
    .unwrap_or_default();

    let mut set: JoinSet<Option<RaceWinner>> = JoinSet::new();
    for cand in candidates {
        let addr = target.addr;
        set.spawn(async move {
            let t0 = Instant::now();
            match tokio::time::timeout(
                OPTIMAL_RACE_TIMEOUT,
                connect_tcp_on_interface(&cand, addr),
            )
            .await
            {
                Ok(Ok(stream)) => {
                    drop(stream);
                    Some(RaceWinner::Interface(cand, t0.elapsed().as_millis() as u64))
                }
                Ok(Err(e)) => {
                    debug!(iface = %cand.name, error = %e, "relay probe on alternate interface failed");
                    None
                }
                Err(_) => None,
            }
        });
    }

    for (proxy_url, label) in http_proxies {
        let host = target.host.clone();
        let port = target.port;
        set.spawn(async move {
            let t0 = Instant::now();
            let ok = tokio::time::timeout(
                OPTIMAL_RACE_TIMEOUT,
                probe_http_connect_proxy(&proxy_url, &host, port),
            )
            .await
            .unwrap_or(false);
            if ok {
                Some(RaceWinner::HttpProxy(
                    proxy_url,
                    label,
                    t0.elapsed().as_millis() as u64,
                ))
            } else {
                debug!(proxy = %proxy_url, label, "HTTP proxy probe for relay failed");
                None
            }
        });
    }

    let deadline = tokio::time::sleep(OPTIMAL_RACE_TIMEOUT);
    tokio::pin!(deadline);

    let mut winner: Option<RaceWinner> = None;
    let mut direct_active = direct_still_pending;
    loop {
        if set.is_empty() && !direct_active {
            break;
        }
        tokio::select! {
            biased;
            res = &mut direct_fut, if direct_active => {
                direct_active = false;
                if let Ok(stream) = res {
                    drop(stream);
                    winner = Some(RaceWinner::Direct(probe_start.elapsed().as_millis() as u64));
                    break;
                }
            }
            Some(joined) = set.join_next(), if !set.is_empty() => {
                if let Ok(Some(w)) = joined {
                    winner = Some(w);
                    break;
                }
            }
            _ = &mut deadline => {
                break;
            }
        }
    }
    set.abort_all();

    match winner {
        Some(RaceWinner::Direct(ms)) => {
            info!(
                relay = %target.raw_url,
                addr = %target.addr,
                connect_ms = ms,
                "default direct route won optimal relay path race"
            );
            RelayProxyOutcome::DirectOk
        }
        Some(RaceWinner::HttpProxy(proxy_url, label, ms)) => {
            info!(
                relay = %target.raw_url,
                proxy = %proxy_url,
                source = %label,
                connect_ms = ms,
                total_probe_ms = probe_start.elapsed().as_millis() as u64,
                "selected verified HTTP proxy as optimal relay signaling path"
            );
            RelayProxyOutcome::ViaProxy(RelayProxyBinding {
                proxy_url,
                path_label: label,
                guard: None,
            })
        }
        Some(RaceWinner::Interface(iface, connect_ms)) => {
            let mut allowed_targets: HashMap<(String, u16), SocketAddr> = HashMap::new();
            allowed_targets.insert((target.host.to_ascii_lowercase(), target.port), target.addr);
            allowed_targets.insert((target.addr.ip().to_string(), target.port), target.addr);
            for extra in relay_urls.iter().skip(1) {
                if let Some(extra_target) = resolve_relay_target(extra).await {
                    allowed_targets.insert(
                        (extra_target.host.to_ascii_lowercase(), extra_target.port),
                        extra_target.addr,
                    );
                    allowed_targets.insert(
                        (extra_target.addr.ip().to_string(), extra_target.port),
                        extra_target.addr,
                    );
                }
            }

            match spawn_scoped_connect_proxy(iface.clone(), allowed_targets).await {
                Ok((proxy_url, guard)) => {
                    info!(
                        relay = %target.raw_url,
                        target = %target.addr,
                        interface = %iface.name,
                        local_ip = %iface.ipv4,
                        connect_ms,
                        total_probe_ms = probe_start.elapsed().as_millis() as u64,
                        "selected VPN/alternate interface as optimal relay signaling path"
                    );
                    RelayProxyOutcome::ViaProxy(RelayProxyBinding {
                        proxy_url,
                        path_label: format!("iface:{}", iface.name),
                        guard: Some(Arc::new(guard)),
                    })
                }
                Err(e) => {
                    warn!(
                        interface = %iface.name,
                        error = %e,
                        "failed spawning loopback relay CONNECT bridge"
                    );
                    RelayProxyOutcome::Unreachable
                }
            }
        }
        None => RelayProxyOutcome::Unreachable,
    }
}

/// Parse the request-line target of an HTTP `CONNECT host:port HTTP/1.1` request.
pub(crate) fn parse_connect_request_target(header_bytes: &[u8]) -> Option<(String, u16)> {
    let text = std::str::from_utf8(header_bytes).ok()?;
    let first_line = text.lines().next()?.trim();
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?;
    if !method.eq_ignore_ascii_case("CONNECT") {
        return None;
    }
    let authority = parts.next()?;
    let (host_raw, port_str) = authority.rsplit_once(':')?;
    let host = host_raw.trim_matches(['[', ']']).to_ascii_lowercase();
    let port: u16 = port_str.parse().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((host, port))
}

async fn spawn_scoped_connect_proxy(
    iface: CandidateInterface,
    allowed_targets: HashMap<(String, u16), SocketAddr>,
) -> io::Result<(Url, RelayProxyGuard)> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let bind_addr = listener.local_addr()?;
    let proxy_url = Url::parse(&format!("http://127.0.0.1:{}", bind_addr.port()))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

    let allowed_targets = Arc::new(allowed_targets);
    let accept_task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _peer)) = listener.accept().await else {
                break;
            };
            let _ = client.set_nodelay(true);
            let iface_c = iface.clone();
            let allowed_c = Arc::clone(&allowed_targets);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(512);
                let mut tmp = [0u8; 1024];
                let header_end = loop {
                    if buf.len() >= 8192 {
                        let _ = client
                            .write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\n\r\n")
                            .await;
                        return;
                    }
                    let Ok(Ok(n)) =
                        tokio::time::timeout(Duration::from_secs(5), client.read(&mut tmp)).await
                    else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };

                let Some((req_host, req_port)) = parse_connect_request_target(&buf[..header_end])
                else {
                    let _ = client
                        .write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n")
                        .await;
                    return;
                };

                let Some(&upstream_addr) = allowed_c.get(&(req_host.clone(), req_port)) else {
                    warn!(
                        req_host,
                        req_port, "rejected non-relay CONNECT request on scoped loopback bridge"
                    );
                    let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
                    return;
                };

                let Ok(Ok(mut upstream)) = tokio::time::timeout(
                    UPSTREAM_CONNECT_TIMEOUT,
                    connect_tcp_on_interface(&iface_c, upstream_addr),
                )
                .await
                else {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                let _ = upstream.set_nodelay(true);

                if client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                if buf.len() > header_end && upstream.write_all(&buf[header_end..]).await.is_err() {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    Ok((proxy_url, RelayProxyGuard { accept_task }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_connect_targets_and_rejects_other_methods() {
        let req = b"CONNECT relay.203-0-113-10.sslip.io:443 HTTP/1.1\r\nHost: relay.203-0-113-10.sslip.io\r\n\r\n";
        assert_eq!(
            parse_connect_request_target(req),
            Some(("relay.203-0-113-10.sslip.io".to_string(), 443))
        );
        assert_eq!(
            parse_connect_request_target(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n"),
            None
        );
        assert_eq!(
            parse_connect_request_target(b"CONNECT no-port HTTP/1.1\r\n\r\n"),
            None
        );
    }

    #[test]
    fn recognizes_common_vpn_interface_names() {
        assert!(is_vpn_interface_name("utun4"));
        assert!(is_vpn_interface_name("wg0"));
        assert!(is_vpn_interface_name("Wintun Userspace Tunnel"));
        assert!(is_vpn_interface_name("Tailscale"));
        assert!(!is_vpn_interface_name("en0"));
        assert!(!is_vpn_interface_name("Ethernet"));
    }

    #[test]
    fn parses_macos_scutil_and_windows_registry_system_proxies() {
        let mac_disabled = "<dictionary> {\n  HTTPEnable : 0\n  HTTPSEnable : 0\n}\n";
        assert!(parse_macos_scutil_proxy(mac_disabled).is_none());

        let mac_enabled =
            "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSProxy : 127.0.0.1\n  HTTPSPort : 7890\n}\n";
        assert_eq!(
            parse_macos_scutil_proxy(mac_enabled).unwrap().as_str(),
            "http://127.0.0.1:7890/"
        );

        let win_simple = "\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\n\
    ProxyEnable    REG_DWORD    0x1\n\
    ProxyServer    REG_SZ    127.0.0.1:7897\n";
        assert_eq!(
            parse_windows_inet_proxy(win_simple).unwrap().as_str(),
            "http://127.0.0.1:7897/"
        );

        let win_per_proto = "\
    ProxyEnable    REG_DWORD    0x1\n\
    ProxyServer    REG_SZ    http=127.0.0.1:10809;https=127.0.0.1:10810\n";
        assert_eq!(
            parse_windows_inet_proxy(win_per_proto).unwrap().as_str(),
            "http://127.0.0.1:10810/"
        );

        let win_disabled = "\
    ProxyEnable    REG_DWORD    0x0\n\
    ProxyServer    REG_SZ    127.0.0.1:7897\n";
        assert!(parse_windows_inet_proxy(win_disabled).is_none());
    }

    #[tokio::test]
    async fn scoped_connect_proxy_rejects_disallowed_targets() {
        let mut allowed = HashMap::new();
        allowed.insert(
            ("relay.example.com".to_string(), 443),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 443)),
        );
        allowed.insert(
            ("backup.example.com".to_string(), 8443),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 8443)),
        );
        let dummy_iface = CandidateInterface {
            name: "lo0".to_string(),
            index: 1,
            ipv4: Ipv4Addr::LOCALHOST,
            is_vpn_like: false,
        };
        let (proxy_url, _guard) = spawn_scoped_connect_proxy(dummy_iface, allowed)
            .await
            .unwrap();

        let mut client = TcpStream::connect(("127.0.0.1", proxy_url.port().unwrap()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT evil.example.net:443 HTTP/1.1\r\nHost: evil.example.net\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 128];
        let n = client.read(&mut buf).await.unwrap();
        let reply = String::from_utf8_lossy(&buf[..n]);
        assert!(reply.contains("403 Forbidden"), "unexpected reply: {reply}");

        // Wrong port for an allowed host must also be rejected.
        let mut client2 = TcpStream::connect(("127.0.0.1", proxy_url.port().unwrap()))
            .await
            .unwrap();
        client2
            .write_all(
                b"CONNECT relay.example.com:8443 HTTP/1.1\r\nHost: relay.example.com\r\n\r\n",
            )
            .await
            .unwrap();
        let n2 = client2.read(&mut buf).await.unwrap();
        let reply2 = String::from_utf8_lossy(&buf[..n2]);
        assert!(
            reply2.contains("403 Forbidden"),
            "unexpected wrong-port reply: {reply2}"
        );
    }
}
