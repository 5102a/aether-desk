//! P3 Zero-Trust Security Audit Log (`audit.jsonl`), One-Time Temporary Assist Codes,
//! Short Pairing URIs (`aether://pair?...`), and LAN Wake-on-LAN magic packet sender.

use std::collections::HashMap;
use std::io::Write as _;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_protocol::tunnel::AuditLogEntry;
use ring::rand::{SecureRandom, SystemRandom};

use crate::CoreError;

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Append-only local JSONL audit log writer (capped with simple rotation when > 4 MiB).
#[derive(Clone)]
pub struct AuditLogger {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl AuditLogger {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn record(&self, peer_id: &str, action: &str, detail: impl Into<String>, allowed: bool) {
        let entry = AuditLogEntry {
            timestamp_unix_ms: now_unix_ms(),
            peer_id: peer_id.to_string(),
            action: action.to_string(),
            detail: detail.into(),
            allowed,
        };
        let Ok(line) = serde_json::to_string(&entry) else {
            return;
        };
        let _guard = self.lock.lock();
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Simple size guard: rotate once exceeding 4 MiB so audit log never grows unbounded.
        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() > 4 * 1024 * 1024 {
                let bak = self.path.with_extension("jsonl.prev");
                let _ = std::fs::rename(&self.path, &bak);
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "{line}");
        }
    }

    pub fn read_recent(&self, limit: usize) -> Vec<AuditLogEntry> {
        read_recent_audit_entries(&self.path, limit)
    }
}

pub fn read_recent_audit_entries(path: &Path, limit: usize) -> Vec<AuditLogEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let cap = limit.clamp(1, 500);
    let mut entries: Vec<AuditLogEntry> = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<AuditLogEntry>(line).ok())
        .collect();
    if entries.len() > cap {
        entries.drain(..entries.len() - cap);
    }
    entries.reverse();
    entries
}

/// One-time temporary assist code with expiration (lets a helper connect once without permanent ACL).
#[derive(Debug, Clone)]
pub struct ActiveAssistCode {
    pub code: String,
    pub created_at: Instant,
    pub ttl: Duration,
    pub view_only: bool,
}

impl ActiveAssistCode {
    pub fn remaining_secs(&self) -> u64 {
        self.ttl.saturating_sub(self.created_at.elapsed()).as_secs()
    }

    pub fn is_expired(&self) -> bool {
        self.created_at.elapsed() >= self.ttl
    }
}

#[derive(Clone, Default)]
pub struct AssistCodeManager {
    inner: Arc<Mutex<AssistState>>,
}

#[derive(Default)]
struct AssistState {
    active_code: Option<ActiveAssistCode>,
    /// Temporarily authorized peer IDs redeemed via one-time assist code (auto-expire).
    ephemeral_peers: HashMap<String, Instant>,
}

impl AssistCodeManager {
    /// Generate a fresh 8-character human-friendly one-time code (e.g. `A7K4-M9P2`).
    pub fn generate(&self, ttl_secs: u64, view_only: bool) -> ActiveAssistCode {
        const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut raw = [0u8; 8];
        let _ = SystemRandom::new().fill(&mut raw);
        let chars: Vec<char> = raw
            .iter()
            .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
            .collect();
        let code = format!(
            "{}{}{}{}-{}{}{}{}",
            chars[0], chars[1], chars[2], chars[3], chars[4], chars[5], chars[6], chars[7]
        );
        let active = ActiveAssistCode {
            code,
            created_at: Instant::now(),
            ttl: Duration::from_secs(ttl_secs.clamp(60, 3600)),
            view_only,
        };
        if let Ok(mut g) = self.inner.lock() {
            g.active_code = Some(active.clone());
        }
        active
    }

    pub fn current(&self) -> Option<ActiveAssistCode> {
        let mut g = self.inner.lock().ok()?;
        if g.active_code.as_ref().is_some_and(|c| c.is_expired()) {
            g.active_code = None;
        }
        g.active_code.clone()
    }

    pub fn revoke(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.active_code = None;
            g.ephemeral_peers.clear();
        }
    }

    /// Consume the one-time assist code and grant `peer_id` temporary access for `session_ttl`.
    pub fn redeem(&self, code: &str, peer_id: &str, session_ttl: Duration) -> Result<bool, String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "assist state lock poisoned".to_string())?;
        let Some(active) = g.active_code.as_ref() else {
            return Err("no active temporary assist code on host".into());
        };
        if active.is_expired() {
            g.active_code = None;
            return Err("temporary assist code has expired".into());
        }
        let norm_input = code.trim().replace('-', "").to_ascii_uppercase();
        let norm_expected = active.code.replace('-', "").to_ascii_uppercase();
        if norm_input != norm_expected {
            return Err("invalid temporary assist code".into());
        }
        let view_only = active.view_only;
        g.active_code = None;
        g.ephemeral_peers
            .insert(peer_id.to_ascii_lowercase(), Instant::now() + session_ttl);
        Ok(view_only)
    }

    pub fn is_ephemerally_authorized(&self, peer_id: &str) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let now = Instant::now();
        g.ephemeral_peers.retain(|_, exp| *exp > now);
        g.ephemeral_peers
            .contains_key(&peer_id.trim().to_ascii_lowercase())
    }
}

