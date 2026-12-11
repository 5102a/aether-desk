use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec, VideoShardMeta};
use aether_protocol::wire::{
    decode_video_shard_datagram, encode_video_shard_datagram_into, DatagramHeader, DatagramKind,
};
use bytes::{Bytes, BytesMut};
use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};
use serde::{Deserialize, Serialize};

use crate::TransportError;

/// Conservative wire overhead reserved per `VideoShard` datagram:
/// `16B DatagramHeader + 2B meta_len + <=46B postcard(VideoShardMeta)`.
pub const VIDEO_SHARD_OVERHEAD_BYTES: usize = 64;

/// Adaptive Reed-Solomon Forward Error Correction (FEC) policy for P2P video datagrams.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FecPolicy {
    /// Maximum payload bytes per QUIC datagram shard (safe below standard 1200-byte QUIC MTU).
    pub max_shard_bytes: usize,
    /// Minimum parity ratio (e.g. 0.10 = 10% redundancy even on clean P2P links).
    pub min_parity_ratio: f32,
    /// Maximum parity ratio under packet loss spikes.
    pub max_parity_ratio: f32,
}

impl Default for FecPolicy {
    fn default() -> Self {
        Self {
            max_shard_bytes: 1120,
            min_parity_ratio: 0.10,
            max_parity_ratio: 0.40,
        }
    }
}

/// Shard budget computed for a single encoded video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShardPlan {
    pub data_shards: u16,
    pub parity_shards: u16,
    pub shard_size: usize,
}

impl FecPolicy {
    /// Adaptive zero-overhead policy: skips Reed-Solomon encoding and parity datagrams entirely
    /// when `observed_loss_pct == 0.0`, and smoothly ramps parity up to 40% upon real packet loss.
    pub const fn adaptive_low_overhead() -> Self {
        Self {
            max_shard_bytes: 1120,
            min_parity_ratio: 0.0,
            max_parity_ratio: 0.40,
        }
    }

    /// Plan even-byte-aligned shard geometry compatible with `reed-solomon-simd`.
    pub fn plan_frame(&self, frame_len: usize, observed_loss_pct: f32) -> ShardPlan {
        self.plan_frame_with_mtu(frame_len, observed_loss_pct, None)
    }

    /// Plan shard geometry respecting an optional live QUIC `max_datagram_bytes` ceiling.
    pub fn plan_frame_with_mtu(
        &self,
        frame_len: usize,
        observed_loss_pct: f32,
        max_datagram_bytes: Option<usize>,
    ) -> ShardPlan {
        let mtu_shard_cap = max_datagram_bytes
            .map(|mtu| mtu.saturating_sub(VIDEO_SHARD_OVERHEAD_BYTES))
            .unwrap_or(self.max_shard_bytes);
        let max_shard = (self.max_shard_bytes.min(mtu_shard_cap) & !1).max(64);

        let data_shards_usize = frame_len.max(1).div_ceil(max_shard).max(1);
        let data_shards = data_shards_usize.min(u16::MAX as usize) as u16;
        let shard_size = if data_shards == 1 {
            ((frame_len.max(2) + 1) & !1).min(max_shard)
        } else {
            max_shard
        };

        let loss_ratio = (observed_loss_pct.clamp(0.0, 30.0) / 100.0) * 1.5;
        let ratio = loss_ratio.clamp(self.min_parity_ratio, self.max_parity_ratio);
        let parity_shards = if ratio <= 0.0 {
            0
        } else {
            ((data_shards as f32 * ratio).ceil() as u16).max(1)
        };

        ShardPlan {
            data_shards,
            parity_shards,
            shard_size,
        }
    }
}

/// Frame metadata supplied by the capture/encode pipeline when packetizing a frame for P2P FEC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FecFrameDescriptor {
    pub frame_id: u32,
    pub display_id: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub is_keyframe: bool,
    pub timestamp_us: u64,
}

/// Packetizes encoded video frames into SIMD Reed-Solomon FEC-protected QUIC datagrams.
/// Reuses the underlying `ReedSolomonEncoder`, tail-padding buffer, and contiguous datagram slab
/// across frames to eliminate per-shard heap allocations on the video hot path.
pub struct FecEncoder {
    policy: FecPolicy,
    next_sequence: u32,
    rs_cache: Option<ReedSolomonEncoder>,
    pad_buf: Vec<u8>,
    slab: BytesMut,
}

