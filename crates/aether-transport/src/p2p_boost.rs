//! Physical NIC discovery, OS-kernel Clash/VPN TUN-bypass socket pinning, and symmetric NAT
//! multi-port birthday-attack UDP hole-punching utilities.
//!
//! Bypasses Clash / Mihomo / Wintun / Surge / Sing-box / WireGuard / corporate VPN TUN routing
//! tables at the OS socket layer without requiring the user to edit proxy rules:
//! - **Windows**: `IP_UNICAST_IF` (network byte order) / `IPV6_UNICAST_IF` (host byte order) +
//!   explicit physical source IP bind + `SIO_UDP_CONNRESET = FALSE`.
//! - **macOS**: `IP_BOUND_IF` / `IPV6_BOUND_IF`.
//! - **Linux**: `SO_BINDTODEVICE` (with graceful unprivileged fallback to physical source IP bind).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use netdev::interface::state::OperState;
use netdev::interface::types::InterfaceType;
use socket2::{Domain, Protocol, Socket, Type};

use crate::iroh_backend::is_unsuitable_p2p_ip;

/// A real physical (non-TUN / non-VPN / non-loopback / non-virtual) network interface discovered on
/// the host, including its OS interface index and default gateway status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalInterface {
    pub name: String,
    pub friendly_name: Option<String>,
    pub index: u32,
    pub has_gateway: bool,
    pub is_wired: bool,
    pub ipv4: Vec<Ipv4Addr>,
    pub ipv6_global: Vec<Ipv6Addr>,
}

/// Returns `true` if the OS interface name / friendly name / description belongs to a
/// virtual/TUN/proxy/container/Bluetooth adapter that must NOT be used for physical P2P
/// hole-punching or direct bulk TCP binding.
pub fn is_virtual_or_tun_interface(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    const VIRTUAL_PREFIXES: &[&str] = &[
        "lo",
        "utun",
        "tun",
        "tap",
        "wg",
        "tailscale",
        "zt",
        "clash",
        "mihomo",
        "meta",
        "sing-box",
        "veth",
        "docker",
        "br-",
        "bridge",
        "virbr",
        "vmnet",
        "vboxnet",
        "awdl",
        "llw",
        "anpi",
        "ap",
        "gif",
        "stf",
        "pdp_ip",
        "wintun",
        "wireguard",
        "vethernet",
        "vnic",
        "nordlynx",
        "proton",
        "feth",
    ];
    if VIRTUAL_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    const VIRTUAL_SUBSTRINGS: &[&str] = &[
        "clash",
        "mihomo",
        "wintun",
        "sing-box",
        "singbox",
        "surge",
        "shadowrocket",
        "v2ray",
        "xray",
        "tun ",
        "tunnel",
        "tap-windows",
        "openvpn",
        "wireguard",
        "tailscale",
        "zerotier",
        "virtual",
        "hyper-v",
        "wsl",
        "vmware",
        "vbox",
        "loopback",
        "bluetooth",
        "蓝牙",
        "teredo",
        "isatap",
        "6to4",
        "npcap",
    ];
    VIRTUAL_SUBSTRINGS.iter().any(|sub| lower.contains(sub))
}

/// Returns `true` if `ip` is a globally routable or LAN-routable physical IP address suitable for
/// direct P2P / bulk TCP connections (excluding loopback, link-local, Fake-IP 198.18/15, ULA fc00::/7).
pub fn is_usable_physical_ip(ip: IpAddr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    !is_unsuitable_p2p_ip(ip)
}

pub(crate) fn is_physical_interface(iface: &netdev::Interface) -> bool {
    if matches!(
        iface.oper_state,
        OperState::Down | OperState::LowerLayerDown | OperState::NotPresent
    ) {
        return false;
    }
    if matches!(
        iface.if_type,
        InterfaceType::Loopback
            | InterfaceType::Tunnel
            | InterfaceType::Ppp
            | InterfaceType::ProprietaryVirtual
            | InterfaceType::Bridge
            | InterfaceType::PeerToPeerWireless
    ) {
        return false;
    }
    if is_virtual_or_tun_interface(&iface.name) {
        return false;
    }
    if let Some(ref friendly) = iface.friendly_name {
        if is_virtual_or_tun_interface(friendly) {
            return false;
        }
    }
    if let Some(ref desc) = iface.description {
        if is_virtual_or_tun_interface(desc) {
            return false;
        }
    }

    true
}

