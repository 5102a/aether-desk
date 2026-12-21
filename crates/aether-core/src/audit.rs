//! P3 Zero-Trust Security Audit Log (`audit.jsonl`), One-Time Temporary Assist Codes,
//! Short Pairing URIs (`aether://pair?...`), and LAN Wake-on-LAN magic packet sender.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write as _;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_protocol::approval::{
    AuditChainAnchor, AuditLogEntryV2, AuditManifest, AuditShardInfo, CallerKind, HitlErrorCode,
    RiskTier, AGENT_RPC_V2_VERSION, AUDIT_GENESIS_HASH, AUDIT_MAX_RETENTION_DAYS, AUDIT_MAX_SHARDS,
    AUDIT_MAX_SHARD_BYTES, AUDIT_PREVIEW_MAX_CHARS,
};
use aether_protocol::tunnel::AuditLogEntry;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::CoreError;

const DEFAULT_T0_BUFFER_CAP: usize = 256;
const MS_PER_DAY: u64 = 86_400_000;
const MANIFEST_FILE_NAME: &str = "manifest.json";

/// Secret-bearing field names redacted unconditionally in audit previews.
const SECRET_FIELD_BLACKLIST: &[&str] = &[
    "token",
    "access_token",
    "refresh_token",
    "auth_token",
    "id_token",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "pwd",
    "api_key",
    "apikey",
    "x-api-key",
    "authorization",
    "cookie",
    "set-cookie",
    "private_key",
    "privatekey",
    "access_key",
    "session_key",
    "signature_hex",
    "nonce",
];

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Compute lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    bytes_to_lower_hex(&digest)
}

/// Compute lowercase hexadecimal HMAC-SHA256 tag over `data` with `key`.
pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    let s_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    let tag = ring::hmac::sign(&s_key, data);
    bytes_to_lower_hex(tag.as_ref())
}

/// Constant-time equality check for hex-encoded MAC signatures.
pub fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Recursively canonicalize a JSON value with deterministically sorted object keys.
pub fn canonicalize_json(value: &Value) -> String {
    let normalized = sort_json_value(value);
    serde_json::to_string(&normalized).unwrap_or_else(|_| "null".to_string())
}

fn sort_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), sort_json_value(v));
            }
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_json_value).collect()),
        other => other.clone(),
    }
}

/// Compute `canonical_args_sha256` from a JSON string (falling back to raw UTF-8 SHA-256).
pub fn canonical_args_sha256(raw_json: &str) -> String {
    match serde_json::from_str::<Value>(raw_json) {
        Ok(val) => {
            let canon = canonicalize_json(&val);
            sha256_hex(canon.as_bytes())
        }
        Err(_) => sha256_hex(raw_json.as_bytes()),
    }
}

/// Canonical JSON representation of an `AuditLogEntryV2` excluding `entry_hash`.
pub fn canonical_audit_entry_payload(entry: &AuditLogEntryV2) -> String {
    let val = serde_json::json!({
        "schema_version": entry.schema_version,
        "seq": entry.seq,
        "timestamp_unix_ms": entry.timestamp_unix_ms,
        "trace_id": entry.trace_id,
        "request_id": entry.request_id,
        "task_id": entry.task_id,
        "peer_id": entry.peer_id,
        "caller_kind": entry.caller_kind,
        "action": entry.action,
        "method": entry.method,
        "risk_tier": entry.risk_tier,
        "canonical_args_sha256": entry.canonical_args_sha256,
        "args_preview": entry.args_preview,
        "decision": entry.decision,
        "allowed": entry.allowed,
        "error_code": entry.error_code,
        "prev_hash": entry.prev_hash,
    });
    canonicalize_json(&val)
}

/// Compute `SHA-256(prev_hash + "\n" + canonical_json(entry_without_entry_hash))`.
pub fn compute_audit_entry_hash(prev_hash: &str, entry: &AuditLogEntryV2) -> String {
    let mut preimage = String::with_capacity(prev_hash.len() + 256);
    preimage.push_str(prev_hash);
    preimage.push('\n');
    preimage.push_str(&canonical_audit_entry_payload(entry));
    sha256_hex(preimage.as_bytes())
}

/// Sanitize text for audit preview & challenge display:
/// 1. Strip ANSI CSI/OSC escape sequences.
/// 2. Strip CR/LF and ASCII control characters (prevents log/terminal injection).
/// 3. Redact private key blocks, bearer tokens, known API token prefixes, JWTs, and
///    blacklisted key-value secrets.
/// 4. Truncate strictly to `<= max_chars` Unicode scalar values.
pub fn sanitize_audit_text(raw: &str, max_chars: usize) -> String {
    let no_ansi = crate::tunnel::strip_ansi_escapes(raw);
    let mut single_line = String::with_capacity(no_ansi.len());
    for ch in no_ansi.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' || ch.is_control() {
            if !single_line.ends_with(' ') {
                single_line.push(' ');
            }
        } else {
            single_line.push(ch);
        }
    }

    let mut redacted = redact_private_key_blocks(&single_line);
    redacted = redact_bearer_tokens(&redacted);
    redacted = redact_known_token_prefixes(&redacted);
    redacted = redact_blacklisted_kv_pairs(&redacted);
    redacted = redacted.trim().to_string();

    if max_chars == 0 {
        return String::new();
    }
    let count = redacted.chars().count();
    if count <= max_chars {
        return redacted;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut truncated: String = redacted.chars().take(max_chars - 1).collect();
    truncated.push('…');
    truncated
}

fn redact_private_key_blocks(input: &str) -> String {
    const BEGIN_PREFIX: &str = "-----BEGIN ";
    const END_MARKER: &str = "-----";
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(BEGIN_PREFIX) {
        out.push_str(&rest[..start]);
        let after_begin = &rest[start + BEGIN_PREFIX.len()..];
        if let Some(header_end) = after_begin.find(END_MARKER) {
            let header_label = &after_begin[..header_end];
            if header_label.to_ascii_uppercase().contains("PRIVATE KEY") {
                out.push_str("[REDACTED_PRIVATE_KEY]");
                let after_header = &after_begin[header_end + END_MARKER.len()..];
                // Skip through the corresponding END footer if present in the same string.
                let end_needle = "-----END ";
                if let Some(end_pos) = after_header.find(end_needle) {
                    let tail = &after_header[end_pos + end_needle.len()..];
                    if let Some(footer_end) = tail.find(END_MARKER) {
                        rest = &tail[footer_end + END_MARKER.len()..];
                        continue;
                    }
                }
                rest = "";
                continue;
            }
        }
        out.push_str(BEGIN_PREFIX);
        rest = after_begin;
    }
    out.push_str(rest);
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0usize;
    let needle = "bearer ";
    while let Some(rel) = lower[idx..].find(needle) {
        let abs = idx + rel;
        out.push_str(&input[idx..abs + needle.len()]);
        out.push_str("[REDACTED]");
        let mut end = abs + needle.len();
        while end < input.len() {
            let b = input.as_bytes()[end];
            if b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b',' | b';' | b')' | b'}') {
                break;
            }
            end += 1;
        }
        idx = end;
    }
    out.push_str(&input[idx..]);
    out
}

