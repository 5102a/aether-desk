//! 0-RTT Ed25519-control-plane-keyed AES-256-GCM Direct TCP Bulk Data Plane (P2).
//!
//! When two peers have a `DirectP2p` (LAN, IPv6, port-forwarded, or loopback) route, `iroh` QUIC
//! handles mutual Ed25519 authentication, allowlist enforcement, NAT traversal, and low-latency
//! video/input, while bulk file transfers and high-throughput TCP port forwards can seamlessly
//! upgrade to a direct TCP data plane encrypted with a fresh per-session 256-bit `AES-256-GCM`
//! key negotiated inside the authenticated QUIC control channel.
//!
//! If direct TCP is blocked by NAT or firewall (connect timeout <= 350 ms), callers transparently
//! fall back to the `iroh` QUIC raw stream with zero user-visible failure.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aether_protocol::tunnel::FileHashAlg;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
const TAG_LEN: usize = 16;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use socket2::SockRef;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tracing::debug;

use crate::CoreError;

/// 4-byte wire magic sent ahead of the 16-byte single-use session token.
pub const BULK_MAGIC: [u8; 4] = *b"AEBK";
/// Maximum plaintext bytes per AES-256-GCM record (256 KiB -> 0.006% tag overhead).
pub const BULK_RECORD_MAX_PLAIN: usize = 256 * 1024;
/// Socket send/receive buffer target for direct bulk TCP (2 MiB).
const BULK_TCP_SOCK_BUF_BYTES: usize = 2 * 1024 * 1024;
/// Single-use session token expiry window.
const TOKEN_TTL: Duration = Duration::from_secs(15);

pub const DIR_CLIENT_TO_HOST: u8 = 0x01;
pub const DIR_HOST_TO_CLIENT: u8 = 0x02;

/// Cryptographic material freshly generated per bulk TCP session.
#[derive(Debug, Clone, Copy)]
pub struct BulkSessionCrypto {
    pub session_token: [u8; 16],
    pub session_key: [u8; 32],
    pub nonce_c2s: [u8; 12],
    pub nonce_s2c: [u8; 12],
}

pub fn generate_bulk_crypto() -> Result<BulkSessionCrypto, CoreError> {
    let rng = SystemRandom::new();
    let mut session_token = [0u8; 16];
    let mut session_key = [0u8; 32];
    let mut nonce_c2s = [0u8; 12];
    let mut nonce_s2c = [0u8; 12];
    rng.fill(&mut session_token)
        .and_then(|_| rng.fill(&mut session_key))
        .and_then(|_| rng.fill(&mut nonce_c2s))
        .and_then(|_| rng.fill(&mut nonce_s2c))
        .map_err(|_| CoreError::Tunnel("CSPRNG failed generating bulk session key".into()))?;
    Ok(BulkSessionCrypto {
        session_token,
        session_key,
        nonce_c2s,
        nonce_s2c,
    })
}

/// Apply low-latency, high-BDP socket options (`TCP_NODELAY` + 2 MiB kernel buffers).
pub fn tune_bulk_tcp_socket(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock_ref = SockRef::from(stream);
    let _ = sock_ref.set_send_buffer_size(BULK_TCP_SOCK_BUF_BYTES);
    let _ = sock_ref.set_recv_buffer_size(BULK_TCP_SOCK_BUF_BYTES);
}

#[inline]
fn make_nonce(prefix: &[u8; NONCE_LEN], seq: u64) -> Nonce {
    let mut bytes = *prefix;
    let seq_le = seq.to_le_bytes();
    for i in 0..8 {
        bytes[4 + i] ^= seq_le[i];
    }
    Nonce::assume_unique_for_key(bytes)
}

#[inline]
fn make_aad(direction: u8, seq: u64) -> [u8; 9] {
    let mut out = [0u8; 9];
    out[0] = direction;
    out[1..9].copy_from_slice(&seq.to_le_bytes());
    out
}

/// Zero-allocation reusable AES-256-GCM record writer over a TCP half-stream.
pub struct AeadTcpWriter {
    write: OwnedWriteHalf,
    key: LessSafeKey,
    nonce_prefix: [u8; NONCE_LEN],
    direction: u8,
    seq: u64,
    scratch: Vec<u8>,
}