/// Synchronously enumerate active physical network interfaces and their clean IPv4 / global IPv6
/// addresses along with real OS interface indices (`IfIndex`) and gateway presence.
pub fn discover_physical_interfaces_sync() -> Vec<PhysicalInterface> {
    let mut out = Vec::new();
    for iface in netdev::get_interfaces() {
        if !is_physical_interface(&iface) {
            continue;
        }
        let mut ipv4 = Vec::new();
        for net in &iface.ipv4 {
            let ip = net.addr();
            if is_usable_physical_ip(IpAddr::V4(ip)) && !ipv4.contains(&ip) {
                ipv4.push(ip);
            }
        }
        let mut ipv6_global = Vec::new();
        for net in &iface.ipv6 {
            let ip = net.addr();
            if is_usable_physical_ip(IpAddr::V6(ip)) && !ipv6_global.contains(&ip) {
                ipv6_global.push(ip);
            }
        }
        if ipv4.is_empty() && ipv6_global.is_empty() {
            continue;
        }

        let has_gateway = iface
            .gateway
            .as_ref()
            .is_some_and(|gw| !gw.ipv4.is_empty() || !gw.ipv6.is_empty());
        let is_wired = matches!(
            iface.if_type,
            InterfaceType::Ethernet
                | InterfaceType::GigabitEthernet
                | InterfaceType::FastEthernetT
                | InterfaceType::FastEthernetFx
        );
        let idx = if iface.index != 0 {
            iface.index
        } else {
            interface_index_by_name(&iface.name)
        };

        out.push(PhysicalInterface {
            name: iface.name,
            friendly_name: iface.friendly_name,
            index: idx,
            has_gateway,
            is_wired,
            ipv4,
            ipv6_global,
        });
    }

    // Prioritize real physical interfaces with a default gateway first, then wired over Wi-Fi,
    // then global IPv6 presence, then deterministic name ordering.
    out.sort_by(|a, b| {
        b.has_gateway
            .cmp(&a.has_gateway)
            .then_with(|| b.is_wired.cmp(&a.is_wired))
            .then_with(|| b.ipv6_global.is_empty().cmp(&a.ipv6_global.is_empty()))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Synchronously enumerate stable physical NIC hardware MAC addresses (uppercase `AA:BB:CC:DD:EE:FF`)
/// with zero subprocesses. Virtual, loopback, tunnel, bridge, zero, broadcast, and multicast MACs
/// are excluded; both currently up and temporarily disconnected physical NICs are included so
/// switching Wi-Fi <-> Ethernet does not lose hardware identity.
pub fn discover_physical_nic_macs_sync() -> Vec<String> {
    let mut macs = Vec::new();
    for iface in netdev::get_interfaces() {
        if matches!(
            iface.if_type,
            InterfaceType::Loopback
                | InterfaceType::Tunnel
                | InterfaceType::Ppp
                | InterfaceType::ProprietaryVirtual
                | InterfaceType::Bridge
                | InterfaceType::PeerToPeerWireless
        ) {
            continue;
        }
        if is_virtual_or_tun_interface(&iface.name) {
            continue;
        }
        if let Some(ref friendly) = iface.friendly_name {
            if is_virtual_or_tun_interface(friendly) {
                continue;
            }
        }
        if let Some(ref desc) = iface.description {
            if is_virtual_or_tun_interface(desc) {
                continue;
            }
        }
        let Some(mac) = iface.mac_addr else {
            continue;
        };
        let b = mac.octets();
        if b == [0; 6] || b == [0xff; 6] || (b[0] & 0x01) != 0 {
            continue;
        }
        let formatted = format!(
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            b[0], b[1], b[2], b[3], b[4], b[5]
        );
        if !macs.contains(&formatted) {
            macs.push(formatted);
        }
    }
    macs.sort();
    macs
}

/// Async wrapper around [`discover_physical_interfaces_sync`] that never blocks the Tokio reactor.
pub async fn discover_physical_interfaces() -> Vec<PhysicalInterface> {
    tokio::task::spawn_blocking(discover_physical_interfaces_sync)
        .await
        .unwrap_or_default()
}

/// Return a deduplicated list of clean physical LAN/global IP addresses (IPv6 global first, then IPv4).
pub async fn discover_physical_ips() -> Vec<IpAddr> {
    let ifaces = discover_physical_interfaces().await;
    let mut ips = Vec::new();
    for iface in &ifaces {
        for &v6 in &iface.ipv6_global {
            let ip = IpAddr::V6(v6);
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
    }
    for iface in &ifaces {
        for &v4 in &iface.ipv4 {
            let ip = IpAddr::V4(v4);
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
    }
    ips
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

/// Bind a UDP socket explicitly pinned to a physical NIC so outbound STUN, hole-punching, and
/// direct QUIC traffic bypass Clash/Mihomo/Wintun/Surge/VPN TUN default routes at the OS kernel
/// level across Windows, macOS, and Linux.
pub fn bind_physical_udp_socket(
    iface: Option<&PhysicalInterface>,
    ipv6: bool,
) -> std::io::Result<UdpSocket> {
    let domain = if ipv6 { Domain::IPV6 } else { Domain::IPV4 };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_nonblocking(true);
    let _ = sock.set_send_buffer_size(2 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
    if ipv6 {
        let _ = sock.set_only_v6(true);
    }

    if let Some(nic) = iface {
        pin_socket_to_interface(&sock, nic, ipv6)?;
    }

    #[cfg(target_os = "windows")]
    disable_windows_udp_connreset(&sock);

    let bind_addr: SocketAddr = if ipv6 {
        if let Some(v6) = iface.and_then(|n| n.ipv6_global.first().copied()) {
            SocketAddr::from((v6, 0))
        } else {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        }
    } else if let Some(v4) = iface.and_then(|n| n.ipv4.first().copied()) {
        // On Windows & Linux, binding to the physical NIC's IPv4 address reinforces IP_UNICAST_IF
        // so the source IP is guaranteed to be the physical LAN IP rather than a TUN IP.
        // On macOS, IP_BOUND_IF already pins the egress NIC while keeping wildcard receive open.
        #[cfg(target_os = "macos")]
        {
            let _ = v4;
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        }
        #[cfg(not(target_os = "macos"))]
        {
            SocketAddr::from((v4, 0))
        }
    } else {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    };

    sock.bind(&bind_addr.into())?;
    Ok(sock.into())
}

/// Bind a non-blocking IPv4 loopback UDP socket with Windows `SIO_UDP_CONNRESET` disabled so
/// ICMP port-unreachable probes on loopback never poison `recv_from`.
pub(crate) fn bind_loopback_udp_socket() -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_nonblocking(true);
    let _ = sock.set_send_buffer_size(2 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
    #[cfg(target_os = "windows")]
    disable_windows_udp_connreset(&sock);
    sock.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into())?;
    Ok(sock.into())
}

fn pin_socket_to_interface(
    sock: &Socket,
    nic: &PhysicalInterface,
    ipv6: bool,
) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if nic.index != 0 {
            use std::os::fd::AsRawFd;
            let fd = sock.as_raw_fd();
            let idx = nic.index;
            let (level, opt) = if ipv6 {
                (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
            } else {
                (libc::IPPROTO_IP, libc::IP_BOUND_IF)
            };
            let rc = unsafe {
                libc::setsockopt(
                    fd,
                    level,
                    opt,
                    (&idx as *const u32).cast(),
                    std::mem::size_of::<u32>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        if nic.index != 0 {
            use std::os::windows::io::AsRawSocket;
            use windows_sys::Win32::Networking::WinSock::{
                setsockopt, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IP_UNICAST_IF, SOCKET,
            };
            let raw = sock.as_raw_socket() as SOCKET;
            // Per Microsoft Winsock2 docs:
            // - IP_UNICAST_IF expects the interface index in NETWORK byte order (big-endian).
            // - IPV6_UNICAST_IF expects the interface index in HOST byte order.
            let (level, opt, val) = if ipv6 {
                (IPPROTO_IPV6, IPV6_UNICAST_IF, nic.index)
            } else {
                (IPPROTO_IP, IP_UNICAST_IF, nic.index.to_be())
            };
            let rc = unsafe {
                setsockopt(
                    raw,
                    level,
                    opt,
                    (&val as *const u32).cast::<u8>(),
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        if !nic.name.is_empty() {
            // SO_BINDTODEVICE requires CAP_NET_RAW on older kernels; best-effort and fall back
            // gracefully to source-IP bind on unprivileged processes.
            let _ = sock.bind_device(Some(nic.name.as_bytes()));
        }
        let _ = ipv6;
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (sock, nic, ipv6);
        Ok(())
    }
}

/// Disable Windows `SIO_UDP_CONNRESET` so ICMP Port Unreachable responses received during NAT
/// hole-punching port sweeps never poison subsequent `recv_from` calls with `WSAECONNRESET`.
#[cfg(target_os = "windows")]
fn disable_windows_udp_connreset(sock: &Socket) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAIoctl, SIO_UDP_CONNRESET, SOCKET};
    let raw = sock.as_raw_socket() as SOCKET;
    let enable: u32 = 0;
    let mut bytes_returned: u32 = 0;
    unsafe {
        let _ = WSAIoctl(
            raw,
            SIO_UDP_CONNRESET,
            (&enable as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            None,
        );
    }
}

/// Compute a deterministic birthday-attack port spray sequence for symmetric NAT hole-punching:
/// combines linear-stride guesses around `observed_port` (covers sequential-port NATs in 1-16 packets)
/// with coprime pseudo-random probes across ephemeral range `1024..=65535` (covers random symmetric NATs).
pub fn symmetric_nat_probe_ports(observed_port: u16, count: usize) -> Vec<u16> {
    fn push_unique(ports: &mut Vec<u16>, p: u16) {
        if p >= 1024 && !ports.contains(&p) {
            ports.push(p);
        }
    }

    let mut ports = Vec::with_capacity(count);

    // First: tight neighborhood around STUN-observed external port (covers delta +1/+2/+4 NATs).
    for delta in 0i32..=16 {
        if ports.len() >= count {
            break;
        }
        if delta == 0 {
            push_unique(&mut ports, observed_port);
        } else {
            let up = observed_port as i32 + delta;
            if up <= 65535 {
                push_unique(&mut ports, up as u16);
            }
            if ports.len() < count {
                let down = observed_port as i32 - delta;
                if down >= 1024 {
                    push_unique(&mut ports, down as u16);
                }
            }
        }
    }

    // Second: deterministic Weyl-sequence spray across the ephemeral space (birthday-paradox match).
    let mut state: u32 = (observed_port as u32).wrapping_mul(2654435761) ^ 0xA37E_9123;
    while ports.len() < count {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let p = 1024 + ((state >> 16) as u16 % (65535 - 1024));
        push_unique(&mut ports, p);
    }
    ports
}

/// Compute a deterministic pseudo-random port spray seeded by `seed` for multi-socket birthday
/// attacks against dual-symmetric NATs.
pub fn birthday_attack_ports(seed: u32, count: usize) -> Vec<u16> {
    let mut ports = Vec::with_capacity(count);
    let mut state = seed.wrapping_mul(2654435761) ^ 0x9E37_79B9;
    while ports.len() < count {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let p = 1024 + ((state >> 16) as u16 % (65535 - 1024));
        if !ports.contains(&p) {
            ports.push(p);
        }
    }
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_clash_tun_and_fake_ip_and_keeps_physical_nics() {
        assert!(is_virtual_or_tun_interface("utun4"));
        assert!(is_virtual_or_tun_interface("Meta"));
        assert!(is_virtual_or_tun_interface("Mihomo"));
        assert!(is_virtual_or_tun_interface("Clash"));
        assert!(is_virtual_or_tun_interface("lo0"));
        assert!(is_virtual_or_tun_interface("tailscale0"));
        assert!(is_virtual_or_tun_interface(
            "vEthernet (WSL (Hyper-V firewall))"
        ));
        assert!(is_virtual_or_tun_interface("蓝牙网络连接"));
        assert!(!is_virtual_or_tun_interface("en0"));
        assert!(!is_virtual_or_tun_interface("eth0"));
        assert!(!is_virtual_or_tun_interface("Wi-Fi"));
        assert!(!is_virtual_or_tun_interface("以太网"));

        assert!(!is_usable_physical_ip(IpAddr::V4(Ipv4Addr::new(
            198, 18, 0, 1
        ))));
        assert!(!is_usable_physical_ip(IpAddr::V4(Ipv4Addr::new(
            127, 0, 0, 1
        ))));
        assert!(!is_usable_physical_ip(IpAddr::V4(Ipv4Addr::new(
            169, 254, 1, 2
        ))));
        assert!(is_usable_physical_ip(IpAddr::V4(Ipv4Addr::new(
            192, 168, 1, 42
        ))));
        assert!(!is_usable_physical_ip(IpAddr::V6(
            "fd00::1".parse().unwrap()
        )));
        assert!(is_usable_physical_ip(IpAddr::V6(
            "240e:3b4:1::1".parse().unwrap()
        )));
    }

    #[test]
    fn symmetric_nat_probe_ports_covers_neighborhood_and_birthday_spread() {
        let ports = symmetric_nat_probe_ports(40_000, 64);
        assert_eq!(ports.len(), 64);
        assert_eq!(ports[0], 40_000);
        assert!(ports.contains(&40_001));
        assert!(ports.contains(&39_999));
        assert!(ports.contains(&40_016));
        let unique: std::collections::HashSet<u16> = ports.iter().copied().collect();
        assert_eq!(unique.len(), 64);
    }

    #[test]
    fn discovers_real_physical_nic_and_binds_pinned_udp_socket() {
        let nics = discover_physical_interfaces_sync();
        if let Some(primary) = nics.first() {
            assert!(!is_virtual_or_tun_interface(&primary.name));
            let sock = bind_physical_udp_socket(Some(primary), false)
                .expect("bind physical IPv4 UDP socket");
            assert_ne!(sock.local_addr().unwrap().port(), 0);
        }
    }
}