impl std::fmt::Debug for FecEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FecEncoder")
            .field("policy", &self.policy)
            .field("next_sequence", &self.next_sequence)
            .field("has_rs_cache", &self.rs_cache.is_some())
            .finish()
    }
}

impl Clone for FecEncoder {
    fn clone(&self) -> Self {
        Self {
            policy: self.policy,
            next_sequence: self.next_sequence,
            rs_cache: None,
            pad_buf: Vec::new(),
            slab: BytesMut::new(),
        }
    }
}

impl FecEncoder {
    pub fn new(policy: FecPolicy) -> Self {
        Self {
            policy,
            next_sequence: 0,
            rs_cache: None,
            pad_buf: Vec::new(),
            slab: BytesMut::new(),
        }
    }

    pub fn policy(&self) -> FecPolicy {
        self.policy
    }

    /// Split `payload` into `K` data shards + `M` SIMD Reed-Solomon parity shards and frame each
    /// shard as a complete Aether Wire v1 QUIC datagram.
    pub fn encode_frame(
        &mut self,
        desc: FecFrameDescriptor,
        payload: &[u8],
        observed_loss_pct: f32,
        max_datagram_bytes: Option<usize>,
    ) -> Result<Vec<Bytes>, TransportError> {
        let mut datagrams = Vec::new();
        self.encode_frame_into(
            desc,
            payload,
            observed_loss_pct,
            max_datagram_bytes,
            &mut datagrams,
        )?;
        Ok(datagrams)
    }