/// Compact pairing / share-connect URI for one-scan QR or one-click URL connection.
///
/// Supports both legacy `aether://pair?id=...&name=...&relay=...` and extended
/// `aether://connect?id=...&name=...&relay=...&token=...&direct=...&code=...&os=...&auto=1`
/// as well as web-wrapped HTTPS share links containing `?id=...` / `#id=...`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PairInvite {
    pub endpoint_id: String,
    pub device_name: String,
    pub relay_url: String,
    pub backup_relays: Vec<String>,
    pub relay_token: String,
    pub direct_addr: String,
    pub mac_address: String,
    pub assist_code: String,
    pub os_hint: String,
    pub auto_connect: bool,
}

impl PairInvite {
    /// Legacy compact pairing URI (`aether://pair?...`) for backward compatibility.
    pub fn to_uri(&self) -> String {
        self.encode_with_prefix("aether://pair?")
    }

    /// Shareable one-click / QR-scannable connect URL (`aether://connect?...`).
    pub fn to_share_uri(&self) -> String {
        self.encode_with_prefix("aether://connect?")
    }

    fn normalize_relays(&mut self) {
        let mut config = aether_transport::session::TransportConfig::default();
        let urls = std::iter::once(self.relay_url.clone())
            .chain(self.backup_relays.iter().cloned())
            .collect();
        config.configure_relays(urls, &self.relay_token);
        let mut relays = config.relay_urls.into_iter();
        self.relay_url = relays.next().unwrap_or_default();
        self.backup_relays = relays.collect();
        self.relay_token = if self.relay_url.is_empty() {
            String::new()
        } else if let Some(shared) = config.relay_auth_token {
            shared
        } else {
            config
                .relay_servers
                .iter()
                .map(|server| server.auth_token.as_deref().unwrap_or_default())
                .collect::<Vec<_>>()
                .join(",")
        };
        if self.relay_token.chars().all(|c| c == ',') {
            self.relay_token.clear();
        }
    }

    fn encode_with_prefix(&self, prefix: &str) -> String {
        let mut invite = self.clone();
        invite.normalize_relays();
        let mut out = format!(
            "{prefix}id={}&name={}",
            self.endpoint_id.trim(),
            url_encode_simple(self.device_name.trim())
        );
        if !invite.relay_url.trim().is_empty() {
            out.push_str("&relay=");
            out.push_str(&url_encode_simple(invite.relay_url.trim()));
        }
        for backup in &invite.backup_relays {
            let trimmed = backup.trim();
            if !trimmed.is_empty() {
                out.push_str("&backup_relay=");
                out.push_str(&url_encode_simple(trimmed));
            }
        }
        if !invite.relay_token.trim().is_empty() {
            out.push_str("&token=");
            out.push_str(&url_encode_simple(invite.relay_token.trim()));
        }
        if !self.direct_addr.trim().is_empty() {
            out.push_str("&direct=");
            out.push_str(&url_encode_simple(self.direct_addr.trim()));
        }
        if !self.mac_address.trim().is_empty() {
            out.push_str("&mac=");
            out.push_str(&url_encode_simple(self.mac_address.trim()));
        }
        if !self.assist_code.trim().is_empty() {
            out.push_str("&code=");
            out.push_str(&url_encode_simple(self.assist_code.trim()));
        }
        if !self.os_hint.trim().is_empty() {
            out.push_str("&os=");
            out.push_str(&url_encode_simple(self.os_hint.trim()));
        }
        if self.auto_connect {
            out.push_str("&auto=1");
        }
        out
    }

    pub fn parse_uri(uri: &str) -> Result<Self, CoreError> {
        let trimmed = uri.trim();
        let query = if let Some(q) = trimmed.strip_prefix("aether://pair?") {
            q
        } else if let Some(q) = trimmed.strip_prefix("aether://connect?") {
            q
        } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            if let Some((_, q)) = trimmed.split_once('?') {
                q.split('#').next().unwrap_or(q)
            } else if let Some((_, f)) = trimmed.split_once('#') {
                f.strip_prefix("aether?").unwrap_or(f)
            } else {
                return Err(CoreError::Tunnel(
                    "共享链接缺少设备参数（需包含 ?id=...）".into(),
                ));
            }
        } else {
            return Err(CoreError::Tunnel(
                "共享链接必须以 aether://connect?、aether://pair? 或 https:// 开头".into(),
            ));
        };