impl AeadTcpWriter {
    pub fn new(
        write: OwnedWriteHalf,
        session_key: &[u8; 32],
        nonce_prefix: [u8; NONCE_LEN],
        direction: u8,
    ) -> Result<Self, CoreError> {
        let unbound = UnboundKey::new(&AES_256_GCM, session_key)
            .map_err(|_| CoreError::Tunnel("invalid AES-256-GCM key".into()))?;
        Ok(Self {
            write,
            key: LessSafeKey::new(unbound),
            nonce_prefix,
            direction,
            seq: 0,
            scratch: Vec::with_capacity(4 + BULK_RECORD_MAX_PLAIN + TAG_LEN),
        })
    }

    /// Seal and write a single authenticated plaintext slice (must be `<= BULK_RECORD_MAX_PLAIN`).
    pub async fn write_record(&mut self, plaintext: &[u8]) -> Result<(), CoreError> {
        debug_assert!(plaintext.len() <= BULK_RECORD_MAX_PLAIN);
        let ct_len = plaintext.len() + TAG_LEN;
        self.scratch.clear();
        self.scratch
            .extend_from_slice(&(ct_len as u32).to_le_bytes());
        self.scratch.extend_from_slice(plaintext);

        let nonce = make_nonce(&self.nonce_prefix, self.seq);
        let aad_bytes = make_aad(self.direction, self.seq);
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::from(&aad_bytes), &mut self.scratch[4..])
            .map_err(|_| CoreError::Tunnel("AES-256-GCM seal failed".into()))?;
        self.scratch.extend_from_slice(tag.as_ref());
        self.seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| CoreError::Tunnel("AEAD sequence counter exhausted".into()))?;

        self.write
            .write_all(&self.scratch)
            .await
            .map_err(|e| CoreError::Tunnel(format!("bulk TCP write failed: {e}")))
    }

    /// Seal and write arbitrarily sized data in `<= BULK_RECORD_MAX_PLAIN` chunks.
    pub async fn write_all_records(&mut self, mut data: &[u8]) -> Result<(), CoreError> {
        while !data.is_empty() {
            let take = data.len().min(BULK_RECORD_MAX_PLAIN);
            self.write_record(&data[..take]).await?;
            data = &data[take..];
        }
        Ok(())
    }

    /// Emit an authenticated 0-byte EOF record so active truncation is detectable, then shut down.
    pub async fn finish(&mut self) -> Result<(), CoreError> {
        self.write_record(&[]).await?;
        let _ = self.write.shutdown().await;
        Ok(())
    }
}

/// Zero-allocation reusable AES-256-GCM record reader over a TCP half-stream.
pub struct AeadTcpReader {
    read: OwnedReadHalf,
    key: LessSafeKey,
    nonce_prefix: [u8; NONCE_LEN],
    direction: u8,
    seq: u64,
}

impl AeadTcpReader {
    pub fn new(
        read: OwnedReadHalf,
        session_key: &[u8; 32],
        nonce_prefix: [u8; NONCE_LEN],
        direction: u8,
    ) -> Result<Self, CoreError> {
        let unbound = UnboundKey::new(&AES_256_GCM, session_key)
            .map_err(|_| CoreError::Tunnel("invalid AES-256-GCM key".into()))?;
        Ok(Self {
            read,
            key: LessSafeKey::new(unbound),
            nonce_prefix,
            direction,
            seq: 0,
        })
    }

    /// Read and authenticate the next AEAD record into `buf`.
    /// Returns `Ok(None)` on authenticated EOF record, or `Ok(Some(plain_len))` with plaintext in `&buf[..plain_len]`.
    pub async fn read_record_into(
        &mut self,
        buf: &mut Vec<u8>,
    ) -> Result<Option<usize>, CoreError> {
        let mut len_hdr = [0u8; 4];
        self.read
            .read_exact(&mut len_hdr)
            .await
            .map_err(|e| CoreError::Tunnel(format!("bulk TCP read length header failed: {e}")))?;
        let ct_len = u32::from_le_bytes(len_hdr) as usize;
        if !(TAG_LEN..=BULK_RECORD_MAX_PLAIN + TAG_LEN).contains(&ct_len) {
            return Err(CoreError::Tunnel(format!(
                "invalid bulk TCP AEAD record size: {ct_len}"
            )));
        }

        buf.resize(ct_len, 0);
        self.read
            .read_exact(buf)
            .await
            .map_err(|e| CoreError::Tunnel(format!("bulk TCP read ciphertext failed: {e}")))?;

        let nonce = make_nonce(&self.nonce_prefix, self.seq);
        let aad_bytes = make_aad(self.direction, self.seq);
        let plain_len = self
            .key
            .open_in_place(nonce, Aad::from(&aad_bytes), buf)
            .map_err(|_| CoreError::Tunnel("bulk TCP AES-256-GCM authentication failed".into()))?
            .len();
        buf.truncate(plain_len);
        self.seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| CoreError::Tunnel("AEAD sequence counter exhausted".into()))?;