    /// Zero-intermediate-allocation variant writing framed datagrams into a reusable `Vec<Bytes>`.
    pub fn encode_frame_into(
        &mut self,
        desc: FecFrameDescriptor,
        payload: &[u8],
        observed_loss_pct: f32,
        max_datagram_bytes: Option<usize>,
        out_datagrams: &mut Vec<Bytes>,
    ) -> Result<(), TransportError> {
        out_datagrams.clear();
        if payload.is_empty() {
            return Err(TransportError::Fec(
                "cannot FEC-encode an empty video frame".to_string(),
            ));
        }

        let frame_byte_len = u32::try_from(payload.len()).map_err(|_| {
            TransportError::Fec(format!("frame too large for u32 length: {}", payload.len()))
        })?;
        let plan =
            self.policy
                .plan_frame_with_mtu(payload.len(), observed_loss_pct, max_datagram_bytes);

        let k = plan.data_shards as usize;
        let m = plan.parity_shards as usize;
        let shard_size = plan.shard_size;
        let shard_len_u16 = u16::try_from(shard_size)
            .map_err(|_| TransportError::Fec(format!("shard size exceeds u16: {shard_size}")))?;

        let total_shards = k + m;
        let est_slab_bytes = total_shards * (VIDEO_SHARD_OVERHEAD_BYTES + shard_size);
        self.slab.clear();
        if self.slab.capacity() < est_slab_bytes {
            self.slab.reserve(est_slab_bytes - self.slab.capacity());
        }
        out_datagrams.reserve(total_shards);

        let flags = if desc.is_keyframe { 0x01 } else { 0x00 };
        let base_meta = VideoShardMeta {
            frame_id: desc.frame_id,
            display_id: desc.display_id,
            codec: desc.codec,
            chroma: desc.chroma,
            bit_depth: desc.bit_depth,
            is_keyframe: desc.is_keyframe,
            frame_byte_len,
            shard_len: shard_len_u16,
            data_shards: plan.data_shards,
            parity_shards: plan.parity_shards,
            shard_index: 0,
        };

        let need_rs = m > 0 && k > 1;
        if need_rs {
            if !ReedSolomonEncoder::supports(k, m) {
                return Err(TransportError::Fec(format!(
                    "reed-solomon-simd does not support data={k}, parity={m}"
                )));
            }
            match &mut self.rs_cache {
                Some(rs) => {
                    if rs.reset(k, m, shard_size).is_err() {
                        *rs = ReedSolomonEncoder::new(k, m, shard_size)
                            .map_err(|e| TransportError::Fec(e.to_string()))?;
                    }
                }
                None => {
                    self.rs_cache = Some(
                        ReedSolomonEncoder::new(k, m, shard_size)
                            .map_err(|e| TransportError::Fec(e.to_string()))?,
                    );
                }
            }
        }

        // 1. Emit all K data shards directly from `payload` (only padding the tail shard if needed),
        //    simultaneously feeding original shards into the cached RS encoder when `m > 0 && k > 1`.
        for idx in 0..k {
            let start = idx * shard_size;
            let end = (start + shard_size).min(payload.len());
            let shard_slice: &[u8] = if start < payload.len() && (end - start) == shard_size {
                &payload[start..end]
            } else {
                self.pad_buf.resize(shard_size, 0);
                self.pad_buf.fill(0);
                if start < payload.len() {
                    self.pad_buf[..(end - start)].copy_from_slice(&payload[start..end]);
                }
                &self.pad_buf[..shard_size]
            };

            if need_rs {
                self.rs_cache
                    .as_mut()
                    .expect("rs_cache initialized")
                    .add_original_shard(shard_slice)
                    .map_err(|e| TransportError::Fec(e.to_string()))?;
            }

            let seq = self.next_sequence;
            self.next_sequence = self.next_sequence.wrapping_add(1);
            let header = DatagramHeader {
                kind: DatagramKind::VideoShard,
                flags,
                sequence: seq,
                timestamp_us: desc.timestamp_us,
            };
            let meta = VideoShardMeta {
                shard_index: idx as u16,
                ..base_meta
            };
            encode_video_shard_datagram_into(&mut self.slab, header, &meta, shard_slice)?;
            out_datagrams.push(self.slab.split().freeze());
        }

        // 2. Emit M parity shards (skipped completely on 0-loss / 0-parity fast path!).
        if m > 0 {
            if k == 1 {
                let shard_slice: &[u8] = if payload.len() == shard_size {
                    payload
                } else {
                    &self.pad_buf[..shard_size]
                };
                for p_idx in 0..m {
                    let seq = self.next_sequence;
                    self.next_sequence = self.next_sequence.wrapping_add(1);
                    let header = DatagramHeader {
                        kind: DatagramKind::VideoShard,
                        flags,
                        sequence: seq,
                        timestamp_us: desc.timestamp_us,
                    };
                    let meta = VideoShardMeta {
                        shard_index: (k + p_idx) as u16,
                        ..base_meta
                    };
                    encode_video_shard_datagram_into(&mut self.slab, header, &meta, shard_slice)?;
                    out_datagrams.push(self.slab.split().freeze());
                }
            } else {
                let rs = self.rs_cache.as_mut().expect("rs_cache initialized");
                let encoded = rs
                    .encode()
                    .map_err(|e| TransportError::Fec(e.to_string()))?;
                for (p_idx, parity) in encoded.recovery_iter().enumerate() {
                    let seq = self.next_sequence;
                    self.next_sequence = self.next_sequence.wrapping_add(1);
                    let header = DatagramHeader {
                        kind: DatagramKind::VideoShard,
                        flags,
                        sequence: seq,
                        timestamp_us: desc.timestamp_us,
                    };
                    let meta = VideoShardMeta {
                        shard_index: (k + p_idx) as u16,
                        ..base_meta
                    };
                    encode_video_shard_datagram_into(&mut self.slab, header, &meta, parity)?;
                    out_datagrams.push(self.slab.split().freeze());
                }
            }
        }

        Ok(())
    }
}

/// Complete video frame reconstructed from P2P FEC datagrams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReassembledFrame {
    pub frame_id: u32,
    pub display_id: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub is_keyframe: bool,
    pub timestamp_us: u64,
    pub payload: Bytes,
    /// `true` if Reed-Solomon parity recovery was needed; `false` on zero-loss fast path.
    pub recovered_with_fec: bool,
}

/// Notification that an older incomplete frame was evicted without enough shards to recover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LostFrame {
    pub frame_id: u32,
    pub display_id: u32,
    pub received_shards: u16,
    pub required_shards: u16,
}