        let mut invite = Self::default();
        let is_connect_scheme = trimmed.starts_with("aether://connect?");
        for part in query.split('&') {
            if let Some((k, v)) = part.split_once('=') {
                let val = url_decode_simple(v);
                match k {
                    "id" => invite.endpoint_id = val,
                    "name" => invite.device_name = val,
                    "relay" => invite.relay_url = val,
                    "backup_relay" => invite.backup_relays.push(val),
                    "token" => invite.relay_token = val,
                    "direct" => invite.direct_addr = val,
                    "mac" => invite.mac_address = val,
                    "code" => invite.assist_code = val,
                    "os" => invite.os_hint = val,
                    "auto" => invite.auto_connect = val == "1" || val.eq_ignore_ascii_case("true"),
                    _ => {}
                }
            }
        }
        if is_connect_scheme && !query.contains("auto=") {
            invite.auto_connect = true;
        }
        if invite.endpoint_id.len() < 32 {
            return Err(CoreError::Tunnel(
                "共享链接缺少有效的设备 EndpointId".into(),
            ));
        }
        invite.normalize_relays();
        Ok(invite)
    }
}

/// Platform-agnostic QR code matrix (`size x size`, `1` = dark module, `0` = light module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: u32,
    pub modules: Vec<u8>,
}

/// Encode any share URI / pairing string into a crisp QR matrix (`EcLevel::M`) for
/// Desktop `egui`, Android `Compose`, and iOS `SwiftUI` vector rendering.
pub fn generate_qr_matrix(content: &str) -> Result<QrMatrix, CoreError> {
    let code = qrcode::QrCode::with_error_correction_level(content.as_bytes(), qrcode::EcLevel::M)
        .map_err(|e| CoreError::Tunnel(format!("生成二维码失败：{e}")))?;
    let size = code.width() as u32;
    let modules = code
        .into_colors()
        .into_iter()
        .map(|c| match c {
            qrcode::Color::Dark => 1u8,
            qrcode::Color::Light => 0u8,
        })
        .collect();
    Ok(QrMatrix { size, modules })
}

/// Decode a QR code from any local PNG/JPEG/WebP/BMP screenshot or photo file (pure Rust, zero
/// native deps) — enables instant "上传二维码识别连接" on Windows/macOS/Linux Desktop.
#[cfg(feature = "qr-image-decode")]
pub fn decode_qr_from_image_file(path: &Path) -> Result<String, CoreError> {
    let img = image::open(path)
        .map_err(|e| CoreError::Tunnel(format!("无法打开二维码图片 {}: {e}", path.display())))?
        .to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(img);
    let grids = prepared.detect_grids();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let trimmed = content.trim().to_string();
            if !trimmed.is_empty() {
                return Ok(trimmed);
            }
        }
    }
    Err(CoreError::Tunnel(
        "未在图片中识别到有效二维码，请确保二维码清晰完整".into(),
    ))
}

fn url_encode_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn url_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Send an IEEE 802.3 Wake-on-LAN magic packet (UDP broadcast port 9) to wake a sleeping LAN host.
pub fn send_wol_magic_packet(mac_str: &str) -> Result<(), CoreError> {
    let mac = parse_mac_address(mac_str)?;
    let mut packet = [0u8; 102];
    packet[..6].fill(0xFF);
    for i in 0..16 {
        let start = 6 + i * 6;
        packet[start..start + 6].copy_from_slice(&mac);
    }
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    sock.send_to(&packet, "255.255.255.255:9")?;
    Ok(())
}

pub fn parse_mac_address(raw: &str) -> Result<[u8; 6], CoreError> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if cleaned.len() != 12 {
        return Err(CoreError::Tunnel(format!(
            "invalid MAC address '{raw}' (expected 6 hex bytes like AA:BB:CC:DD:EE:FF)"
        )));
    }
    let mut out = [0u8; 6];
    for i in 0..6 {
        out[i] = u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16)
            .map_err(|_| CoreError::Tunnel(format!("invalid hex in MAC '{raw}'")))?;
    }
    Ok(out)
}