fn redact_known_token_prefixes(input: &str) -> String {
    const PREFIXES: &[&str] = &[
        "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "AKIA", "ASIA", "sk-", "AIza", "xoxb-", "xoxp-",
    ];
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched = false;
        // Detect JWT-like three-segment tokens starting with "eyJ"
        if input[i..].starts_with("eyJ") && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut end = i;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_' | b'.'))
            {
                end += 1;
            }
            let cand = &input[i..end];
            if cand.len() >= 24 && cand.split('.').count() == 3 {
                out.push_str("[REDACTED_JWT]");
                i = end;
                continue;
            }
        }
        for prefix in PREFIXES {
            if input[i..].starts_with(prefix)
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                let mut end = i + prefix.len();
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'-' | b'_' | b'.'))
                {
                    end += 1;
                }
                if end - (i + prefix.len()) >= 12 {
                    out.push_str("[REDACTED_TOKEN]");
                    i = end;
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn redact_blacklisted_kv_pairs(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let key_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-'))
        {
            i += 1;
        }
        if i > key_start {
            let key = &input[key_start..i];
            let key_low = key.to_ascii_lowercase();
            let is_secret = SECRET_FIELD_BLACKLIST.iter().any(|k| *k == key_low);
            if is_secret {
                let mut j = i;
                // Optional closing quote on JSON key
                let key_quoted = j < bytes.len() && matches!(bytes[j], b'"' | b'\'');
                if key_quoted {
                    j += 1;
                }
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'=' | b':') {
                    let sep_end = j + 1;
                    out.push_str(&input[key_start..sep_end]);
                    let mut v = sep_end;
                    while v < bytes.len() && bytes[v] == b' ' {
                        out.push(' ');
                        v += 1;
                    }
                    if v < bytes.len() && matches!(bytes[v], b'"' | b'\'') {
                        let q = bytes[v];
                        out.push(q as char);
                        out.push_str("[REDACTED]");
                        v += 1;
                        while v < bytes.len() {
                            if bytes[v] == b'\\' && v + 1 < bytes.len() {
                                v += 2;
                                continue;
                            }
                            if bytes[v] == q {
                                out.push(q as char);
                                v += 1;
                                break;
                            }
                            v += 1;
                        }
                    } else {
                        out.push_str("[REDACTED]");
                        while v < bytes.len()
                            && !bytes[v].is_ascii_whitespace()
                            && !matches!(bytes[v], b',' | b';' | b'&' | b'}' | b']' | b')')
                        {
                            v += 1;
                        }
                    }
                    i = v;
                    continue;
                }
            }
            out.push_str(key);
            continue;
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Input payload for writing a hash-chained `AuditLogEntryV2`.
#[derive(Debug, Clone)]
pub struct AuditRecordV2Input {
    pub trace_id: String,
    pub request_id: String,
    pub task_id: Option<String>,
    pub peer_id: String,
    pub caller_kind: CallerKind,
    pub action: String,
    pub method: String,
    pub risk_tier: RiskTier,
    pub canonical_args_sha256: String,
    pub raw_preview: String,
    pub decision: String,
    pub allowed: bool,
    pub error_code: Option<i64>,
}

/// Result of verifying an audit hash chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainVerifyResult {
    pub valid: bool,
    pub checked_entries: usize,
    pub tail_seq: u64,
    pub tail_hash: String,
    pub error: Option<String>,
}

/// Verify strict monotonicity, `prev_hash` linkage, and SHA-256 integrity across entries.
/// If `expected_start_prev_hash` is `None`, the first entry is verified against `AUDIT_GENESIS_HASH`.
pub fn verify_audit_chain(
    entries: &[AuditLogEntryV2],
    expected_start_prev_hash: Option<&str>,
) -> ChainVerifyResult {
    let mut prev_hash = expected_start_prev_hash
        .unwrap_or(AUDIT_GENESIS_HASH)
        .to_string();
    let mut prev_seq: Option<u64> = None;

    for (idx, entry) in entries.iter().enumerate() {
        if let Some(last_seq) = prev_seq {
            if entry.seq <= last_seq {
                return ChainVerifyResult {
                    valid: false,
                    checked_entries: idx,
                    tail_seq: last_seq,
                    tail_hash: prev_hash.clone(),
                    error: Some(format!(
                        "non-monotonic seq at index {idx}: {} <= {last_seq}",
                        entry.seq
                    )),
                };
            }
        }
        if entry.prev_hash != prev_hash {
            return ChainVerifyResult {
                valid: false,
                checked_entries: idx,
                tail_seq: prev_seq.unwrap_or(0),
                tail_hash: prev_hash.clone(),
                error: Some(format!(
                    "prev_hash mismatch at seq {}: expected {prev_hash}, got {}",
                    entry.seq, entry.prev_hash
                )),
            };
        }
        let expected_hash = compute_audit_entry_hash(&entry.prev_hash, entry);
        if entry.entry_hash != expected_hash {
            return ChainVerifyResult {
                valid: false,
                checked_entries: idx,
                tail_seq: prev_seq.unwrap_or(0),
                tail_hash: prev_hash.clone(),
                error: Some(format!(
                    "entry_hash mismatch at seq {}: expected {expected_hash}, got {}",
                    entry.seq, entry.entry_hash
                )),
            };
        }
        prev_hash = entry.entry_hash.clone();
        prev_seq = Some(entry.seq);
    }

    ChainVerifyResult {
        valid: true,
        checked_entries: entries.len(),
        tail_seq: prev_seq.unwrap_or(0),
        tail_hash: prev_hash,
        error: None,
    }
}

/// Abstract sink for HITL v2 hash-chained audit records.
pub trait AuditSink: Send + Sync {
    fn write_entry(&self, input: AuditRecordV2Input) -> Result<AuditLogEntryV2, String>;
    fn tail_anchor(&self, trace_id: &str) -> Option<AuditChainAnchor>;
    fn verify_chain(&self) -> Result<ChainVerifyResult, String>;
}

/// Resilient audit sink wrapper implementing the frozen fail-closed contract:
/// - T2/T3 (and any non-T0 write): returns `Err(HitlErrorCode::AuditSinkUnavailable)` on failure.
/// - T0 read-only: buffers sanitized warning entries in memory (bounded ring) and logs `warn!`.
#[derive(Clone)]
pub struct ResilientAuditSink {
    primary: Arc<dyn AuditSink>,
    t0_fallback_buffer: Arc<Mutex<VecDeque<AuditLogEntryV2>>>,
    max_t0_buffer: usize,
}

impl ResilientAuditSink {
    pub fn new(primary: Arc<dyn AuditSink>) -> Self {
        Self {
            primary,
            t0_fallback_buffer: Arc::new(Mutex::new(VecDeque::new())),
            max_t0_buffer: DEFAULT_T0_BUFFER_CAP,
        }
    }

    pub fn record(
        &self,
        input: AuditRecordV2Input,
    ) -> Result<Option<AuditLogEntryV2>, (HitlErrorCode, String)> {
        let tier = input.risk_tier;
        match self.primary.write_entry(input.clone()) {
            Ok(entry) => Ok(Some(entry)),
            Err(err) => {
                if !matches!(tier, RiskTier::T0ReadOnly) || tier.audit_fail_closed() {
                    tracing::error!(
                        method = %input.method,
                        tier = tier.as_str(),
                        error = %err,
                        "HITL audit sink failed for non-T0 operation; failing closed (-32008)"
                    );
                    return Err((
                        HitlErrorCode::AuditSinkUnavailable,
                        format!("audit sink unavailable for {}: {err}", tier.as_str()),
                    ));
                }
                tracing::warn!(
                    method = %input.method,
                    error = %err,
                    "HITL audit sink unavailable for T0 read-only; buffering in memory"
                );
                let buffered = AuditLogEntryV2 {
                    schema_version: AGENT_RPC_V2_VERSION,
                    seq: 0,
                    timestamp_unix_ms: now_unix_ms(),
                    trace_id: input.trace_id,
                    request_id: input.request_id,
                    task_id: input.task_id,
                    peer_id: input.peer_id,
                    caller_kind: input.caller_kind,
                    action: input.action,
                    method: input.method,
                    risk_tier: tier,
                    canonical_args_sha256: input.canonical_args_sha256,
                    args_preview: sanitize_audit_text(&input.raw_preview, AUDIT_PREVIEW_MAX_CHARS),
                    decision: input.decision,
                    allowed: input.allowed,
                    error_code: input.error_code,
                    prev_hash: AUDIT_GENESIS_HASH.to_string(),
                    entry_hash: String::new(),
                };
                if let Ok(mut buf) = self.t0_fallback_buffer.lock() {
                    if buf.len() >= self.max_t0_buffer {
                        buf.pop_front();
                    }
                    buf.push_back(buffered);
                }
                Ok(None)
            }
        }
    }

    pub fn buffered_t0_entries(&self) -> Vec<AuditLogEntryV2> {
        self.t0_fallback_buffer
            .lock()
            .map(|b| b.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn tail_anchor(&self, trace_id: &str) -> Option<AuditChainAnchor> {
        self.primary.tail_anchor(trace_id)
    }

    pub fn verify_chain(&self) -> Result<ChainVerifyResult, String> {
        self.primary.verify_chain()
    }
}

#[derive(Debug, Clone)]
struct AuditRotationConfig {
    max_shard_bytes: u64,
    max_shards: usize,
    max_retention_days: u64,
}

impl Default for AuditRotationConfig {
    fn default() -> Self {
        Self {
            max_shard_bytes: AUDIT_MAX_SHARD_BYTES,
            max_shards: AUDIT_MAX_SHARDS,
            max_retention_days: AUDIT_MAX_RETENTION_DAYS,
        }
    }
}

struct AuditChainState {
    next_seq: u64,
    prev_hash: String,
    manifest: AuditManifest,
    initialized: bool,
}

impl Default for AuditChainState {
    fn default() -> Self {
        Self {
            next_seq: 1,
            prev_hash: AUDIT_GENESIS_HASH.to_string(),
            manifest: AuditManifest::default(),
            initialized: false,
        }
    }
}

fn evict_oldest_non_active_shard(
    shards: &mut Vec<AuditShardInfo>,
    active_name: &str,
) -> Option<AuditShardInfo> {
    let (idx, _) = shards
        .iter()
        .enumerate()
        .filter(|(_, s)| s.file_name != active_name)
        .min_by_key(|(_, s)| (s.last_seq, s.updated_at_unix_ms))?;
    Some(shards.remove(idx))
}

/// Append-only sharded JSONL audit logger with SHA-256 hash chain, `manifest.json`,
/// 4 MiB shard rotation, max 8 shards (≤32 MiB), and 30-day retention.
#[derive(Clone)]
pub struct AuditLogger {
    path: PathBuf,
    rotation: AuditRotationConfig,
    state: Arc<Mutex<AuditChainState>>,
}

impl AuditLogger {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            rotation: AuditRotationConfig::default(),
            state: Arc::new(Mutex::new(AuditChainState::default())),
        }
    }

    /// Construct an `AuditLogger` with custom rotation bounds (used by contract tests).
    pub fn new_with_limits(
        path: PathBuf,
        max_shard_bytes: u64,
        max_shards: usize,
        max_retention_days: u64,
    ) -> Self {
        Self {
            path,
            rotation: AuditRotationConfig {
                max_shard_bytes: max_shard_bytes.max(1),
                max_shards: max_shards.max(1),
                max_retention_days: max_retention_days.max(1),
            },
            state: Arc::new(Mutex::new(AuditChainState::default())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.dir().join(MANIFEST_FILE_NAME)
    }

    fn dir(&self) -> PathBuf {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn active_file_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("audit.jsonl")
            .to_string()
    }

    fn ensure_initialized(&self, st: &mut AuditChainState) {
        if st.initialized {
            return;
        }
        let active_name = self.active_file_name();
        let manifest_path = self.manifest_path();
        let mut manifest = if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
            serde_json::from_str::<AuditManifest>(&raw).unwrap_or_default()
        } else {
            AuditManifest {
                schema_version: AGENT_RPC_V2_VERSION,
                active_shard: active_name.clone(),
                ..Default::default()
            }
        };
        manifest.active_shard = active_name.clone();

        let mut next_seq = 1u64;
        let mut prev_hash = AUDIT_GENESIS_HASH.to_string();
        let mut recovered: Vec<AuditShardInfo> = Vec::new();
        for shard in manifest.shards.clone() {
            let path = self.dir().join(&shard.file_name);
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut count = 0u64;
            let mut first_seq = 0u64;
            let mut last_seq = 0u64;
            let mut first_hash = String::new();
            let mut last_hash = String::new();
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                if let Ok(entry) = serde_json::from_str::<AuditLogEntryV2>(line) {
                    if count == 0 {
                        first_seq = entry.seq;
                        first_hash = entry.entry_hash.clone();
                    }
                    last_seq = entry.seq;
                    last_hash = entry.entry_hash.clone();
                    count = count.saturating_add(1);
                    next_seq = next_seq.max(entry.seq.saturating_add(1));
                    prev_hash = entry.entry_hash.clone();
                }
            }
            if count > 0 {
                let meta = std::fs::metadata(&path).ok();
                let mtime_ms = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(shard.updated_at_unix_ms);
                recovered.push(AuditShardInfo {
                    file_name: shard.file_name,
                    size_bytes: meta.map(|m| m.len()).unwrap_or(shard.size_bytes),
                    entry_count: count,
                    first_seq,
                    last_seq,
                    first_hash,
                    last_hash,
                    created_at_unix_ms: shard.created_at_unix_ms,
                    updated_at_unix_ms: mtime_ms.max(shard.created_at_unix_ms),
                });
            }
        }
        if let Ok(raw) = std::fs::read_to_string(&self.path) {
            let mut count = 0u64;
            let mut first_seq = 0u64;
            let mut last_seq = 0u64;
            let mut first_hash = String::new();
            let mut last_hash = String::new();
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                if let Ok(entry) = serde_json::from_str::<AuditLogEntryV2>(line) {
                    if count == 0 {
                        first_seq = entry.seq;
                        first_hash = entry.entry_hash.clone();
                    }
                    last_seq = entry.seq;
                    last_hash = entry.entry_hash.clone();
                    count = count.saturating_add(1);
                    next_seq = next_seq.max(entry.seq.saturating_add(1));
                    prev_hash = entry.entry_hash.clone();
                }
            }
            if count > 0 {
                let meta = std::fs::metadata(&self.path).ok();
                let mtime_ms = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(now_unix_ms());
                let info = AuditShardInfo {
                    file_name: active_name.clone(),
                    size_bytes: meta.map(|m| m.len()).unwrap_or(0),
                    entry_count: count,
                    first_seq,
                    last_seq,
                    first_hash,
                    last_hash,
                    created_at_unix_ms: mtime_ms,
                    updated_at_unix_ms: mtime_ms,
                };
                if let Some(existing) = recovered.iter_mut().find(|s| s.file_name == active_name) {
                    *existing = info;
                } else {
                    recovered.push(info);
                }
            }
        }
        manifest.shards = recovered;
        if manifest.tail_seq == 0 || manifest.tail_hash == AUDIT_GENESIS_HASH {
            if let Some(last) = manifest.shards.last() {
                manifest.tail_seq = last.last_seq;
                manifest.tail_hash = last.last_hash.clone();
            }
        }
        st.next_seq = next_seq.max(manifest.tail_seq.saturating_add(1));
        st.prev_hash = prev_hash;
        if manifest.tail_seq > 0 {
            st.prev_hash = manifest.tail_hash.clone();
        }
        st.manifest = manifest;
        st.initialized = true;
    }

    fn persist_manifest(&self, manifest: &AuditManifest) -> Result<(), String> {
        let dir = self.dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("create audit dir {}: {e}", dir.display()))?;
        let manifest_path = self.manifest_path();
        let tmp_path = dir.join(format!("{MANIFEST_FILE_NAME}.tmp"));
        let json = serde_json::to_string_pretty(manifest)
            .map_err(|e| format!("serialize manifest: {e}"))?;
        std::fs::write(&tmp_path, json.as_bytes())
            .map_err(|e| format!("write temp manifest {}: {e}", tmp_path.display()))?;
        std::fs::rename(&tmp_path, &manifest_path).or_else(|_| {
            std::fs::write(&manifest_path, json.as_bytes())
                .map_err(|e| format!("write manifest {}: {e}", manifest_path.display()))
        })?;
        Ok(())
    }

    fn rotate_and_prune_locked(
        &self,
        st: &mut AuditChainState,
        incoming_bytes: u64,
        now_ms: u64,
    ) -> Result<Vec<PathBuf>, String> {
        let mut pruned_paths = Vec::new();
        let active_size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if active_size > 0
            && active_size.saturating_add(incoming_bytes) > self.rotation.max_shard_bytes
        {
            let active_name = self.active_file_name();
            let stem = self
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("audit");
            let ext = self
                .path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("jsonl");
            let rotated_name =
                format!("{stem}-{now_ms}-{:06}.{ext}", st.next_seq.saturating_sub(1));
            let rotated_path = self.dir().join(&rotated_name);
            let active_mtime_ms = std::fs::metadata(&self.path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(now_ms);
            std::fs::rename(&self.path, &rotated_path).map_err(|e| {
                format!(
                    "rotate audit shard {} -> {}: {e}",
                    self.path.display(),
                    rotated_path.display()
                )
            })?;
            if let Some(active_info) = st
                .manifest
                .shards
                .iter_mut()
                .find(|s| s.file_name == active_name)
            {
                active_info.file_name = rotated_name;
                active_info.size_bytes = active_size;
                active_info.updated_at_unix_ms =
                    active_mtime_ms.max(active_info.created_at_unix_ms);
            } else {
                // Active shard not yet described by the manifest: recover its bounds so
                // retention and verification can see the whole chain.
                let raw = std::fs::read_to_string(&rotated_path).unwrap_or_default();
                let mut count = 0u64;
                let mut first_seq = 0u64;
                let mut last_seq = 0u64;
                let mut first_hash = String::new();
                let mut last_hash = String::new();
                for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                    if let Ok(entry) = serde_json::from_str::<AuditLogEntryV2>(line) {
                        if count == 0 {
                            first_seq = entry.seq;
                            first_hash = entry.entry_hash.clone();
                        }
                        last_seq = entry.seq;
                        last_hash = entry.entry_hash.clone();
                        count += 1;
                    }
                }
                st.manifest.shards.push(AuditShardInfo {
                    file_name: rotated_name,
                    size_bytes: active_size,
                    entry_count: count,
                    first_seq,
                    last_seq,
                    first_hash,
                    last_hash,
                    created_at_unix_ms: active_mtime_ms,
                    updated_at_unix_ms: active_mtime_ms,
                });
            }
        }

        // Prune expired shards (> max_retention_days), preserving the newest shard as a chain
        // anchor if all rotated shards are expired; then enforce the max_shards cap below.
        let cutoff_ms =
            now_ms.saturating_sub(self.rotation.max_retention_days.saturating_mul(MS_PER_DAY));
        let active_name = self.active_file_name();
        let mut kept = Vec::with_capacity(st.manifest.shards.len());
        {
            let mut drained = st.manifest.shards.drain(..).peekable();
            while let Some(shard) = drained.next() {
                let has_newer = drained.peek().is_some();
                if shard.file_name != active_name
                    && shard.updated_at_unix_ms > 0
                    && shard.updated_at_unix_ms < cutoff_ms
                    && (has_newer || !kept.is_empty())
                {
                    pruned_paths.push(self.dir().join(&shard.file_name));
                } else {
                    kept.push(shard);
                }
            }
        }
        while kept.len() > self.rotation.max_shards {
            if let Some(removed) = evict_oldest_non_active_shard(&mut kept, &active_name) {
                pruned_paths.push(self.dir().join(&removed.file_name));
            } else {
                break;
            }
        }
        st.manifest.shards = kept;
        Ok(pruned_paths)
    }

    /// Persist a sanitized, hash-chained `AuditLogEntryV2` with rotation and manifest update.
    pub fn record_v2(&self, input: AuditRecordV2Input) -> Result<AuditLogEntryV2, String> {
        let now_ms = now_unix_ms();
        let preview = sanitize_audit_text(&input.raw_preview, AUDIT_PREVIEW_MAX_CHARS);
        let mut st = self
            .state
            .lock()
            .map_err(|_| "audit logger state lock poisoned".to_string())?;
        self.ensure_initialized(&mut st);

        let seq = st.next_seq;
        let prev_hash = st.prev_hash.clone();
        let manifest_before = st.manifest.clone();
        let next_seq_before = st.next_seq;
        let prev_hash_before = st.prev_hash.clone();
        let mut entry = AuditLogEntryV2 {
            schema_version: AGENT_RPC_V2_VERSION,
            seq,
            timestamp_unix_ms: now_ms,
            trace_id: sanitize_audit_text(&input.trace_id, 128),
            request_id: sanitize_audit_text(&input.request_id, 128),
            task_id: input.task_id.map(|t| sanitize_audit_text(&t, 128)),
            peer_id: sanitize_audit_text(&input.peer_id, 128),
            caller_kind: input.caller_kind,
            action: sanitize_audit_text(&input.action, 96),
            method: sanitize_audit_text(&input.method, 128),
            risk_tier: input.risk_tier,
            canonical_args_sha256: input.canonical_args_sha256,
            args_preview: preview,
            decision: sanitize_audit_text(&input.decision, 64),
            allowed: input.allowed,
            error_code: input.error_code,
            prev_hash: prev_hash.clone(),
            entry_hash: String::new(),
        };
        entry.entry_hash = compute_audit_entry_hash(&prev_hash, &entry);
        let line =
            serde_json::to_string(&entry).map_err(|e| format!("serialize audit entry v2: {e}"))?;
        let line_bytes = line.len() as u64 + 1;

        let dir = self.dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("create audit dir {}: {e}", dir.display()))?;
        // Snapshot the active shard before rotation so any later failure (append, pruning, or
        // manifest persistence) can restore both the filesystem and in-memory chain state.
        let pre_rotation_files: Vec<(PathBuf, Vec<u8>)> = {
            let mut snapshot = Vec::new();
            if self.path.exists() {
                if let Ok(bytes) = std::fs::read(&self.path) {
                    snapshot.push((self.path.clone(), bytes));
                }
            }
            snapshot
        };
        let pruned_paths = self.rotate_and_prune_locked(&mut st, line_bytes, now_ms)?;
        let restore_rotation = |st: &mut AuditChainState| {
            for (path, bytes) in &pre_rotation_files {
                let _ = std::fs::write(path, bytes);
            }
            // Remove any rotated shard created by this failed attempt. We scan the directory
            // because an in-place manifest rename leaves the shard count unchanged.
            let known_before: std::collections::HashSet<&str> = manifest_before
                .shards
                .iter()
                .map(|s| s.file_name.as_str())
                .collect();
            if let Ok(entries) = std::fs::read_dir(self.dir()) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name == MANIFEST_FILE_NAME
                        || name.ends_with(".tmp")
                        || name == self.active_file_name()
                        || known_before.contains(name.as_str())
                    {
                        continue;
                    }
                    if name.ends_with(".jsonl") {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
            st.manifest = manifest_before.clone();
            st.next_seq = next_seq_before;
            st.prev_hash = prev_hash_before.clone();
            let _ = self.persist_manifest(&st.manifest);
        };

        let mut f = match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            Ok(f) => f,
            Err(e) => {
                restore_rotation(&mut st);
                return Err(format!("open audit log {}: {e}", self.path.display()));
            }
        };
        if let Err(e) = writeln!(f, "{line}").and_then(|_| f.flush()) {
            drop(f);
            restore_rotation(&mut st);
            return Err(format!("append audit log {}: {e}", self.path.display()));
        }
        drop(f);

        let active_name = self.active_file_name();
        let active_size = std::fs::metadata(&self.path)
            .map(|m| m.len())
            .unwrap_or(line_bytes);
        if let Some(info) = st
            .manifest
            .shards
            .iter_mut()
            .find(|s| s.file_name == active_name)
        {
            info.size_bytes = active_size;
            info.entry_count = info.entry_count.saturating_add(1);
            info.last_seq = entry.seq;
            info.last_hash = entry.entry_hash.clone();
            info.updated_at_unix_ms = now_ms;
        } else {
            st.manifest.shards.push(AuditShardInfo {
                file_name: active_name.clone(),
                size_bytes: active_size,
                entry_count: 1,
                first_seq: entry.seq,
                last_seq: entry.seq,
                first_hash: entry.entry_hash.clone(),
                last_hash: entry.entry_hash.clone(),
                created_at_unix_ms: now_ms,
                updated_at_unix_ms: now_ms,
            });
        }

        // Enforce shard cap after pushing the active shard; defer unlinking until manifest commits.
        let mut cap_pruned_paths = Vec::new();
        while st.manifest.shards.len() > self.rotation.max_shards {
            if let Some(removed) =
                evict_oldest_non_active_shard(&mut st.manifest.shards, &active_name)
            {
                cap_pruned_paths.push(self.dir().join(&removed.file_name));
            } else {
                break;
            }
        }

        st.manifest.active_shard = active_name;
        st.manifest.tail_seq = entry.seq;
        st.manifest.tail_hash = entry.entry_hash.clone();
        st.manifest.updated_at_unix_ms = now_ms;
        if let Err(e) = self.persist_manifest(&st.manifest) {
            // Roll back the appended line and in-memory state when manifest persistence fails.
            restore_rotation(&mut st);
            return Err(e);
        }
        // Delete pruned shards only after the new manifest has been durably persisted.
        for p in pruned_paths.into_iter().chain(cap_pruned_paths) {
            let _ = std::fs::remove_file(p);
        }

        st.next_seq = seq.saturating_add(1);
        st.prev_hash = entry.entry_hash.clone();
        Ok(entry)
    }

    /// Legacy best-effort structured audit entry API (now persisted as sanitized v2 hash chain).
    pub fn record(&self, peer_id: &str, action: &str, detail: impl Into<String>, allowed: bool) {
        let raw_detail = detail.into();
        let digest = sha256_hex(raw_detail.as_bytes());
        let _ = self.record_v2(AuditRecordV2Input {
            trace_id: String::new(),
            request_id: String::new(),
            task_id: None,
            peer_id: peer_id.to_string(),
            caller_kind: if peer_id == "local" {
                CallerKind::LocalUser
            } else {
                CallerKind::RemotePeer
            },
            action: action.to_string(),
            method: action.to_string(),
            risk_tier: RiskTier::T0ReadOnly,
            canonical_args_sha256: digest,
            raw_preview: raw_detail,
            decision: if allowed {
                "allowed".to_string()
            } else {
                "denied".to_string()
            },
            allowed,
            error_code: None,
        });
    }

    pub fn read_manifest(&self) -> Option<AuditManifest> {
        let raw = std::fs::read_to_string(self.manifest_path()).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn read_recent(&self, limit: usize) -> Vec<AuditLogEntry> {
        let cap = limit.clamp(1, 500);
        let mut entries: Vec<AuditLogEntry> = Vec::new();
        let mut shard_files: Vec<String> = Vec::new();
        if let Some(manifest) = self.read_manifest() {
            shard_files.extend(manifest.shards.iter().map(|s| s.file_name.clone()));
            if !shard_files.iter().any(|f| f == &manifest.active_shard) {
                shard_files.push(manifest.active_shard);
            }
        } else {
            shard_files.push(self.active_file_name());
        }
        for file_name in shard_files.into_iter().rev() {
            let path = self.dir().join(&file_name);
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            for line in raw.lines().rev() {
                if line.trim().is_empty() {
                    continue;
                }
                let parsed = if let Ok(v2) = serde_json::from_str::<AuditLogEntryV2>(line) {
                    Some(AuditLogEntry {
                        timestamp_unix_ms: v2.timestamp_unix_ms,
                        peer_id: v2.peer_id,
                        action: v2.action,
                        detail: v2.args_preview,
                        allowed: v2.allowed,
                    })
                } else {
                    serde_json::from_str::<AuditLogEntry>(line).ok()
                };
                if let Some(entry) = parsed {
                    entries.push(entry);
                    if entries.len() >= cap {
                        return entries;
                    }
                }
            }
        }
        entries
    }

    /// Read all retained v2 entries in chronological order across manifest shards.
    pub fn read_all_v2(&self) -> Result<(Vec<AuditLogEntryV2>, Option<String>), String> {
        let dir = self.dir();
        let mut entries = Vec::new();
        let mut start_prev_hash: Option<String> = None;

        if let Some(manifest) = self.read_manifest() {
            let mut shard_files: Vec<String> = manifest
                .shards
                .iter()
                .map(|s| s.file_name.clone())
                .collect();
            // The active shard may have received entries after the last manifest write or may
            // predate the first rotation; always include it even when not yet listed.
            if !shard_files.iter().any(|f| f == &manifest.active_shard) {
                shard_files.push(manifest.active_shard.clone());
            }
            for file_name in shard_files {
                let p = dir.join(&file_name);
                let raw = std::fs::read_to_string(&p)
                    .map_err(|e| format!("read audit shard {}: {e}", p.display()))?;
                for (line_no, line) in raw.lines().enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let e = serde_json::from_str::<AuditLogEntryV2>(line).map_err(|e| {
                        format!(
                            "invalid audit JSON in {} line {}: {e}",
                            p.display(),
                            line_no + 1
                        )
                    })?;
                    if start_prev_hash.is_none() {
                        start_prev_hash = Some(e.prev_hash.clone());
                    }
                    entries.push(e);
                }
            }
            return Ok((entries, start_prev_hash));
        }

        if let Ok(raw) = std::fs::read_to_string(&self.path) {
            for (line_no, line) in raw.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let e = serde_json::from_str::<AuditLogEntryV2>(line).map_err(|e| {
                    format!(
                        "invalid audit JSON in {} line {}: {e}",
                        self.path.display(),
                        line_no + 1
                    )
                })?;
                if start_prev_hash.is_none() {
                    start_prev_hash = Some(e.prev_hash.clone());
                }
                entries.push(e);
            }
        }
        Ok((entries, start_prev_hash))
    }

    /// Verify integrity of the persisted audit hash chain across all retained shards.
    pub fn verify_chain(&self) -> Result<ChainVerifyResult, String> {
        let invalid =
            |checked: usize, tail_seq: u64, tail_hash: String, error: String| ChainVerifyResult {
                valid: false,
                checked_entries: checked,
                tail_seq,
                tail_hash,
                error: Some(error),
            };
        let manifest = self.read_manifest();
        let (entries, start_prev_hash) = match self.read_all_v2() {
            Ok(v) => v,
            Err(e) => return Ok(invalid(0, 0, AUDIT_GENESIS_HASH.to_string(), e)),
        };
        // If no rotated shards were pruned (first entry seq == 1), anchor strictly to genesis hash.
        let anchor = match entries.first() {
            Some(first) if first.seq == 1 => None,
            _ => start_prev_hash.as_deref(),
        };
        let result = verify_audit_chain(&entries, anchor);
        if !result.valid {
            return Ok(result);
        }

        // Enforce contiguous sequence numbers across all retained shards.
        if let Some(prev) = entries
            .windows(2)
            .find(|w| w[1].seq != w[0].seq.saturating_add(1))
        {
            return Ok(invalid(
                result.checked_entries,
                result.tail_seq,
                result.tail_hash,
                format!(
                    "non-contiguous audit seq: {} followed by {}",
                    prev[0].seq, prev[1].seq
                ),
            ));
        }

        if let Some(manifest) = manifest {
            for shard in &manifest.shards {
                let path = self.dir().join(&shard.file_name);
                let raw = match std::fs::read_to_string(&path) {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(invalid(
                            result.checked_entries,
                            result.tail_seq,
                            result.tail_hash,
                            format!("missing audit shard {}: {e}", shard.file_name),
                        ))
                    }
                };
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let shard_entries: Vec<AuditLogEntryV2> = match raw
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(serde_json::from_str::<AuditLogEntryV2>)
                    .collect::<Result<_, _>>()
                {
                    Ok(v) => v,
                    Err(e) => {
                        return Ok(invalid(
                            result.checked_entries,
                            result.tail_seq,
                            result.tail_hash,
                            format!("invalid audit JSON in {}: {e}", shard.file_name),
                        ))
                    }
                };
                if shard_entries.is_empty() {
                    return Ok(invalid(
                        result.checked_entries,
                        result.tail_seq,
                        result.tail_hash,
                        format!("manifest shard {} is empty", shard.file_name),
                    ));
                }
                let first = &shard_entries[0];
                let last = &shard_entries[shard_entries.len() - 1];
                let metadata_ok = size == shard.size_bytes
                    && shard_entries.len() as u64 == shard.entry_count
                    && first.seq == shard.first_seq
                    && last.seq == shard.last_seq
                    && first.entry_hash == shard.first_hash
                    && last.entry_hash == shard.last_hash;
                if !metadata_ok {
                    return Ok(invalid(
                        result.checked_entries,
                        result.tail_seq,
                        result.tail_hash,
                        format!("manifest metadata mismatch for shard {}", shard.file_name),
                    ));
                }
            }
            if manifest.tail_seq != result.tail_seq || manifest.tail_hash != result.tail_hash {
                return Ok(invalid(
                    result.checked_entries,
                    result.tail_seq,
                    result.tail_hash,
                    "manifest tail hash mismatch".to_string(),
                ));
            }
        }
        Ok(result)
    }

    /// Return minimal cross-peer audit anchor (`trace_id` + chain tail hash only).
    pub fn tail_anchor(&self, trace_id: &str) -> Option<AuditChainAnchor> {
        let manifest = self.read_manifest()?;
        Some(AuditChainAnchor {
            trace_id: trace_id.to_string(),
            shard_name: manifest.active_shard,
            tail_seq: manifest.tail_seq,
            tail_hash: manifest.tail_hash,
            updated_at_unix_ms: manifest.updated_at_unix_ms,
        })
    }
}