/// Outcome of pushing one `VideoShard` datagram into [`FecReassembler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReassembleOutcome {
    /// Shard buffered (or ignored because frame was already completed); frame not yet ready.
    Incomplete { lost_frames: Vec<LostFrame> },
    /// Frame reconstructed immediately upon reaching `K` shards.
    Completed {
        frame: ReassembledFrame,
        lost_frames: Vec<LostFrame>,
    },
}

#[derive(Debug)]
struct PendingFrame {
    meta: VideoShardMeta,
    timestamp_us: u64,
    first_seen: Instant,
    data_shards: Vec<Option<Bytes>>,
    parity_shards: Vec<Option<Bytes>>,
    received_data: usize,
    received_parity: usize,
}

impl PendingFrame {
    fn new(meta: VideoShardMeta, timestamp_us: u64, now: Instant) -> Self {
        Self {
            meta,
            timestamp_us,
            first_seen: now,
            data_shards: vec![None; meta.data_shards as usize],
            parity_shards: vec![None; meta.parity_shards as usize],
            received_data: 0,
            received_parity: 0,
        }
    }

    fn received_total(&self) -> usize {
        self.received_data + self.received_parity
    }

    fn insert(&mut self, index: u16, bytes: Bytes) {
        let idx = index as usize;
        let k = self.meta.data_shards as usize;
        if idx < k {
            if self.data_shards[idx].is_none() {
                self.data_shards[idx] = Some(bytes);
                self.received_data += 1;
            }
        } else {
            let p_idx = idx - k;
            if p_idx < self.parity_shards.len() && self.parity_shards[p_idx].is_none() {
                self.parity_shards[p_idx] = Some(bytes);
                self.received_parity += 1;
            }
        }
    }

    fn reconstruct(
        &self,
        rs_cache: &mut Option<ReedSolomonDecoder>,
    ) -> Result<(Bytes, bool), TransportError> {
        let k = self.meta.data_shards as usize;
        let m = self.meta.parity_shards as usize;
        let shard_len = self.meta.shard_len as usize;
        let orig_len = self.meta.frame_byte_len as usize;

        // Zero-loss fast path: every original shard arrived -> direct concatenation, no RS CPU cost.
        if self.received_data == k {
            let mut out = BytesMut::with_capacity(k * shard_len);
            for shard in self.data_shards.iter().flatten() {
                out.extend_from_slice(shard);
            }
            out.truncate(orig_len);
            return Ok((out.freeze(), false));
        }

        // Single-shard recovery path (parity shards are exact mirror copies of data shard 0).
        if k == 1 {
            let shard = self
                .data_shards
                .first()
                .and_then(|s| s.as_ref())
                .or_else(|| self.parity_shards.iter().flatten().next())
                .ok_or_else(|| TransportError::Fec("missing single shard".to_string()))?;
            let mut out = BytesMut::from(shard.as_ref());
            out.truncate(orig_len);
            return Ok((out.freeze(), true));
        }

        // General SIMD Reed-Solomon erasure recovery (reusing cached GF tables when possible).
        let decoder = match rs_cache {
            Some(dec) => {
                if dec.reset(k, m, shard_len).is_err() {
                    *dec = ReedSolomonDecoder::new(k, m, shard_len)
                        .map_err(|e| TransportError::Fec(e.to_string()))?;
                }
                dec
            }
            None => rs_cache.insert(
                ReedSolomonDecoder::new(k, m, shard_len)
                    .map_err(|e| TransportError::Fec(e.to_string()))?,
            ),
        };
        for (idx, shard) in self.data_shards.iter().enumerate() {
            if let Some(bytes) = shard {
                decoder
                    .add_original_shard(idx, bytes.as_ref())
                    .map_err(|e| TransportError::Fec(e.to_string()))?;
            }
        }
        for (p_idx, shard) in self.parity_shards.iter().enumerate() {
            if let Some(bytes) = shard {
                decoder
                    .add_recovery_shard(p_idx, bytes.as_ref())
                    .map_err(|e| TransportError::Fec(e.to_string()))?;
            }
        }

        let result = decoder
            .decode()
            .map_err(|e| TransportError::Fec(e.to_string()))?;
        let restored: BTreeMap<usize, &[u8]> = result.restored_original_iter().collect();

        let mut out = BytesMut::with_capacity(k * shard_len);
        for (idx, orig_slot) in self.data_shards.iter().enumerate().take(k) {
            if let Some(orig) = orig_slot {
                out.extend_from_slice(orig);
            } else if let Some(rec) = restored.get(&idx) {
                out.extend_from_slice(rec);
            } else {
                return Err(TransportError::Fec(format!(
                    "RS decoder did not restore missing shard {idx}"
                )));
            }
        }
        out.truncate(orig_len);
        Ok((out.freeze(), true))
    }
}