/// Best-effort detection of the local machine's primary physical LAN/Wi-Fi MAC address
/// (used to auto-embed `&mac=AA:BB:CC:DD:EE:FF` in QR / Share URLs for 1-tap Wake-on-LAN).
pub fn detect_local_primary_mac() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "(Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and $_.MacAddress -and $_.InterfaceDescription -notmatch 'Virtual|Loopback|TAP|TUN|Clash|Tailscale|VPN' } | Sort-Object -Property LinkSpeed -Descending | Select-Object -First 1 -ExpandProperty MacAddress)",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let raw = String::from_utf8_lossy(&out.stdout)
            .trim()
            .replace('-', ":");
        if parse_mac_address(&raw).is_ok() {
            return Some(raw.to_ascii_uppercase());
        }
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("ifconfig")
            .arg("en0")
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(mac) = trimmed.strip_prefix("ether ") {
                let candidate = mac.split_whitespace().next().unwrap_or("");
                if parse_mac_address(candidate).is_ok() {
                    return Some(candidate.to_ascii_uppercase());
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(rd) = std::fs::read_dir("/sys/class/net") {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name == "lo"
                    || name.starts_with("docker")
                    || name.starts_with("br-")
                    || name.starts_with("veth")
                    || name.starts_with("tailscale")
                    || name.starts_with("tun")
                {
                    continue;
                }
                let oper =
                    std::fs::read_to_string(entry.path().join("operstate")).unwrap_or_default();
                if oper.trim() != "up" {
                    continue;
                }
                if let Ok(addr) = std::fs::read_to_string(entry.path().join("address")) {
                    let cand = addr.trim();
                    if cand != "00:00:00:00:00:00" && parse_mac_address(cand).is_ok() {
                        return Some(cand.to_ascii_uppercase());
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_logger_writes_and_reads_newest_first() {
        let path = std::env::temp_dir().join(format!("aether-audit-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let logger = AuditLogger::new(path.clone());
        logger.record("peer-1", "exec", "uname -a", true);
        logger.record("peer-2", "privacy", "SolidBlack", true);
        let recent = logger.read_recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].action, "privacy");
        assert_eq!(recent[1].action, "exec");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn assist_code_redeems_once_and_authorizes_peer() {
        let mgr = AssistCodeManager::default();
        let active = mgr.generate(300, true);
        assert_eq!(active.code.len(), 9);
        assert!(mgr
            .redeem("WRONG-CODE", "peer-a", Duration::from_secs(60))
            .is_err());
        let view_only = mgr
            .redeem(
                &active.code.to_lowercase(),
                "peer-a",
                Duration::from_secs(60),
            )
            .expect("valid redeem");
        assert!(view_only);
        assert!(mgr.is_ephemerally_authorized("peer-a"));
        // Single-use: second redeem fails.
        assert!(mgr
            .redeem(&active.code, "peer-b", Duration::from_secs(60))
            .is_err());
    }

    #[test]
    fn invite_roundtrip_keeps_credentials_with_their_original_relay() {
        let invite = PairInvite {
            endpoint_id: "a".repeat(64),
            relay_url: "https://one.example".into(),
            backup_relays: vec!["https://one.example/".into(), "https://two.example".into()],
            relay_token: "\r\nunused\r\nsecond".into(),
            ..Default::default()
        };
        let parsed = PairInvite::parse_uri(&invite.to_share_uri()).unwrap();
        assert_eq!(parsed.backup_relays, ["https://two.example"]);
        assert_eq!(parsed.relay_token, ",second");
    }

    #[test]
    fn pair_invite_and_mac_parse_roundtrip() {
        let invite = PairInvite {
            endpoint_id: "2aa03c1148292f7d871a7e962138e24ffe91de450293f4a31d3258437608a98a".into(),
            device_name: "MacBook Pro 16".into(),
            relay_url: "https://relay.example.com".into(),
            ..Default::default()
        };
        let uri = invite.to_uri();
        let parsed = PairInvite::parse_uri(&uri).expect("parse pair uri");
        assert_eq!(parsed, invite);

        let full = PairInvite {
            endpoint_id: "5dbe9a124c39b5b8a92bd46754ef1de70f8ccd1f93f66f155bde86af0b89fb5e".into(),
            device_name: "Pixel 8a".into(),
            relay_url: "https://relay.example.com".into(),
            backup_relays: vec!["https://backup.example.com".into()],
            relay_token: "tok123".into(),
            direct_addr: "192.0.2.10:4100".into(),
            mac_address: "AA:BB:CC:DD:EE:FF".into(),
            assist_code: "ABCD-1234".into(),
            os_hint: "Android".into(),
            auto_connect: true,
        };
        let share_uri = full.to_share_uri();
        assert!(share_uri.starts_with("aether://connect?"));
        let parsed_full = PairInvite::parse_uri(&share_uri).expect("parse share uri");
        assert_eq!(parsed_full, full);

        let qr = generate_qr_matrix(&share_uri).expect("generate qr matrix");
        assert!(qr.size >= 21);
        assert_eq!(qr.modules.len(), (qr.size * qr.size) as usize);

        assert_eq!(
            parse_mac_address("aa:bb-cc:dd:ee:ff").expect("mac"),
            [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]
        );
    }
}
