use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChromaSubsampling {
    Yuv420,
    /// Zero chroma subsampling for razor-sharp syntax-highlighted code text.
    Yuv444,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitDepth {
    Bit8,
    /// 10-bit pipeline (e.g. Apple Silicon VideoToolbox HEVC Main 10 -> RTX 4090 NVDEC).
    Bit10,
}

/// Active transport track for encoded video frames (Route A2 dual-track model).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoDeliveryMode {
    /// Direct P2P: QUIC datagrams protected by adaptive SIMD Reed-Solomon FEC.
    P2pDatagramFec,
    /// Relay fallback: FEC disabled (TCP relay is already reliable), per-frame cancellable QUIC stream.
    RelayCancellableStream,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityPreset {
    /// 60fps low-latency balanced mode (4-8 Mbps).
    Smooth,
    /// Sharp text coding mode (native 4:4:4 or 10-bit 4:2:0 + lossless RGB still refinement).
    CodingSharp,
    /// Mobile / constrained network mode.
    BandwidthSaver,
}

/// Metadata prepended to each FEC-protected video frame shard inside a QUIC datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoShardMeta {
    pub frame_id: u32,
    pub display_id: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub is_keyframe: bool,
    /// Original unpadded frame payload length in bytes (for exact truncation after RS decode).
    pub frame_byte_len: u32,
    /// Padded byte length of every shard in this frame (always even and >= 2).
    pub shard_len: u16,
    pub data_shards: u16,
    pub parity_shards: u16,
    /// `0..data_shards` for original data shards, `data_shards..data_shards+parity_shards` for parity.
    pub shard_index: u16,
}

/// Header written at the beginning of a MoQ-style per-frame unidirectional QUIC stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFrameHeader {
    pub frame_id: u32,
    pub display_id: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub bit_depth: BitDepth,
    pub is_keyframe: bool,
    pub timestamp_us: u64,
    pub encode_us: u32,
    pub payload_len: u32,
}

/// Pixel compression format used for lossless/near-lossless dirty-rect still refinement overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StillPatchCodec {
    RawRgb24,
    QoiRgb,
    ZstdRgb24,
}

/// One pixel-accurate RGB rectangle composited over the hardware-decoded video frame when still.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillRefinementTile {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub codec: StillPatchCodec,
    pub data: Vec<u8>,
}

/// Lossless RGB dirty-rect overlay sent after ~150-250ms of screen stillness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillRefinementFrame {
    pub base_frame_id: u32,
    pub display_id: u32,
    pub timestamp_us: u64,
    pub tiles: Vec<StillRefinementTile>,
}

/// Separate cursor update sent out-of-band so the viewer renders a zero-lag local cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorShapeUpdate {
    pub cursor_hash: u64,
    pub visible: bool,
    pub width: u16,
    pub height: u16,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    /// Premultiplied RGBA8 bitmap (empty when `visible == false` or cached by `cursor_hash`).
    pub rgba: Vec<u8>,
}