/// Streaming out-of-order FEC frame reassembler for QUIC `VideoShard` datagrams.
pub struct FecReassembler {
    pending: BTreeMap<u32, PendingFrame>,
    completed_recent: VecDeque<u32>,
    max_pending_frames: usize,
    frame_timeout: Duration,
    rs_cache: Option<ReedSolomonDecoder>,
    window_expected_shards: u64,
    window_missing_shards: u64,
}

impl std::fmt::Debug for FecReassembler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FecReassembler")
            .field("pending_len", &self.pending.len())
            .field("max_pending_frames", &self.max_pending_frames)
            .field("window_expected_shards", &self.window_expected_shards)
            .field("window_missing_shards", &self.window_missing_shards)
            .finish()
    }
}

impl Default for FecReassembler {
    fn default() -> Self {
        Self::new(16, Duration::from_millis(80))
    }
}

impl FecReassembler {
    pub fn new(max_pending_frames: usize, frame_timeout: Duration) -> Self {
        Self {
            pending: BTreeMap::new(),
            completed_recent: VecDeque::with_capacity(64),
            max_pending_frames: max_pending_frames.max(2),
            frame_timeout,
            rs_cache: None,
            window_expected_shards: 0,
            window_missing_shards: 0,
        }
    }

    /// Estimate packet loss percentage observed over the current telemetry window and reset counters.
    pub fn take_window_loss_pct(&mut self) -> f32 {
        let pct = self.observed_loss_pct();
        self.window_expected_shards = 0;
        self.window_missing_shards = 0;
        pct
    }

    /// Current estimated shard loss percentage `[0.0, 100.0]` over the active window.
    pub fn observed_loss_pct(&self) -> f32 {
        if self.window_expected_shards == 0 {
            0.0
        } else {
            ((self.window_missing_shards as f64 / self.window_expected_shards as f64) * 100.0)
                .clamp(0.0, 100.0) as f32
        }
    }