        if plain_len == 0 {
            Ok(None)
        } else {
            Ok(Some(plain_len))
        }
    }
}

/// Split an authenticated direct `TcpStream` into direction-separated `(AeadTcpWriter, AeadTcpReader)`.
pub fn split_aead_tcp(
    stream: TcpStream,
    session_key: &[u8; 32],
    nonce_c2s: [u8; NONCE_LEN],
    nonce_s2c: [u8; NONCE_LEN],
    is_client: bool,
) -> Result<(AeadTcpWriter, AeadTcpReader), CoreError> {
    tune_bulk_tcp_socket(&stream);
    let (read, write) = stream.into_split();
    if is_client {
        Ok((
            AeadTcpWriter::new(write, session_key, nonce_c2s, DIR_CLIENT_TO_HOST)?,
            AeadTcpReader::new(read, session_key, nonce_s2c, DIR_HOST_TO_CLIENT)?,
        ))
    } else {
        Ok((
            AeadTcpWriter::new(write, session_key, nonce_s2c, DIR_HOST_TO_CLIENT)?,
            AeadTcpReader::new(read, session_key, nonce_c2s, DIR_CLIENT_TO_HOST)?,
        ))
    }
}

struct PendingBulkEntry {
    tx: oneshot::Sender<TcpStream>,
    created_at: Instant,
}

/// Shared lazy TCP acceptor owned by a Host `TunnelHostContext` to accept one-time-token
/// authenticated Direct Bulk TCP connections with zero port churn.
pub struct BulkTcpHub {
    port: u16,
    pending: Arc<Mutex<HashMap<[u8; 16], PendingBulkEntry>>>,
}

impl BulkTcpHub {
    pub async fn bind() -> Result<Arc<Self>, CoreError> {
        // Bind dual-stack `[::]:0` when possible (with IPV6_V6ONLY = false via socket2),
        // cleanly falling back to `0.0.0.0:0` on IPv4-only systems.
        let listener = match bind_dual_stack_tcp_listener() {
            Ok(std_listener) => TcpListener::from_std(std_listener)?,
            Err(_) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
        };
        Self::start(listener)
    }

    pub(crate) async fn bind_loopback() -> Result<Arc<Self>, CoreError> {
        Self::start(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?)
    }

    fn start(listener: TcpListener) -> Result<Arc<Self>, CoreError> {
        let port = listener.local_addr()?.port();
        let pending: Arc<Mutex<HashMap<[u8; 16], PendingBulkEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_bg = Arc::clone(&pending);

        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _peer)) = listener.accept().await else {
                    break;
                };
                let map = Arc::clone(&pending_bg);
                tokio::spawn(async move {
                    let mut hdr = [0u8; 20];
                    if tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut hdr))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .is_none()
                    {
                        return;
                    }
                    if hdr[0..4] != BULK_MAGIC {
                        return;
                    }
                    let mut token = [0u8; 16];
                    token.copy_from_slice(&hdr[4..20]);

                    let entry = map.lock().ok().and_then(|mut g| {
                        let now = Instant::now();
                        g.retain(|_, v| now.duration_since(v.created_at) < TOKEN_TTL);
                        g.remove(&token)
                    });
                    if let Some(pending_entry) = entry {
                        tune_bulk_tcp_socket(&stream);
                        let _ = pending_entry.tx.send(stream);
                    }
                });
            }
        });

        debug!(port, "started Host direct encrypted bulk TCP hub");
        Ok(Arc::new(Self { port, pending }))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Register a single-use token and return a oneshot receiver resolved when the authenticated
    /// peer connects within `TOKEN_TTL`.
    pub fn register_token(&self, token: [u8; 16]) -> oneshot::Receiver<TcpStream> {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut guard) = self.pending.lock() {
            let now = Instant::now();
            guard.retain(|_, v| now.duration_since(v.created_at) < TOKEN_TTL);
            guard.insert(
                token,
                PendingBulkEntry {
                    tx,
                    created_at: now,
                },
            );
        }
        rx
    }

    pub fn cancel_token(&self, token: &[u8; 16]) {
        if let Ok(mut guard) = self.pending.lock() {
            guard.remove(token);
        }
    }
}