impl AuditSink for AuditLogger {
    fn write_entry(&self, input: AuditRecordV2Input) -> Result<AuditLogEntryV2, String> {
        self.record_v2(input)
    }

    fn tail_anchor(&self, trace_id: &str) -> Option<AuditChainAnchor> {
        AuditLogger::tail_anchor(self, trace_id)
    }

    fn verify_chain(&self) -> Result<ChainVerifyResult, String> {
        AuditLogger::verify_chain(self)
    }
}

pub fn read_recent_audit_entries(path: &Path, limit: usize) -> Vec<AuditLogEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let cap = limit.clamp(1, 500);
    let mut entries: Vec<AuditLogEntry> = raw
        .lines()
        .filter_map(|line| {
            if let Ok(v2) = serde_json::from_str::<AuditLogEntryV2>(line) {
                Some(AuditLogEntry {
                    timestamp_unix_ms: v2.timestamp_unix_ms,
                    peer_id: v2.peer_id,
                    action: v2.action,
                    detail: v2.args_preview,
                    allowed: v2.allowed,
                })
            } else {
                serde_json::from_str::<AuditLogEntry>(line).ok()
            }
        })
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
        self.redeem_at(
            code,
            peer_id,
            session_ttl,
            crate::app_config::now_unix_secs(),
        )
        .map(|(view_only, _)| view_only)
    }

    /// Redeem a one-time assist code using an explicit clock (seconds since Unix epoch). Returns
    /// `(view_only, expires_at_unix)` so callers can persist the same TTL into the peer ACL.
    pub fn redeem_at(
        &self,
        code: &str,
        peer_id: &str,
        session_ttl: Duration,
        now_unix: u64,
    ) -> Result<(bool, u64), String> {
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
        Ok((view_only, now_unix.saturating_add(session_ttl.as_secs())))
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

    fn audit_test_input(idx: u64, action: &str, preview: &str) -> AuditRecordV2Input {
        AuditRecordV2Input {
            trace_id: format!("trace-{idx}"),
            request_id: format!("req-{idx}"),
            task_id: Some(format!("task-{idx}")),
            peer_id: "peer-a".to_string(),
            caller_kind: CallerKind::LocalUser,
            action: action.to_string(),
            method: "workspace.write_file".to_string(),
            risk_tier: RiskTier::T1UiWrite,
            canonical_args_sha256: canonical_args_sha256("{\"path\":\"notes.md\"}"),
            raw_preview: preview.to_string(),
            decision: "allowed".to_string(),
            allowed: true,
            error_code: None,
        }
    }

    fn unique_audit_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aether-audit-{label}-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create audit test dir");
        dir
    }

    #[test]
    fn audit_v2_hash_chain_manifest_rotation_and_tamper_detection() {
        let dir = unique_audit_dir("chain");
        let path = dir.join("audit.jsonl");
        // Rotate roughly every ~2 entries so the shard cap and rotation path are exercised.
        let logger = AuditLogger::new_with_limits(path.clone(), 900, 3, 30);
        for idx in 1..=7u64 {
            let entry = logger
                .record_v2(audit_test_input(idx, &format!("act-{idx}"), "preview"))
                .expect("record v2");
            assert_eq!(entry.seq, idx);
        }
        let manifest = logger.read_manifest().expect("manifest.json persisted");
        assert_eq!(manifest.tail_seq, 7);
        assert!(manifest.shards.len() <= 3, "shard cap enforced");
        let verified = logger.verify_chain().expect("verify chain runs");
        assert!(verified.valid, "fresh chain must verify: {verified:?}");
        let (retained, _) = logger.read_all_v2().expect("read retained entries");
        assert_eq!(verified.checked_entries, retained.len());
        assert!(retained.len() < 7, "oldest shards should be pruned by cap");
        assert_eq!(manifest.tail_hash, verified.tail_hash);
        assert_eq!(
            logger.tail_anchor("trace-7").unwrap().tail_hash,
            verified.tail_hash
        );

        // Tamper with a persisted field in the active shard without recomputing the hash.
        let raw = std::fs::read_to_string(&path).expect("read active shard");
        assert!(raw.contains("\"decision\":\"allowed\""));
        let tampered = raw.replacen("\"decision\":\"allowed\"", "\"decision\":\"tampered\"", 1);
        std::fs::write(&path, tampered).expect("write tampered shard");
        let verified = logger.verify_chain().expect("verify chain runs");
        assert!(!verified.valid, "tampered chain must not verify");
        assert!(verified.error.is_some());

        // Direct entry-level verification also rejects a modified entry.
        let entry = logger
            .record_v2(audit_test_input(99, "post-tamper", "preview"))
            .expect("append after tamper");
        assert!(!verify_audit_chain(&[entry], None).valid);

        // A broken manifest tail hash must also fail verification.
        let dir2 = unique_audit_dir("manifest");
        let path2 = dir2.join("audit.jsonl");
        let logger2 = AuditLogger::new(path2.clone());
        logger2
            .record_v2(audit_test_input(1, "one", "preview"))
            .expect("record one");
        assert!(logger2.verify_chain().unwrap().valid);
        let manifest_path = logger2.manifest_path();
        let mut manifest = logger2.read_manifest().expect("manifest");
        manifest.tail_hash = "f".repeat(64);
        std::fs::write(
            &manifest_path,
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");
        assert!(!logger2.verify_chain().unwrap().valid);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn audit_sanitization_redacts_secrets_strips_control_chars_and_bounds_preview() {
        // Build sensitive markers at runtime so static secret scanners never flag test source.
        let begin_pk = concat!("-----BEGIN ", "PRIVATE KEY-----");
        let end_pk = concat!("-----END ", "PRIVATE KEY-----");
        let github_token = concat!("ghp_", "abcdefghijklmnopqrstuvwxyz0123");
        let raw = format!(
            "Authorization: Bearer sk-abcdef1234567890abcdef\r\n\
             \x1b[31m{{\"token\":\"supersecret-value\",\"password\":\"hunter2\",\"path\":\"notes.md\"}}\x1b[0m\n\
             {begin_pk}\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\n{end_pk}\n{github_token}"
        );
        let raw = raw.as_str();
        let cleaned = sanitize_audit_text(raw, AUDIT_PREVIEW_MAX_CHARS);
        assert!(!cleaned.contains('\n') && !cleaned.contains('\r'));
        assert!(!cleaned.contains('\x1b'));
        assert!(!cleaned.contains("supersecret-value"));
        assert!(!cleaned.contains("hunter2"));
        assert!(!cleaned.contains("sk-abcdef1234567890abcdef"));
        assert!(!cleaned.contains("MIIEvQIBADANBgkqhkiG9w0BAQEFAASC"));
        assert!(!cleaned.contains(github_token));
        assert!(cleaned.contains("notes.md"));
        assert!(cleaned.chars().count() <= AUDIT_PREVIEW_MAX_CHARS);
        let long = sanitize_audit_text(&"x".repeat(2048), AUDIT_PREVIEW_MAX_CHARS);
        assert_eq!(long.chars().count(), AUDIT_PREVIEW_MAX_CHARS);

        // Persisted entries must never contain plaintext secret arguments.
        let dir = unique_audit_dir("redact");
        let path = dir.join("audit.jsonl");
        let logger = AuditLogger::new(path.clone());
        let mut input = audit_test_input(
            1,
            "secret_attempt",
            "Authorization: Bearer abcdef1234567890",
        );
        input.raw_preview = raw.to_string();
        logger.record_v2(input).expect("record sanitized entry");
        let persisted = std::fs::read_to_string(&path).expect("read persisted shard");
        assert!(!persisted.contains("supersecret-value"));
        assert!(!persisted.contains("hunter2"));
        assert!(!persisted.contains("MIIEvQIBADANBgkqhkiG9w0BAQEFAASC"));
        let entries = logger.read_all_v2().expect("read v2").0;
        assert_eq!(entries.len(), 1);
        assert!(entries[0].canonical_args_sha256.len() == 64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_readers_accept_legacy_v1_lines_mixed_with_v2_hash_chain() {
        let dir = unique_audit_dir("compat");
        let path = dir.join("audit.jsonl");
        let legacy = serde_json::json!({
            "timestamp_unix_ms": 1700000000000u64,
            "peer_id": "peer-legacy",
            "action": "exec",
            "detail": "uname -a",
            "allowed": true
        });
        std::fs::write(&path, format!("{legacy}\n")).expect("write legacy line");
        let logger = AuditLogger::new(path.clone());
        logger
            .record_v2(audit_test_input(1, "rpc_t0", "preview"))
            .expect("append v2 after legacy");
        let recent = logger.read_recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].action, "rpc_t0");
        assert_eq!(recent[1].action, "exec");
        assert_eq!(recent[1].detail, "uname -a");
        let recent2 = read_recent_audit_entries(&path, 10);
        assert_eq!(recent2.len(), 2);
        assert_eq!(recent2[0].action, "rpc_t0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_expired_pruning_keeps_newest_anchor_and_manifest_failure_rolls_back() {
        let dir = unique_audit_dir("prune-anchor");
        let path = dir.join("audit.jsonl");
        let logger = AuditLogger::new_with_limits(path.clone(), 4096, 8, 30);
        let old_ms = now_unix_ms().saturating_sub(45 * MS_PER_DAY);
        let mut st = AuditChainState {
            initialized: true,
            next_seq: 4,
            prev_hash: "a".repeat(64),
            manifest: AuditManifest {
                schema_version: AGENT_RPC_V2_VERSION,
                active_shard: "audit.jsonl".to_string(),
                shards: vec![
                    AuditShardInfo {
                        file_name: "audit-old-1.jsonl".to_string(),
                        size_bytes: 10,
                        entry_count: 1,
                        first_seq: 1,
                        last_seq: 1,
                        first_hash: "1".repeat(64),
                        last_hash: "1".repeat(64),
                        created_at_unix_ms: old_ms - 3000,
                        updated_at_unix_ms: old_ms - 3000,
                    },
                    AuditShardInfo {
                        file_name: "audit-old-2.jsonl".to_string(),
                        size_bytes: 10,
                        entry_count: 1,
                        first_seq: 2,
                        last_seq: 2,
                        first_hash: "2".repeat(64),
                        last_hash: "2".repeat(64),
                        created_at_unix_ms: old_ms - 2000,
                        updated_at_unix_ms: old_ms - 2000,
                    },
                    AuditShardInfo {
                        file_name: "audit-old-3.jsonl".to_string(),
                        size_bytes: 10,
                        entry_count: 1,
                        first_seq: 3,
                        last_seq: 3,
                        first_hash: "3".repeat(64),
                        last_hash: "3".repeat(64),
                        created_at_unix_ms: old_ms - 1000,
                        updated_at_unix_ms: old_ms - 1000,
                    },
                ],
                tail_seq: 3,
                tail_hash: "3".repeat(64),
                updated_at_unix_ms: old_ms - 1000,
            },
        };
        let pruned = logger
            .rotate_and_prune_locked(&mut st, 100, now_unix_ms())
            .expect("prune succeeds");
        assert_eq!(pruned.len(), 2, "two older expired shards must be pruned");
        assert_eq!(st.manifest.shards.len(), 1, "newest shard kept as anchor");
        assert_eq!(st.manifest.shards[0].file_name, "audit-old-3.jsonl");

        // Verify rollback restores active shard bytes and manifest state on persist failure.
        let dir2 = unique_audit_dir("rollback");
        let path2 = dir2.join("audit.jsonl");
        let logger2 = AuditLogger::new_with_limits(path2.clone(), 100, 4, 30);
        logger2
            .record_v2(audit_test_input(1, "before-fail", "preview"))
            .expect("seed entry");
        let before_bytes = std::fs::read(&path2).expect("read seeded active shard");
        let before_manifest = logger2.read_manifest().expect("manifest before");
        // Replace manifest.json with a directory so persist_manifest fails cleanly.
        let manifest_path = logger2.manifest_path();
        std::fs::remove_file(&manifest_path).expect("remove manifest file");
        std::fs::create_dir(&manifest_path).expect("create blocking manifest dir");
        assert!(logger2
            .record_v2(audit_test_input(2, "must-rollback", "preview"))
            .is_err());
        let after_bytes = std::fs::read(&path2).expect("read active shard after rollback");
        assert_eq!(after_bytes, before_bytes, "active shard must be restored");
        let st2 = logger2.state.lock().unwrap();
        assert_eq!(st2.next_seq, 2);
        assert_eq!(st2.manifest.tail_hash, before_manifest.tail_hash);
        drop(st2);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn audit_open_failure_rolls_back_and_max_shards_evicts_oldest_first() {
        // 1. Direct OpenOptions::open() failure: replacing active shard path with a directory
        // fails open() cross-platform (EISDIR on Unix, AccessDenied on Windows) and must roll back.
        let dir_open = unique_audit_dir("open-fail");
        let path_open = dir_open.join("audit.jsonl");
        std::fs::create_dir(&path_open).expect("create dir at audit file path");
        let logger_open = AuditLogger::new_with_limits(path_open, 1_048_576, 4, 30);
        let seed_hash = "b".repeat(64);
        {
            let mut st = logger_open.state.lock().unwrap();
            st.initialized = true;
            st.next_seq = 5;
            st.prev_hash = seed_hash.clone();
            st.manifest.tail_seq = 4;
            st.manifest.tail_hash = seed_hash.clone();
        }
        let err = logger_open
            .record_v2(audit_test_input(5, "open-must-fail", "preview"))
            .expect_err("open() on directory must fail");
        assert!(
            err.contains("open audit log"),
            "expected open() failure error, got: {err}"
        );
        {
            let st = logger_open.state.lock().unwrap();
            assert_eq!(st.next_seq, 5, "next_seq must roll back on open() failure");
            assert_eq!(st.prev_hash, seed_hash, "prev_hash must roll back");
            assert_eq!(st.manifest.tail_seq, 4, "manifest tail_seq must roll back");
            assert_eq!(st.manifest.tail_hash, seed_hash);
        }
        let _ = std::fs::remove_dir_all(&dir_open);

        // 2. max_shards eviction order: even when manifest.shards is out of order,
        // the shard with lowest (last_seq, updated_at_unix_ms) is evicted first, never active.
        let dir_cap = unique_audit_dir("max-shards-order");
        let path_cap = dir_cap.join("audit.jsonl");
        let logger_cap = AuditLogger::new_with_limits(path_cap, 4096, 2, 30);
        let now_ms = now_unix_ms();
        let make_shard = |name: &str, seq: u64, ts: u64| AuditShardInfo {
            file_name: name.to_string(),
            size_bytes: 10,
            entry_count: 1,
            first_seq: seq,
            last_seq: seq,
            first_hash: "1".repeat(64),
            last_hash: "1".repeat(64),
            created_at_unix_ms: ts,
            updated_at_unix_ms: ts,
        };
        let mut st = AuditChainState {
            initialized: true,
            next_seq: 5,
            prev_hash: "c".repeat(64),
            manifest: AuditManifest {
                schema_version: AGENT_RPC_V2_VERSION,
                active_shard: "audit.jsonl".to_string(),
                // Intentionally place newest rotated shard BEFORE older shards and active first.
                shards: vec![
                    make_shard("audit.jsonl", 4, now_ms),
                    make_shard("shard-newest.jsonl", 3, now_ms - 100),
                    make_shard("shard-oldest.jsonl", 1, now_ms - 300),
                    make_shard("shard-middle.jsonl", 2, now_ms - 200),
                ],
                tail_seq: 4,
                tail_hash: "c".repeat(64),
                updated_at_unix_ms: now_ms,
            },
        };
        let pruned = logger_cap
            .rotate_and_prune_locked(&mut st, 64, now_ms)
            .expect("cap prune succeeds");
        let pruned_names: Vec<String> = pruned
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(String::from))
            .collect();
        assert_eq!(
            pruned_names,
            vec!["shard-oldest.jsonl", "shard-middle.jsonl"],
            "oldest shards must be evicted before newer shards"
        );
        let remaining_names: Vec<&str> = st
            .manifest
            .shards
            .iter()
            .map(|s| s.file_name.as_str())
            .collect();
        assert_eq!(remaining_names, vec!["audit.jsonl", "shard-newest.jsonl"]);
        let _ = std::fs::remove_dir_all(&dir_cap);
    }

    #[test]
    fn audit_logger_writes_and_reads_newest_first() {
        let dir = std::env::temp_dir().join(format!(
            "aether-audit-test-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create audit test dir");
        let path = dir.join("audit.jsonl");
        let logger = AuditLogger::new(path.clone());
        logger.record("peer-1", "exec", "uname -a", true);
        logger.record("peer-2", "privacy", "SolidBlack", true);
        let recent = logger.read_recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].action, "privacy");
        assert_eq!(recent[1].action, "exec");
        let _ = std::fs::remove_dir_all(&dir);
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