    pub fn push_datagram(
        &mut self,
        datagram: Bytes,
        now: Instant,
    ) -> Result<ReassembleOutcome, TransportError> {
        let (header, meta, shard_bytes) = decode_video_shard_datagram(datagram)?;
        self.validate_shard(&meta, &shard_bytes)?;

        let mut lost_frames = self.evict_expired(now);

        if self.completed_recent.contains(&meta.frame_id) {
            return Ok(ReassembleOutcome::Incomplete { lost_frames });
        }

        let entry = self
            .pending
            .entry(meta.frame_id)
            .or_insert_with(|| PendingFrame::new(meta, header.timestamp_us, now));

        if entry.meta.data_shards != meta.data_shards
            || entry.meta.parity_shards != meta.parity_shards
            || entry.meta.shard_len != meta.shard_len
            || entry.meta.frame_byte_len != meta.frame_byte_len
        {
            return Err(TransportError::Fec(format!(
                "inconsistent shard metadata for frame {}",
                meta.frame_id
            )));
        }

        entry.insert(meta.shard_index, shard_bytes);

        if entry.received_total() >= meta.data_shards as usize {
            let pending = self.pending.remove(&meta.frame_id).expect("just inserted");
            let expected = pending.meta.data_shards as u64;
            let missing_data = expected.saturating_sub(pending.received_data as u64);
            self.window_expected_shards = self.window_expected_shards.saturating_add(expected);
            self.window_missing_shards = self.window_missing_shards.saturating_add(missing_data);

            let (payload, recovered_with_fec) = pending.reconstruct(&mut self.rs_cache)?;
            self.mark_completed(meta.frame_id);

            // Any strictly older incomplete frames are superseded once a newer frame completes.
            let stale_ids: Vec<u32> = self
                .pending
                .keys()
                .copied()
                .filter(|&id| id < meta.frame_id)
                .collect();
            for stale_id in stale_ids {
                if let Some(evicted) = self.pending.remove(&stale_id) {
                    let exp = evicted.meta.data_shards as u64;
                    let miss = exp.saturating_sub(evicted.received_total() as u64);
                    self.window_expected_shards = self.window_expected_shards.saturating_add(exp);
                    self.window_missing_shards = self.window_missing_shards.saturating_add(miss);
                    lost_frames.push(LostFrame {
                        frame_id: stale_id,
                        display_id: evicted.meta.display_id,
                        received_shards: evicted.received_total() as u16,
                        required_shards: evicted.meta.data_shards,
                    });
                }
            }

            let frame = ReassembledFrame {
                frame_id: pending.meta.frame_id,
                display_id: pending.meta.display_id,
                codec: pending.meta.codec,
                chroma: pending.meta.chroma,
                bit_depth: pending.meta.bit_depth,
                is_keyframe: pending.meta.is_keyframe,
                timestamp_us: pending.timestamp_us,
                payload,
                recovered_with_fec,
            };
            return Ok(ReassembleOutcome::Completed { frame, lost_frames });
        }

        // Enforce bounded memory by evicting the oldest pending frame if window overflows.
        while self.pending.len() > self.max_pending_frames {
            if let Some((&oldest_id, _)) = self.pending.iter().next() {
                if let Some(evicted) = self.pending.remove(&oldest_id) {
                    lost_frames.push(LostFrame {
                        frame_id: oldest_id,
                        display_id: evicted.meta.display_id,
                        received_shards: evicted.received_total() as u16,
                        required_shards: evicted.meta.data_shards,
                    });
                }
            }
        }

        Ok(ReassembleOutcome::Incomplete { lost_frames })
    }

    pub fn evict_expired(&mut self, now: Instant) -> Vec<LostFrame> {
        let expired: Vec<u32> = self
            .pending
            .iter()
            .filter(|(_, p)| now.saturating_duration_since(p.first_seen) >= self.frame_timeout)
            .map(|(&id, _)| id)
            .collect();
        let mut lost = Vec::with_capacity(expired.len());
        for id in expired {
            if let Some(evicted) = self.pending.remove(&id) {
                let exp = evicted.meta.data_shards as u64;
                let miss = exp.saturating_sub(evicted.received_total() as u64);
                self.window_expected_shards = self.window_expected_shards.saturating_add(exp);
                self.window_missing_shards = self.window_missing_shards.saturating_add(miss);
                lost.push(LostFrame {
                    frame_id: id,
                    display_id: evicted.meta.display_id,
                    received_shards: evicted.received_total() as u16,
                    required_shards: evicted.meta.data_shards,
                });
            }
        }
        lost
    }

    fn mark_completed(&mut self, frame_id: u32) {
        if self.completed_recent.len() >= 64 {
            self.completed_recent.pop_front();
        }
        self.completed_recent.push_back(frame_id);
    }