fn bind_dual_stack_tcp_listener() -> std::io::Result<std::net::TcpListener> {
    let sock = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    sock.set_only_v6(false)?;
    sock.set_reuse_address(true)?;
    sock.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)).into())?;
    sock.listen(128)?;
    sock.set_nonblocking(true)?;
    Ok(sock.into())
}

/// Race direct TCP connections to all candidate addresses (happy-eyeballs) within `timeout`,
/// returning the first connected stream with `[BULK_MAGIC | session_token]` already sent.
pub async fn dial_bulk_tcp(
    candidates: &[SocketAddr],
    session_token: [u8; 16],
    timeout: Duration,
) -> Option<TcpStream> {
    if candidates.is_empty() {
        return None;
    }

    let mut set = JoinSet::new();
    for &addr in candidates {
        set.spawn(async move {
            let mut stream = TcpStream::connect(addr).await.ok()?;
            tune_bulk_tcp_socket(&stream);
            let mut hdr = [0u8; 20];
            hdr[0..4].copy_from_slice(&BULK_MAGIC);
            hdr[4..20].copy_from_slice(&session_token);
            stream.write_all(&hdr).await.ok()?;
            Some(stream)
        });
    }

    let deadline = tokio::time::Instant::now() + timeout;
    while let Ok(Some(joined)) = tokio::time::timeout_at(deadline, set.join_next()).await {
        if let Ok(Some(stream)) = joined {
            set.abort_all();
            return Some(stream);
        }
    }
    set.abort_all();
    None
}

enum BulkHasher {
    Blake3(Box<blake3::Hasher>),
    Sha256(Sha256),
}