    fn validate_shard(
        &self,
        meta: &VideoShardMeta,
        shard_bytes: &[u8],
    ) -> Result<(), TransportError> {
        let total = meta
            .data_shards
            .checked_add(meta.parity_shards)
            .ok_or_else(|| TransportError::Fec("shard count overflow".to_string()))?;
        if meta.data_shards == 0 || meta.shard_len < 2 || !meta.shard_len.is_multiple_of(2) {
            return Err(TransportError::Fec(
                "invalid FEC shard geometry".to_string(),
            ));
        }
        if meta.shard_index >= total {
            return Err(TransportError::Fec(format!(
                "shard index {} out of range (total {total})",
                meta.shard_index
            )));
        }
        if shard_bytes.len() != meta.shard_len as usize {
            return Err(TransportError::Fec(format!(
                "shard length mismatch: expected {}, got {}",
                meta.shard_len,
                shard_bytes.len()
            )));
        }
        let max_capacity = (meta.data_shards as usize) * (meta.shard_len as usize);
        if meta.frame_byte_len as usize > max_capacity {
            return Err(TransportError::Fec(format!(
                "frame_byte_len {} exceeds shard capacity {}",
                meta.frame_byte_len, max_capacity
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_desc(frame_id: u32) -> FecFrameDescriptor {
        FecFrameDescriptor {
            frame_id,
            display_id: 0,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            bit_depth: BitDepth::Bit10,
            is_keyframe: frame_id == 1,
            timestamp_us: 100_000 + frame_id as u64 * 16_666,
        }
    }

    #[test]
    fn fec_plan_produces_even_shards_and_scales_with_loss() {
        let policy = FecPolicy::default();
        let clean = policy.plan_frame(16_000, 0.0);
        let lossy = policy.plan_frame(16_000, 10.0);

        assert_eq!(clean.shard_size % 2, 0);
        assert!(clean.data_shards >= 14);
        assert!(lossy.parity_shards > clean.parity_shards);
    }

    #[test]
    fn fec_zero_loss_uses_fast_path_and_preserves_exact_odd_length() {
        let mut encoder = FecEncoder::new(FecPolicy::default());
        let mut reassembler = FecReassembler::default();
        let payload: Vec<u8> = (0..17_333).map(|i| (i % 251) as u8).collect();

        let datagrams = encoder
            .encode_frame(sample_desc(1), &payload, 0.0, Some(1200))
            .unwrap();
        assert!(datagrams.iter().all(|d| d.len() <= 1200));

        let now = Instant::now();
        let mut completed = None;
        for d in datagrams {
            match reassembler.push_datagram(d, now).unwrap() {
                ReassembleOutcome::Completed { frame, lost_frames } => {
                    assert!(lost_frames.is_empty());
                    completed = Some(frame);
                }
                ReassembleOutcome::Incomplete { .. } => {}
            }
        }

        let frame = completed.expect("frame must complete");
        assert!(!frame.recovered_with_fec);
        assert_eq!(&frame.payload[..], &payload[..]);
    }

    #[test]
    fn fec_recovers_multi_shard_out_of_order_loss_up_to_parity_budget() {
        let mut encoder = FecEncoder::new(FecPolicy::default());
        let mut reassembler = FecReassembler::default();
        // 32,777 bytes -> ~30 data shards; at 10% loss => ~5 parity shards.
        let payload: Vec<u8> = (0..32_777).map(|i| ((i * 37) % 256) as u8).collect();

        let datagrams = encoder
            .encode_frame(sample_desc(2), &payload, 10.0, Some(1200))
            .unwrap();
        let plan = encoder
            .policy()
            .plan_frame_with_mtu(payload.len(), 10.0, Some(1200));
        assert!(plan.parity_shards >= 4);

        // Drop 3 original data shards (indices 0, 7, 15) and reverse arrival order!
        let mut surviving: Vec<Bytes> = datagrams
            .into_iter()
            .enumerate()
            .filter(|(idx, _)| !matches!(idx, 0 | 7 | 15))
            .map(|(_, d)| d)
            .collect();
        surviving.reverse();

        let now = Instant::now();
        let mut completed = None;
        for d in surviving {
            if let ReassembleOutcome::Completed { frame, .. } =
                reassembler.push_datagram(d, now).unwrap()
            {
                completed = Some(frame);
                break;
            }
        }

        let frame = completed.expect("RS-SIMD must recover 3 lost shards immediately");
        assert!(frame.recovered_with_fec);
        assert_eq!(&frame.payload[..], &payload[..]);
    }

    #[test]
    fn fec_recovers_single_shard_tiny_frame_from_parity_copy() {
        let mut encoder = FecEncoder::new(FecPolicy::default());
        let mut reassembler = FecReassembler::default();
        let payload = b"tiny-nalu-19-bytes!".to_vec();

        let datagrams = encoder
            .encode_frame(sample_desc(3), &payload, 0.0, Some(1200))
            .unwrap();
        assert_eq!(datagrams.len(), 2); // 1 data + 1 parity

        // Drop shard 0, feed only parity shard 1.
        let outcome = reassembler
            .push_datagram(datagrams[1].clone(), Instant::now())
            .unwrap();
        match outcome {
            ReassembleOutcome::Completed { frame, .. } => {
                assert!(frame.recovered_with_fec);
                assert_eq!(&frame.payload[..], &payload[..]);
            }
            other => panic!("expected recovery from parity shard, got {other:?}"),
        }
    }

    #[test]
    fn unrecoverable_older_frame_is_reported_as_lost_when_newer_frame_arrives() {
        let mut encoder = FecEncoder::new(FecPolicy::default());
        let mut reassembler = FecReassembler::default();
        let payload_a = vec![0x11u8; 8_000];
        let payload_b = vec![0x22u8; 8_000];

        let shards_a = encoder
            .encode_frame(sample_desc(10), &payload_a, 0.0, Some(1200))
            .unwrap();
        let shards_b = encoder
            .encode_frame(sample_desc(11), &payload_b, 0.0, Some(1200))
            .unwrap();

        let now = Instant::now();
        // Feed only 2 shards of frame 10 (not enough to decode).
        reassembler.push_datagram(shards_a[0].clone(), now).unwrap();
        reassembler.push_datagram(shards_a[1].clone(), now).unwrap();

        // Feed all shards of frame 11 -> frame 11 completes and frame 10 is evicted as lost.
        let mut reported_lost = Vec::new();
        for d in shards_b {
            match reassembler.push_datagram(d, now).unwrap() {
                ReassembleOutcome::Completed { lost_frames, .. } => {
                    reported_lost.extend(lost_frames);
                }
                ReassembleOutcome::Incomplete { lost_frames } => {
                    reported_lost.extend(lost_frames);
                }
            }
        }
        assert_eq!(reported_lost.len(), 1);
        assert_eq!(reported_lost[0].frame_id, 10);
    }

    #[test]
    fn adaptive_low_overhead_skips_parity_at_zero_loss_and_reuses_rs_cache_across_sizes() {
        let mut encoder = FecEncoder::new(FecPolicy::adaptive_low_overhead());
        let mut reassembler = FecReassembler::default();
        let now = Instant::now();

        // 1. Clean link (0% loss): 0 parity shards, exact round-trip.
        let p0: Vec<u8> = (0..48_000).map(|i| ((i * 13) % 251) as u8).collect();
        let plan0 = encoder
            .policy()
            .plan_frame_with_mtu(p0.len(), 0.0, Some(1200));
        assert_eq!(plan0.parity_shards, 0);
        let dgs0 = encoder
            .encode_frame(sample_desc(20), &p0, 0.0, Some(1200))
            .unwrap();
        assert_eq!(dgs0.len(), plan0.data_shards as usize);
        let mut got0 = None;
        for d in dgs0 {
            if let ReassembleOutcome::Completed { frame, .. } =
                reassembler.push_datagram(d, now).unwrap()
            {
                got0 = Some(frame);
            }
        }
        let got0 = got0.expect("0-parity frame must reassemble");
        assert!(!got0.recovered_with_fec);
        assert_eq!(&got0.payload[..], &p0[..]);
        assert_eq!(reassembler.observed_loss_pct(), 0.0);

        // 2. Varying frame sizes with loss: RS encoder & decoder caches reset cleanly across geometries.
        for (fid, len) in [(21u32, 16_123usize), (22, 120_455), (23, 24_001)] {
            let payload: Vec<u8> = (0..len)
                .map(|i| ((i * 29 + fid as usize) % 256) as u8)
                .collect();
            let dgs = encoder
                .encode_frame(sample_desc(fid), &payload, 8.0, Some(1200))
                .unwrap();
            let mut got = None;
            for (idx, d) in dgs.into_iter().enumerate() {
                if idx == 0 || idx == 3 {
                    continue; // drop 2 data shards
                }
                if let ReassembleOutcome::Completed { frame, .. } =
                    reassembler.push_datagram(d, now).unwrap()
                {
                    got = Some(frame);
                    break;
                }
            }
            let got = got.expect("cached RS decoder must recover across geometry changes");
            assert!(got.recovered_with_fec);
            assert_eq!(&got.payload[..], &payload[..]);
        }
        assert!(reassembler.take_window_loss_pct() > 0.0);
        assert_eq!(reassembler.observed_loss_pct(), 0.0);
    }
}