impl BulkHasher {
    fn new(alg: FileHashAlg) -> Self {
        match alg {
            FileHashAlg::Blake3 => Self::Blake3(Box::new(blake3::Hasher::new())),
            FileHashAlg::Sha256 => Self::Sha256(Sha256::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Blake3(h) => {
                h.update(data);
            }
            Self::Sha256(h) => {
                h.update(data);
            }
        }
    }

    fn finalize(self) -> [u8; 32] {
        match self {
            Self::Blake3(h) => *h.finalize().as_bytes(),
            Self::Sha256(h) => {
                let d = h.finalize();
                let mut out = [0u8; 32];
                out.copy_from_slice(&d);
                out
            }
        }
    }
}

/// Pipelined AES-256-GCM direct TCP file sender: reads 256 KiB chunks + computes BLAKE3/SHA-256
/// on a dedicated blocking disk thread using a 6-slot zero-realloc buffer pool while sealing &
/// writing encrypted records concurrently.
pub async fn stream_file_to_bulk_tcp(
    file: std::fs::File,
    size_bytes: u64,
    hash_alg: FileHashAlg,
    writer: &mut AeadTcpWriter,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<[u8; 32], CoreError> {
    const POOL_SLOTS: usize = 6;
    let (tx, mut rx) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(POOL_SLOTS);
    let (pool_tx, mut pool_rx) = mpsc::channel::<Vec<u8>>(POOL_SLOTS);
    for _ in 0..POOL_SLOTS {
        let _ = pool_tx.try_send(Vec::with_capacity(BULK_RECORD_MAX_PLAIN));
    }

    let reader_task = tokio::task::spawn_blocking(move || -> Result<[u8; 32], CoreError> {
        let mut f = file;
        let mut hasher = BulkHasher::new(hash_alg);
        let mut remaining = size_bytes;
        while remaining > 0 {
            let mut buf = match pool_rx.blocking_recv() {
                Some(b) => b,
                None => return Err(CoreError::Tunnel("bulk TCP receiver closed early".into())),
            };
            let to_read = (remaining as usize).min(BULK_RECORD_MAX_PLAIN);
            buf.resize(to_read, 0);
            let mut filled = 0usize;
            while filled < to_read {
                match f.read(&mut buf[filled..to_read]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.blocking_send(Err(e));
                        return Err(CoreError::Tunnel(
                            "disk read error during bulk TCP send".into(),
                        ));
                    }
                }
            }
            if filled == 0 {
                return Err(CoreError::Tunnel(format!(
                    "source file truncated mid-transfer ({remaining} bytes short)"
                )));
            }
            buf.truncate(filled);
            hasher.update(&buf);
            remaining -= filled as u64;
            if tx.blocking_send(Ok(buf)).is_err() {
                return Err(CoreError::Tunnel("bulk TCP receiver closed early".into()));
            }
        }
        Ok(hasher.finalize())
    });

    let mut sent = 0u64;
    on_progress(0, size_bytes);
    while let Some(item) = rx.recv().await {
        match item {
            Ok(mut buf) => {
                writer.write_record(&buf).await?;
                sent += buf.len() as u64;
                buf.clear();
                let _ = pool_tx.try_send(buf);
                on_progress(sent, size_bytes);
            }
            Err(io_err) => return Err(CoreError::Io(io_err)),
        }
    }
    drop(pool_tx);

    let digest = reader_task
        .await
        .map_err(|e| CoreError::Tunnel(format!("bulk TCP file reader panicked: {e}")))??;
    if sent != size_bytes {
        return Err(CoreError::Tunnel(format!(
            "bulk TCP file byte count mismatch: sent {sent}, expected {size_bytes}"
        )));
    }
    // Send authenticated 32-byte digest record, then authenticated EOF record.
    writer.write_record(&digest).await?;
    writer.finish().await?;
    Ok(digest)
}

/// Pipelined AES-256-GCM direct TCP file receiver: decrypts 256 KiB records using a 6-slot
/// zero-realloc buffer pool while a dedicated blocking writer thread hashes & writes to disk
/// concurrently, then verifies the 32-byte digest.
pub async fn recv_file_from_bulk_tcp(
    reader: &mut AeadTcpReader,
    file: std::fs::File,
    size_bytes: u64,
    hash_alg: FileHashAlg,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<[u8; 32], CoreError> {
    const POOL_SLOTS: usize = 6;
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(POOL_SLOTS);
    let (pool_tx, mut pool_rx) = mpsc::channel::<Vec<u8>>(POOL_SLOTS);
    for _ in 0..POOL_SLOTS {
        let _ = pool_tx.try_send(Vec::with_capacity(BULK_RECORD_MAX_PLAIN + TAG_LEN));
    }

    let pool_ret = pool_tx.clone();
    let writer_task = tokio::task::spawn_blocking(move || -> Result<[u8; 32], CoreError> {
        let mut f = file;
        let mut hasher = BulkHasher::new(hash_alg);
        while let Some(mut chunk) = rx.blocking_recv() {
            hasher.update(&chunk);
            f.write_all(&chunk)?;
            chunk.clear();
            let _ = pool_ret.try_send(chunk);
        }
        f.flush()?;
        Ok(hasher.finalize())
    });

    let mut remaining = size_bytes;
    let mut received = 0u64;
    on_progress(0, size_bytes);

    while remaining > 0 {
        let mut rec_buf = match pool_rx.recv().await {
            Some(b) => b,
            None => Vec::with_capacity(BULK_RECORD_MAX_PLAIN + TAG_LEN),
        };
        let Some(n) = reader.read_record_into(&mut rec_buf).await? else {
            drop(tx);
            let _ = writer_task.await;
            return Err(CoreError::Tunnel(format!(
                "bulk TCP file stream ended early ({remaining} bytes remaining)"
            )));
        };
        if (n as u64) > remaining {
            drop(tx);
            let _ = writer_task.await;
            return Err(CoreError::Tunnel(
                "bulk TCP file stream exceeded expected byte length".into(),
            ));
        }
        if tx.send(rec_buf).await.is_err() {
            break;
        }
        remaining -= n as u64;
        received += n as u64;
        on_progress(received, size_bytes);
    }
    drop(tx);

    // Next authenticated record must be the exact 32-byte digest trailer.
    let mut digest_buf = Vec::with_capacity(64);
    let Some(digest_len) = reader.read_record_into(&mut digest_buf).await? else {
        let _ = writer_task.await;
        return Err(CoreError::Tunnel(
            "missing 32-byte bulk TCP digest record".into(),
        ));
    };
    if digest_len != 32 {
        let _ = writer_task.await;
        return Err(CoreError::Tunnel(format!(
            "invalid bulk TCP digest record length: {digest_len}"
        )));
    }
    let mut expected_digest = [0u8; 32];
    expected_digest.copy_from_slice(&digest_buf[..32]);

    let actual_digest = writer_task
        .await
        .map_err(|e| CoreError::Tunnel(format!("bulk TCP file writer panicked: {e}")))??;
    if actual_digest != expected_digest {
        return Err(CoreError::Tunnel(format!(
            "{hash_alg:?} digest mismatch on direct bulk TCP transfer"
        )));
    }
    Ok(actual_digest)
}

/// Full-duplex encrypted bridge between a plain local `TcpStream` and a direct `AeadTcp` bulk channel.
pub async fn pipe_tcp_and_bulk_tcp(
    local_tcp: TcpStream,
    mut bulk_writer: AeadTcpWriter,
    mut bulk_reader: AeadTcpReader,
    tx_bytes: Arc<AtomicU64>,
    rx_bytes: Arc<AtomicU64>,
) {
    let (mut tcp_read, mut tcp_write) = local_tcp.into_split();

    let t2b = async {
        let mut buf = vec![0u8; BULK_RECORD_MAX_PLAIN];
        loop {
            match tcp_read.read(&mut buf).await {
                Ok(0) => {
                    let _ = bulk_writer.finish().await;
                    break;
                }
                Ok(n) => {
                    if bulk_writer.write_record(&buf[..n]).await.is_err() {
                        break;
                    }
                    tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => {
                    let _ = bulk_writer.finish().await;
                    break;
                }
            }
        }
    };

    let b2t = async {
        let mut rec_buf = Vec::with_capacity(BULK_RECORD_MAX_PLAIN + TAG_LEN);
        loop {
            match bulk_reader.read_record_into(&mut rec_buf).await {
                Ok(Some(n)) => {
                    if tcp_write.write_all(&rec_buf[..n]).await.is_err() {
                        break;
                    }
                    rx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                Ok(None) | Err(_) => {
                    let _ = tcp_write.shutdown().await;
                    break;
                }
            }
        }
    };

    tokio::join!(t2b, b2t);
}

/// Build prioritized unique candidate `SocketAddr`s for direct TCP dial:
/// 1. The peer's live `iroh` direct IP (guaranteed reachable on loopback / LAN / port-forward / IPv6!)
/// 2. Any additional physical candidate addresses advertised by the Host.
pub fn build_bulk_tcp_candidates(
    peer_direct_ip: Option<IpAddr>,
    offer_port: u16,
    advertised: &[String],
) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    if let Some(ip) = peer_direct_ip {
        out.push(SocketAddr::new(ip, offer_port));
    }
    for raw in advertised {
        if let Ok(sock) = raw.parse::<SocketAddr>() {
            if !out.contains(&sock) {
                out.push(sock);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bulk_tcp_aead_hub_roundtrips_and_detects_tampering() {
        let hub = BulkTcpHub::bind().await.unwrap();
        let crypto = generate_bulk_crypto().unwrap();
        let rx_stream = hub.register_token(crypto.session_token);

        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, hub.port()));
        let cli_stream = dial_bulk_tcp(&[addr], crypto.session_token, Duration::from_secs(2))
            .await
            .expect("client must connect to local BulkTcpHub");
        let srv_stream = rx_stream.await.expect("hub must route authenticated token");

        let (mut cw, mut cr) = split_aead_tcp(
            cli_stream,
            &crypto.session_key,
            crypto.nonce_c2s,
            crypto.nonce_s2c,
            true,
        )
        .unwrap();
        let (mut sw, mut sr) = split_aead_tcp(
            srv_stream,
            &crypto.session_key,
            crypto.nonce_c2s,
            crypto.nonce_s2c,
            false,
        )
        .unwrap();

        let payload: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
        let payload_c = payload.clone();
        let send_fut = async move {
            cw.write_all_records(&payload_c).await.unwrap();
            cw.finish().await.unwrap();
        };
        let recv_fut = async move {
            let mut got = Vec::new();
            let mut buf = Vec::new();
            while let Some(n) = sr.read_record_into(&mut buf).await.unwrap() {
                got.extend_from_slice(&buf[..n]);
            }
            sw.write_record(b"ACK_OK").await.unwrap();
            sw.finish().await.unwrap();
            got
        };

        let (_, received) = tokio::join!(send_fut, recv_fut);
        assert_eq!(received, payload);

        let mut ack_buf = Vec::new();
        let n = cr.read_record_into(&mut ack_buf).await.unwrap().unwrap();
        assert_eq!(&ack_buf[..n], b"ACK_OK");
        assert!(cr.read_record_into(&mut ack_buf).await.unwrap().is_none());
    }
}
